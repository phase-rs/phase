use crate::game::conditions::eval_is_monarch;
use crate::game::cost_payability::AbilityCostPayability;
use crate::game::game_object::{CastOrigin, GameObject, ObjectIncarnationRefExt};
use crate::game::object_reads::Reader;
use crate::types::ability::{
    AbilityCost, AbilityDefinition, AbilityTag, ActivationRestriction, CastTimingPermission,
    CastingPermission, CastingRestriction, CommanderOwnership, ControllerRef, CostCategory,
    FilterProp, ParsedCondition, QuantityExpr, ResolvedAbility, RestrictionPlayerScope,
    SpellCastingOptionKind, StaticDefinition, TargetFilter, TypeFilter,
};
use crate::types::card_type::{CoreType, Supertype};
use crate::types::counter::CounterType;
use crate::types::game_state::{
    AbilityResolutionKey, AbilityUsageKey, AssistState, BattlefieldEntryRecord, CastOccurrence,
    CastTimingRoute, CastingVariant, EntryTokenStatus, GameState, PendingCastOwner,
    PersistedRestoreError, StackEntryKind,
};
use crate::types::keywords::Keyword;
use crate::types::mana::{ManaColor, ManaCost};
use crate::types::phase::Phase;
use crate::types::player::PlayerId;
use crate::types::resolved_commands::{
    ManaPaymentRecipient, ResolvedManaSpendCommand, ResolvedRulesCommand,
};
use crate::types::statics::{StaticMode, StaticModeKind};
use crate::types::zones::Zone;
use crate::types::SpellCastRecord;

use super::engine::EngineError;
use crate::game::functioning_abilities::{active_static_definitions, static_kind_present};
use crate::types::events::GameEvent;
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};

/// CR 101.2: Check membership in a runtime prohibition's affected-player scope.
pub(crate) fn restriction_scope_matches_player(
    affected_players: &RestrictionPlayerScope,
    player: PlayerId,
    source_is_opponent: impl FnOnce() -> bool,
) -> bool {
    match affected_players {
        RestrictionPlayerScope::AllPlayers => true,
        RestrictionPlayerScope::SpecificPlayer(affected) => *affected == player,
        RestrictionPlayerScope::TargetedPlayer => {
            debug_assert!(
                false,
                "TargetedPlayer should be resolved by add_restriction"
            );
            false
        }
        RestrictionPlayerScope::ParentTargetedPlayer => {
            debug_assert!(
                false,
                "ParentTargetedPlayer should be resolved by add_restriction"
            );
            false
        }
        RestrictionPlayerScope::DefendingPlayer => {
            // CR 508.5a: resolved to `SpecificPlayer` by `add_restriction` when
            // the restriction is created. An unresolved scope here means the
            // source was not attacking, so it restricts no one.
            debug_assert!(
                false,
                "DefendingPlayer should be resolved by add_restriction"
            );
            false
        }
        RestrictionPlayerScope::ScopedPlayer => {
            // CR 109.5: resolved to `SpecificPlayer` by `add_restriction` when
            // the restriction is created, so an unresolved scope here is a bug.
            debug_assert!(false, "ScopedPlayer should be resolved by add_restriction");
            false
        }
        RestrictionPlayerScope::ParentObjectTarget { .. } => {
            // CR 608.2h: add_restriction resolves the affected player from the
            // referenced object. Without a referent the scope matches no player.
            false
        }
        RestrictionPlayerScope::OpponentsOfSourceController => source_is_opponent(),
        // CR 109.5 + CR 611.2a: the affected "you" ("you can't cast additional
        // spells this turn" — Conduit of Worlds) is the player who activated the
        // ability (CR 109.5: an activated ability's "you" is the activator), fixed
        // at resolution, and the resulting continuous effect lasts until end of
        // turn independent of its source (CR 611.2a). `add_restriction` lowers
        // `SourceController` to `SpecificPlayer` at creation so the ban stays with
        // the activator even after the source leaves play or changes controller —
        // reading it live here would silently drop the ban when the source is
        // gone (`source_controller == None`). An unresolved scope here is a bug:
        // a corrupt/forged snapshot is scrubbed of it on restore by
        // `GameState::drop_unresolved_source_controller_restrictions`, so a raw
        // scope reaching this arm means the invariant was violated in a live state.
        RestrictionPlayerScope::SourceController => {
            debug_assert!(
                false,
                "SourceController should be resolved by add_restriction"
            );
            false
        }
    }
}

/// CR 602.5b / CR 602.5d: which source kinds can currently grant
/// `ActivateAsInstant` — the typed presence value behind
/// [`ActivationRestrictionStaticGates`]. `StaticOnly` is the O(1) presence
/// index (printed/emblem statics); `TransientOnly` is the live player-scoped
/// transient grant authority. `None` skips both exact scans.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivateAsInstantSources {
    None,
    StaticOnly,
    TransientOnly,
    Both,
}

impl ActivateAsInstantSources {
    fn from_presence(static_present: bool, transient_present: bool) -> Self {
        match (static_present, transient_present) {
            (false, false) => Self::None,
            (true, false) => Self::StaticOnly,
            (false, true) => Self::TransientOnly,
            (true, true) => Self::Both,
        }
    }
}

/// CR 602.5b / CR 602.5d: loop-invariant existence gates for rare static modes
/// consulted by activation restrictions. A false gate is a sound skip because
/// it is computed from currently-functioning statics and player-scoped transient
/// continuous effects; a true gate falls through to the exact per-ability scan
/// so semantics stay unchanged.
#[derive(Debug, Clone, Copy)]
pub struct ActivationRestrictionStaticGates {
    has_modify_activation_limit: bool,
    activate_as_instant_sources: ActivateAsInstantSources,
}

impl ActivationRestrictionStaticGates {
    pub fn compute(state: &crate::types::game_state::GameState) -> Self {
        crate::game::perf_counters::record_restriction_static_mode_gate_scan();
        // Read the two discriminants from the O(1) `StaticModePresence` index (Unit 1)
        // instead of sweeping `game_functioning_statics`. A post-flush-precise superset:
        // a spurious `true` falls through to the exact per-ability `check_static_ability`.
        let has_static_activate_as_instant =
            static_kind_present(state, StaticModeKind::ActivateAsInstant);
        let has_transient_activate_as_instant = transient_activate_as_instant_present(state);
        ActivationRestrictionStaticGates {
            has_modify_activation_limit: static_kind_present(
                state,
                StaticModeKind::ModifyActivationLimit,
            ),
            activate_as_instant_sources: ActivateAsInstantSources::from_presence(
                has_static_activate_as_instant,
                has_transient_activate_as_instant,
            ),
        }
    }
}

/// CR 611.2 + CR 606.3 + CR 304.5: cheap presence check for resolution-installed
/// player-scoped `ActivateAsInstant` continuous effects (e.g. Jace's Machinations).
/// Shares `static_abilities::player_scoped_transient_grant_definitions` with the
/// exact permission scan, so the player scope and the liveness gate have one
/// authority; only the mode shape is decided here. Keeps the common path (empty
/// `transient_continuous_effects` or no `ActivateAsInstant` grants) free of
/// exact permission scans.
fn transient_activate_as_instant_present(state: &crate::types::game_state::GameState) -> bool {
    super::static_abilities::player_scoped_transient_grant_definitions(state, None)
        .any(|(_, _, definition)| matches!(definition.mode, StaticMode::ActivateAsInstant { .. }))
}

/// CR 601.3: A player can begin to cast a spell only if a rule or effect allows that player
/// to cast it and no rule or effect prohibits that player from casting it.
pub fn check_spell_timing(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    obj: &GameObject,
    ability_def: Option<&AbilityDefinition>,
    allow_flash_timing: bool,
    casting_variant: CastingVariant,
) -> Result<(), EngineError> {
    // CR 702.94a + CR 608.2g / CR 702.35a: Miracle and Madness casts happen
    // during triggered ability resolution, so timing restrictions do not apply.
    if matches!(
        casting_variant,
        CastingVariant::Miracle | CastingVariant::Madness
    ) {
        return Ok(());
    }

    // CR 608.2g + CR 702.85a / CR 701.57a + CR 702.62a/d: A spell cast DURING
    // the resolution of its source ability — a Cascade/Discover hit, or
    // Suspend's last-time-counter free cast — follows the 601.2a-i cast steps
    // but bypasses normal timing: sorcery-speed, empty-stack, and active-player
    // gates do not apply (Treasure Cruise is a sorcery cast at upkeep with the
    // trigger still on the stack). Such a cast is driven by
    // `initiate_cast_during_resolution`, which marks the card with an
    // `ExileWithAltCost` permission carrying `resolution_cleanup`.
    if obj.casting_permissions.iter().any(|p| {
        matches!(
            p,
            CastingPermission::ExileWithAltCost {
                resolution_cleanup: Some(_),
                ..
            }
        )
    }) {
        return Ok(());
    }

    // CR 702.190a: Sneak alt-cost has its own timing rule — the spell is
    // castable any time its controller could cast an instant, but ONLY during
    // the declare-blockers step. This overrides both sorcery-speed and
    // instant-speed checks.
    if matches!(casting_variant, CastingVariant::Sneak { .. }) {
        if state.phase != Phase::DeclareBlockers {
            return Err(EngineError::ActionNotAllowed(
                "Sneak-cast is legal only during the declare-blockers step".to_string(),
            ));
        }
        return Ok(());
    }

    // CR 601.3b: If an effect allows a player to cast a spell as though it had flash,
    // that player may begin to cast it at instant speed.
    // CR 702.8a: Flash allows the spell to be cast any time the player could cast an instant.
    let is_instant_speed = allow_flash_timing
        || obj.card_types.core_types.contains(&CoreType::Instant)
        || obj.has_keyword(&Keyword::Flash);

    // CR 117.1a + CR 805.4a: Noninstant spells require the caster's main phase
    // and an empty stack. A shared main phase belongs to the whole active team.
    // Permanent spells with no spell ability (ability_def is None) are still sorcery-speed.
    let is_spell_kind = ability_def
        .map(|a| a.kind == crate::types::ability::AbilityKind::Spell)
        .unwrap_or(true);
    if !is_instant_speed && is_spell_kind {
        match state.phase {
            Phase::PreCombatMain | Phase::PostCombatMain => {}
            _ => {
                return Err(EngineError::ActionNotAllowed(
                    "Sorcery-speed spells can only be cast during main phases".to_string(),
                ));
            }
        }
        if !state.stack.is_empty() {
            return Err(EngineError::ActionNotAllowed(
                "Sorcery-speed spells can only be cast when the stack is empty".to_string(),
            ));
        }
        if !acts_on_active_turn(state, player) {
            return Err(EngineError::ActionNotAllowed(
                "Sorcery-speed spells can only be cast on the caster's own turn".to_string(),
            ));
        }
    }

    Ok(())
}

/// CR 601.3c: If an effect allows a player to cast a spell as though it had flash only if
/// an alternative or additional cost is paid, that player may begin to cast that spell.
pub fn flash_timing_cost(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    obj: &GameObject,
) -> Option<ManaCost> {
    obj.casting_options.iter().find_map(|option| {
        if option.kind != SpellCastingOptionKind::AsThoughHadFlash {
            return None;
        }
        if option
            .condition
            .as_ref()
            .is_some_and(|condition| !evaluate_condition(state, player, obj.id, condition))
        {
            return None;
        }
        match &option.cost {
            None => Some(ManaCost::NoCost),
            Some(AbilityCost::Mana { cost }) => Some(cost.clone()),
            Some(cost) if cost.is_payable_for_spell(state, player, obj.id) => {
                Some(ManaCost::NoCost)
            }
            Some(_) => None,
        }
    })
}

/// CR 117.1a + CR 307.1: Is `player`'s cast of `object_id` confined to
/// sorcery timing (a main phase of their turn with an empty stack), or could
/// they begin to cast it at another time? An instant's own timing never
/// confines it (CR 304.1). Otherwise it is confined unless an instant-speed
/// route is open now: flash, its own or granted, or an exile-cast permission
/// that grants it (CR 702.8a + CR 601.3b; `casting::spell_has_effective_flash`);
/// an "as though it had flash" option whose condition can be met (CR 601.3c +
/// CR 601.3d; [`flash_timing_cost`], `target_dependent_flash_permission_feasible`);
/// a payable alternative cost carrying that timing (CR 118.9); or a payable
/// offering (CR 702.48a). A card with Sneak in its owner's hand is not
/// confined either (CR 702.190a); that route is read by presence, because its
/// unblocked-creature cost can exist only in the declare blockers step. These
/// are the routes by which a player can begin this cast at priority outside
/// sorcery timing, read through the same authorities as they stand now; no
/// later state is predicted, and the sorcery window is not tested; a permission
/// bound to a turn answers for the turn it is asked in. Casts made during
/// another object's resolution (CR 608.2g) are not routes here, and an
/// opponent's prohibition on casting outside sorcery timing is not read. Nor is
/// a window narrower than the object's own timing: its `casting_restrictions`,
/// or a plotted instant's main-phase cast (CR 702.170d). A missing object makes
/// no claim.
///
/// The object's current characteristics are read: a face chosen later in the
/// cast (CR 709.3, CR 716.3a) is not projected, and a fused split spell is
/// read unfused. While the object's own cast is being proposed (its mode
/// prompt, for example), it keeps its origin zone, so the answer is the one its
/// proposal got. The zone holds until `finalize_cast`, but a cost paid before
/// then is gone: an Offering sacrifice closes its own route.
pub fn spell_confined_to_sorcery_timing(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    object_id: ObjectId,
) -> bool {
    let Some(obj) = state.objects.get(&object_id) else {
        return false;
    };
    // CR 304.1: first, so an instant reaches none of the scans below.
    if obj.card_types.core_types.contains(&CoreType::Instant) {
        return false;
    }
    // CR 702.190a (the last operand): Sneak opens a cast from hand in the declare
    // blockers step. Its unblocked-creature cost can exist only in that step, so
    // the keyword's presence decides, not the cost's payability now.
    let instant_speed_route_open =
        !open_flash_timing_routes(state, player, object_id, CastingVariant::Normal).is_empty()
            || super::casting_costs::can_pay_offering_additional_cost(state, player, object_id)
            || (obj.zone == Zone::Hand
                && obj.owner == player
                && super::keywords::effective_sneak_cost(state, object_id).is_some());
    !instant_speed_route_open
}

/// CR 601.3 + CR 601.3c + CR 601.3d + CR 702.8a: the "as though it had flash" routes by which
/// this cast could begin now, in the order a cast proposal records them.
pub(crate) fn open_flash_timing_routes(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    object_id: ObjectId,
    casting_variant: CastingVariant,
) -> Vec<CastTimingRoute> {
    let Some(obj) = state.objects.get(&object_id) else {
        return Vec::new();
    };
    [
        (
            CastTimingRoute::Permission,
            super::casting::spell_has_effective_flash(state, player, object_id, false),
        ),
        (
            CastTimingRoute::SpellOption,
            flash_timing_cost(state, player, obj).is_some()
                && target_dependent_flash_permission_feasible(state, player, object_id, false),
        ),
        (
            CastTimingRoute::AlternativeCost,
            super::casting_costs::payable_spell_alternative_cost_for_timing(
                state,
                player,
                object_id,
                casting_variant,
                CastTimingPermission::AsThoughHadFlash,
            )
            .is_some(),
        ),
    ]
    .into_iter()
    .filter_map(|(route, open)| open.then_some(route))
    .collect()
}

/// CR 601.3 + CR 702.62a: could `player` begin to cast the noninstant hand card `object_id` at
/// instant speed, as things stand now? The begin-to-cast sibling of
/// [`spell_confined_to_sorcery_timing`], for suspend's "If you could begin to cast this card": a
/// granted alternative cost counts even if it can't be paid (CR 601.3c), and Sneak counts only in
/// its own window.
fn hand_cast_may_begin_at_instant_speed(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    object_id: ObjectId,
) -> bool {
    // CR 702.190a + CR 805.4a: "Any time you could cast an instant during your declare blockers
    // step" (Bobby, Another Dwarf gives sneak to Ith, High Arcanist in hand).
    let sneak_window = state.phase == Phase::DeclareBlockers
        && super::players::is_turn_player(state, player)
        && super::keywords::effective_sneak_cost(state, object_id).is_some();
    sneak_window
        || !open_flash_timing_routes(state, player, object_id, CastingVariant::Normal).is_empty()
        // CR 601.3c: Primal Prayers, with or without {E} to pay.
        || super::casting::granted_spell_alternative_cost_for(
            state,
            player,
            object_id,
            false,
            Some(CastTimingPermission::AsThoughHadFlash),
        )
        .is_some()
}

/// CR 307.5 + CR 602.5d: Is `player`'s activation of ability `ability_index`
/// of `source_id` confined to sorcery timing now? It is when one of its
/// activation restrictions confines it (`restriction_confines_to_sorcery_timing`,
/// the classification legality uses). Loyalty abilities carry CR 606.3's
/// timing as `AsSorcery`, the restriction the loyalty authority reads. The
/// ability is resolved through the activation authority's own lookup, so
/// runtime-granted abilities are covered. A `MatchesCardCastTiming` ability is
/// read for beginning the cast (flash routes count, prohibitions don't), as
/// legality reads its timing. The sorcery window is not tested. A missing
/// object or ability makes no claim.
pub fn ability_confined_to_sorcery_timing(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability_index: usize,
) -> bool {
    let Some(ability) =
        super::casting::activation_ability_definition(state, source_id, ability_index)
    else {
        return false;
    };
    // Gates are computed only on reaching an `AsSorcery` restriction, so an
    // unrestricted or count-limited ability reaches no static scan.
    ability.activation_restrictions.iter().any(|restriction| {
        restriction_confines_to_sorcery_timing(
            state,
            player,
            source_id,
            ability_index,
            restriction,
            None,
        )
    })
}

pub fn add_mana_cost(base: &ManaCost, extra: &ManaCost) -> ManaCost {
    match (base, extra) {
        (ManaCost::NoCost, other)
        | (ManaCost::SelfManaCost, other)
        | (ManaCost::SelfManaValue, other)
        | (ManaCost::SelfManaCostReduced { .. }, other) => other.clone(),
        (other, ManaCost::NoCost)
        | (other, ManaCost::SelfManaCost)
        | (other, ManaCost::SelfManaValue)
        | (other, ManaCost::SelfManaCostReduced { .. }) => other.clone(),
        (
            ManaCost::Cost {
                shards: base_shards,
                generic: base_generic,
            },
            ManaCost::Cost {
                shards: extra_shards,
                generic: extra_generic,
            },
        ) => {
            let mut shards = base_shards.clone();
            shards.extend(extra_shards.clone());
            ManaCost::Cost {
                shards,
                generic: base_generic + extra_generic,
            }
        }
    }
}

/// CR 601.2i: Once the steps of casting a spell are complete, the spell becomes cast.
/// Records per-player and per-turn spell casting history for restriction checking.
/// CR 601.2a: Every cast spell has a from-zone, but the broader `GameObject`
/// surface (`obj.cast_from_zone`) carries an `Option<Zone>` because non-cast
/// objects (tokens, emblems) lack one. Tests that exercise this helper without
/// having gone through the cast pipeline default the missing zone to
/// `Zone::Hand` — the canonical fallback used elsewhere by `SpellCastRecord`.
pub fn record_spell_cast(
    state: &mut crate::types::game_state::GameState,
    player: PlayerId,
    obj: &GameObject,
    cast_variant: crate::types::game_state::CastingVariant,
) -> Result<CastOccurrence, crate::types::resolved_commands::ResolvedLedgerEditReplayInvariantError>
{
    record_spell_cast_from_zone(
        state,
        player,
        obj,
        obj.cast_from_zone.unwrap_or(Zone::Hand),
        cast_variant,
    )
}

/// CR 708.4: Project a spell-cast record for a LIVE per-spell filter seam, which
/// has no announced cast variant to record.
///
/// The ledger writes the variant its caller announced (`record_spell_cast_from_zone`).
/// The live seams — cost modifiers (CR 601.2f) and per-turn cast limits — filter a
/// spell mid-cast and can only state what the object itself evidences, so they
/// asked for `CastingVariant::Normal` and `FilterProp::FaceDown` had nothing to
/// read. A face-down cast is the one variant the object does evidence before it
/// is filtered: `apply_face_down_entry_profile` has already blanked it
/// (CR 708.2), which is what [`GameObject::spell_is_cast_face_down`] reads. Every
/// other variant stays `Normal` here — this states a fact, it does not guess one.
pub(crate) fn live_spell_cast_record_for(
    obj: &GameObject,
    from_zone: Zone,
    fused_hint: bool,
) -> SpellCastRecord {
    let cast_variant = if obj.spell_is_cast_face_down() {
        crate::types::game_state::CastingVariant::FaceDown
    } else {
        crate::types::game_state::CastingVariant::Normal
    };
    spell_cast_record_for(obj, from_zone, cast_variant, fused_hint)
}

/// The single fuse-aware authority for spell-cast record projection. `fused_hint` is the caller's
/// pre-payment determination that the projected spell is a fused split spell
/// (CR 702.102b), for seams that know the `CastingVariant::Fuse` intent before the
/// `fused_split_spell` marker is set. The effective fused-ness is `fused_hint` OR
/// the persisted marker, so a post-payment caller that passes `false` still gets
/// the COMBINED projection once the marker is set — the OR-gate lives HERE (the
/// single record authority) so every `_for` boundary is marker-safe and
/// byte-identical for the pre-fix callers.
pub(crate) fn spell_cast_record_for(
    obj: &GameObject,
    from_zone: Zone,
    cast_variant: crate::types::game_state::CastingVariant,
    fused_hint: bool,
) -> SpellCastRecord {
    let fused = fused_hint || obj.fused_split_spell;
    SpellCastRecord {
        linked_exile: Vec::new(),
        name: obj.name.clone(),
        core_types: obj.card_types.core_types.clone(),
        supertypes: obj.card_types.supertypes.clone(),
        subtypes: obj.card_types.subtypes.clone(),
        keywords: obj.keywords.clone(),
        colors: obj.spell_colors_for(fused),
        mana_value: obj.spell_mana_value_for(fused),
        // CR 107.3 + CR 601.2b: Capture X-in-cost at record time so later
        // trigger-filter evaluation (e.g. "your first spell with {X} in its
        // mana cost each turn") does not need to re-examine the spell object.
        has_x_in_cost: crate::game::casting_costs::cost_has_x(&obj.mana_cost),
        // CR 716.2a: Capture whether the cast-time object has Adventure
        // characteristics; this is distinct from casting the Adventure face.
        has_adventure: obj.back_face.as_ref().is_some_and(|face| {
            face.layout_kind == Some(crate::types::card::LayoutKind::Adventure)
        }),
        from_zone,
        // CR 400.1 + CR 400.3 + CR 707.12: A copy starts in the original
        // card's zone, which can belong to a different player than the copy.
        from_zone_owner: (from_zone.is_per_player() && !obj.created_outside_game)
            .then(|| CastOrigin::effective(obj).zone_owner),
        // CR 702.185c: Capture the alternative-cast variant so per-turn
        // spell-history conditions ("a spell was warped this turn") can
        // resolve after the spell has left the stack.
        cast_variant,
        // CR 702.33d: Kicker-paid state captured at cast time.
        was_kicked: !obj.kickers_paid.is_empty(),
        // CR 400.7: stable storage id of the cast object — the canonical
        // history record carries provenance so own-cast exclusion (CR 601.2i)
        // can identify a permanent's own pending cast positionally.
        spell_object_id: Some(obj.id),
        // CR 601.2a + CR 707.13: an outside-the-game copy is staged in a zone but
        // is not cast from it; every "cast from [zone]" record predicate reads this.
        from_outside_game: obj.created_outside_game,
        // CR 723.3d + CR 601.2i: capture the prepare-spell designation the
        // spell has as it becomes cast (the CR 723.3c linked copy's marker), so
        // `FilterProp::PrepareSpell` and its negation are exact on the history
        // record after the spell leaves the stack. Unconditional on zone: the
        // live candidate seam projects the linked copy while it still waits in
        // exile, and that object can only be cast as a prepare spell.
        prepared_copy_source: obj.prepared_copy_source,
        mana_source_types: Some(obj.mana_source_types()),
    }
}

fn lacks_mana_sources(state: &GameState) -> bool {
    let mut players = state.players.iter();
    players.all(|player| player.mana_pool.lacks_sources())
}

/// The mana the journal shows was spent on an object this turn.
fn mana_payments(
    state: &GameState,
) -> impl Iterator<Item = (ObjectIncarnationRef, &ResolvedManaSpendCommand)> {
    let entries = state.resolved_rules_journal.entries().iter();
    entries.filter_map(|entry| match entry.command.as_ref()? {
        ResolvedRulesCommand::ManaSpend(spend) => match spend.recipient {
            ManaPaymentRecipient::Object(object) => Some((object, spend)),
            ManaPaymentRecipient::Player(_) => None,
        },
        _ => None,
    })
}

/// CR 601.2h + CR 702.132a: records what an assisting player paid for a spell still being
/// cast, which versions before mana sources were recorded left to the journal alone.
pub(crate) fn restore_or_refuse_legacy_assist_payments(
    state: &mut GameState,
) -> Result<(), PersistedRestoreError> {
    let unfinished = state.stack.iter().find_map(|entry| {
        let spell = state.objects.get(&entry.id)?;
        (matches!(entry.kind, StackEntryKind::Spell { .. }) && spell.zone != Zone::Stack)
            .then(|| (entry.controller, ObjectIncarnationRef::from_object(spell)))
    });
    let Some((caster, spell)) = unfinished.filter(|_| lacks_mana_sources(state)) else {
        return Ok(());
    };
    let (own, helped): (Vec<_>, Vec<_>) = mana_payments(state)
        .filter_map(|(object, spend)| (object == spell).then_some(spend))
        .partition(|spend| spend.payer == caster);
    let own = own.iter().map(|spend| spend.units.len() as u32).sum();
    let helper = helped.first().map(|spend| spend.payer);
    let units = helped.iter().flat_map(|spend| &spend.units);
    let units: Vec<_> = units.map(|spent| spent.unit.clone()).collect();
    let generic = units.len() as u32;
    if let Some(helper) = helper {
        super::casting::stamp_mana_spent_to_cast(state, helper, spell.object_id, &units, own);
    }
    for owner in PendingCastOwner::ALL {
        let cast = state.pending_cast_at(owner);
        let cast = cast.filter(|cast| cast.object_id == spell.object_id);
        match (cast, helper) {
            (Some(_), Some(helper)) => {
                let paid = AssistState::Paid { helper, generic };
                state.edit_pending_cast_at(owner, |cast| cast.assist_state = paid);
            }
            // Assist is older than the journal's record of payments.
            (Some(cast), None) if cast.assist_state.helper_mana() > 0 => {
                return Err(PersistedRestoreError::LegacyCastManaSourcesNotRestorable);
            }
            _ => {}
        }
    }
    Ok(())
}

/// CR 702.132a: whether something may still read the amount spent on a spell already cast this
/// turn, from which an old save left an assisting player's mana out.
fn lacks_assisting_mana(state: &GameState) -> bool {
    // Only assist lets another player pay for the spell, but an opponent can also pay for the
    // ability of a permanent cast this turn, such as Rhystic Study's.
    let helped = |caster: PlayerId, record: &SpellCastRecord| {
        record.keywords.contains(&Keyword::Assist) // allow-raw-authority: the cast's keyword snapshot
            && mana_payments(state).any(|(object, spend)| {
                spend.payer != caster
                    && record.spell_object_id == Some(object.object_id)
                    && !object.is_current(state)
            })
    };
    let mut casts = state.spells_cast_this_turn_by_player.iter();
    (!state.stack.is_empty() || super::engine::resolution_owned_work_is_live(state))
        && casts.any(|(caster, records)| records.iter().any(|record| helped(*caster, record)))
}

/// CR 106.3 + CR 601.2i: refuse a save that lacks the sources of the mana spent on a spell
/// this turn, or of mana still in a pool, when an ability in the game, or on a card it can
/// bring in, may ask. Mana in a pool may be from an earlier turn. A spell still being cast
/// counts whether or not mana was spent on it yet. CR 702.132a: such a save also lacks what
/// another player paid for a spell, which any ability may ask.
pub(crate) fn validate_legacy_mana_sources(
    state: &crate::types::game_state::GameState,
    outside: super::effects::deal_damage::OutsideCards<'_>,
) -> Result<(), crate::types::game_state::PersistedRestoreError> {
    use super::effects::deal_damage::{game_has_history_reader, HistoryReaderProbe};
    use crate::types::ability::{
        quantity_expr_grammar_any, FilterGrammarNode, FilterProp, StaticCondition,
    };

    let unrecorded_cast = state
        .spells_cast_this_turn_by_player
        .values()
        .flatten()
        .any(|record| record.mana_source_types.is_none());
    // CR 601.2a: a spell is on the stack from the start of its casting, before anything is paid.
    let casting = state
        .stack
        .iter()
        .any(|entry| matches!(entry.kind, StackEntryKind::Spell { .. }));
    let mut pools = state.players.iter().map(|player| &player.mana_pool);
    let old = lacks_mana_sources(state);
    let unrecorded_mana = old && (casting || pools.any(|pool| !pool.is_empty()));
    let probe = HistoryReaderProbe {
        static_condition: Some(|condition| {
            condition.any_leaf(|leaf| {
                let StaticCondition::QuantityComparison { lhs, rhs, .. } = leaf else {
                    return false;
                };
                [lhs, rhs].into_iter().any(|side| {
                    quantity_expr_grammar_any(side, &|node| {
                        matches!(
                            node,
                            FilterGrammarNode::Prop(FilterProp::CastWithManaFrom { .. })
                        )
                    })
                })
            })
        }),
        trigger_condition: None,
        outside: Some(outside),
    };
    if old && lacks_assisting_mana(state)
        || (unrecorded_cast || unrecorded_mana) && game_has_history_reader(state, probe)
    {
        Err(crate::types::game_state::PersistedRestoreError::LegacyCastManaSourcesNotRestorable)
    } else {
        Ok(())
    }
}

pub fn record_spell_cast_from_zone(
    state: &mut crate::types::game_state::GameState,
    player: PlayerId,
    obj: &GameObject,
    from_zone: Zone,
    cast_variant: crate::types::game_state::CastingVariant,
) -> Result<CastOccurrence, crate::types::resolved_commands::ResolvedLedgerEditReplayInvariantError>
{
    // CR 117.1: Record spell characteristics for general-purpose filtered counting.
    let record = spell_cast_record_for(obj, from_zone, cast_variant, false);
    crate::game::ledger::record_spell_cast(state, player, record)
}

/// CR 702.185c: True when any player cast a spell using `variant` this turn.
/// `spells_cast_this_turn_by_player` is turn-scoped (cleared between turns), so
/// this answers "a spell was warped this turn" (and any future "cast via X this
/// turn" query) without inspecting the spell objects, which may have left the
/// stack. Not controller-scoped — every player's history is scanned.
pub fn spell_cast_with_variant_this_turn(
    state: &crate::types::game_state::GameState,
    variant: &crate::types::game_state::CastingVariant,
) -> bool {
    state
        .spells_cast_this_turn_by_player
        .values()
        .flat_map(|records| records.iter())
        .any(|record| &record.cast_variant == variant)
}

/// CR 508.1m: Any abilities that trigger on attackers being declared trigger.
/// Records per-turn attack history for restriction checking.
pub fn record_attackers_declared(
    state: &mut crate::types::game_state::GameState,
    attacker_count: usize,
) {
    if attacker_count == 0 {
        return;
    }

    state.players_attacked_this_turn.insert(state.active_player);
    *state
        .attacking_creatures_this_turn
        .entry(state.active_player)
        .or_insert(0) += attacker_count as u32;

    // CR 508.6 + CR 508.5: record the defending players attacked this declaration.
    // `players_attacked_this_step` already holds this declaration's defenders.
    // COLLAPSED read by construction (planeswalker/battle → defending
    // player): serves defending-player and explicit-disjunct consumers only
    // (e.g. Wanderglyph's "or a planeswalker you control"). Retrospective
    // "attacked you" predicates without such a disjunct read the uncollapsed
    // `attacked_players_directly_this_turn` ledger instead.
    let active = state.active_player;
    state
        .attacked_defenders_this_turn
        .entry(active)
        .or_default()
        .extend(state.players_attacked_this_step.iter().copied());
}

pub fn record_discard(state: &mut crate::types::game_state::GameState, player: PlayerId) {
    state.players_who_discarded_card_this_turn.insert(player);
    // CR 701.9a: one more card this player discarded this turn.
    crate::game::ledger::record_turn_tally(
        state,
        crate::types::resolved_commands::ResolvedTurnTally::CardsDiscarded { player },
    )
    .expect("a discard tally increments from its live count");
}

/// CR 702.187b: Stamp a card that was just put into a graveyard by a discard
/// with the current turn, so the Mayhem keyword's "as long as you discarded
/// this card this turn" gate can recognize it. The mark auto-expires when the
/// turn advances (compared against `turn_number` at query time) and is cleared
/// by `move_to_zone` on any subsequent zone change. Call only when the
/// discarded card actually went to the graveyard (not when a replacement
/// redirected it elsewhere, e.g. Madness → exile).
pub fn record_card_discarded(state: &mut crate::types::game_state::GameState, object_id: ObjectId) {
    let Some(old) = state.objects.get(&object_id).map(|obj| obj.discarded_turn) else {
        return;
    };
    crate::game::zones::resolve_and_apply_object_provenance(
        state,
        object_id,
        crate::types::resolved_commands::ObjectProvenanceEdit::Discarded {
            old,
            new: Some(state.turn_number),
        },
    );
}

pub fn record_token_created(state: &mut crate::types::game_state::GameState, object_id: ObjectId) {
    record_token_created_into(state, object_id, Zone::Battlefield);
}

/// CR 111.1 + CR 614.6: the token-creation ledger rows for a token created in
/// `to`. A creation whose entry a replacement sent elsewhere (Hallowed
/// Moonlight) is still a creation: the first-creation set and the turn's
/// created-token ledger record it, with the zone the token was actually
/// created in.
pub fn record_token_created_into(
    state: &mut crate::types::game_state::GameState,
    object_id: ObjectId,
    to: Zone,
) {
    if let Some(obj) = state.objects.get(&object_id) {
        state
            .players_who_created_token_this_turn
            .insert(obj.controller);
        state
            .created_tokens_this_turn
            .push_back(obj.snapshot_for_zone_change(object_id, None, to));
    }
}

pub fn record_sacrifice(
    state: &mut crate::types::game_state::GameState,
    object_id: ObjectId,
    player: PlayerId,
) {
    let Some(obj) = state.objects.get(&object_id) else {
        return;
    };
    // CR 701.21a: the sacrificed permanent's row, as it stood on the battlefield.
    let record =
        Box::new(obj.snapshot_for_zone_change(object_id, Some(Zone::Battlefield), Zone::Graveyard));
    let expected_len = u32::try_from(state.sacrificed_permanents_this_turn.len())
        .expect("a turn's sacrifices fit the ledger's count");
    crate::game::zones::resolve_and_apply_zone_record_edit(
        state,
        crate::types::resolved_commands::ResolvedZoneRecordEdit::Sacrificed {
            record,
            player,
            expected_len,
        },
    )
    .expect("a sacrifice row appends at the ledger's live length");
}

/// CR 608.2i: the entry-time snapshot record [`record_battlefield_entry`] pushes for
/// `obj`. Extracted (behaviour-identical, field-for-field) so a READ-ONLY caller — the
/// CR 733.2a loop firewall's class-exclusion test — can ask
/// [`battlefield_entry_matches_filter`] about an object without `&mut GameState`.
/// `record_battlefield_entry` is its other caller, so the field list has ONE authority.
pub(crate) fn battlefield_entry_record_for(
    obj: &GameObject,
) -> crate::types::game_state::BattlefieldEntryRecord {
    crate::types::game_state::BattlefieldEntryRecord {
        token_status: Some(if obj.is_token {
            EntryTokenStatus::Token
        } else {
            EntryTokenStatus::Nontoken
        }),
        object_id: obj.id,
        name: obj.name.clone(),
        core_types: obj.card_types.core_types.clone(),
        subtypes: obj.card_types.subtypes.clone(),
        supertypes: obj.card_types.supertypes.clone(),
        colors: obj.color.clone(),
        // CR 403.3: snapshot the object's keywords at entry time — whatever the layer
        // state is at the caller's record point (pre-flush for most entries, post-flush
        // for an attached token). See the field doc on `BattlefieldEntryRecord.keywords`.
        keywords: obj.keywords.clone(),
        controller: obj.controller,
        // CR 708.2: snapshot the object's face state at entry time — morph,
        // disguise, manifest, and cloak creatures enter face down. This enables
        // data-driven ETB condition queries like "if a face-down creature entered
        // the battlefield under your control this turn" (Tunnel Tipster).
        face_state: if obj.face_down {
            crate::types::game_state::FaceState::FaceDown
        } else {
            crate::types::game_state::FaceState::FaceUp
        },
    }
}

/// CR 403.3: Record a battlefield entry snapshot for data-driven ETB condition queries.
pub fn record_battlefield_entry(
    state: &mut crate::types::game_state::GameState,
    object_id: ObjectId,
) {
    let Some(obj) = state.objects.get(&object_id) else {
        return;
    };
    if obj.zone != Zone::Battlefield {
        return;
    }

    let record = battlefield_entry_record_for(obj);
    state.battlefield_entries_this_turn.push_back(record);
}

/// CR 608.2i: Refresh the entry-time snapshot of the object's CURRENT
/// battlefield occurrence, after its entry characteristics are installed.
///
/// Needed because a face-down profile (morph/manifest/disguise/cloak) is
/// applied AFTER `record_battlefield_entry` pushed the row: a manifested land
/// would otherwise be recorded as a face-down LAND even though CR 701.40a
/// makes it a 2/2 face-down creature as it enters.
///
/// CR 400.7: a zone change preserves `ObjectId` and bumps the incarnation, so one
/// object can hold several rows in this turn's ledger. Only the NEWEST row is the
/// occurrence being delivered here — earlier rows are history that look-back reads
/// still see (CR 608.2i: an object need not "currently meet the criteria described
/// in the action, as long as [it] did so at the specified time"). Refreshing the
/// first matching row would rewrite that history: casting a morph face down and
/// then blinking it would turn the original `FaceDown` row `FaceUp`, and Tunnel
/// Tipster would never see the face-down entry. Selecting the latest occurrence is
/// the same authority `apply_battlefield_entry_controller_override` uses
/// (`zones.rs`, `rposition`).
pub fn update_battlefield_entry_record_for_object(
    state: &mut crate::types::game_state::GameState,
    object_id: ObjectId,
) {
    let Some(obj) = state.objects.get(&object_id) else {
        return;
    };
    let new_record = battlefield_entry_record_for(obj);

    // CR 400.7: bind the refresh to the newest row for this object, not the first.
    let Some(index) = state
        .battlefield_entries_this_turn
        .iter()
        .rposition(|record| record.object_id == object_id)
    else {
        return;
    };
    let rewrite =
        crate::game::zones::row_rewrite(&state.battlefield_entries_this_turn, index, |record| {
            *record = new_record;
        });
    crate::game::zones::rewrite_zone_rows(state, None, rewrite);
}

fn entry_controller_matches(
    controller: &ControllerRef,
    record_controller: PlayerId,
    player: PlayerId,
) -> bool {
    match controller {
        ControllerRef::You => record_controller == player,
        ControllerRef::Opponent => record_controller != player,
        _ => false,
    }
}

fn entry_type_filter_matches(
    record: &BattlefieldEntryRecord,
    type_filter: &TypeFilter,
    all_creature_types: &[String],
) -> bool {
    match type_filter {
        TypeFilter::Creature => record.core_types.contains(&CoreType::Creature),
        TypeFilter::Land => record.core_types.contains(&CoreType::Land),
        TypeFilter::Artifact => record.core_types.contains(&CoreType::Artifact),
        TypeFilter::Enchantment => record.core_types.contains(&CoreType::Enchantment),
        TypeFilter::Planeswalker => record.core_types.contains(&CoreType::Planeswalker),
        TypeFilter::Battle => record.core_types.contains(&CoreType::Battle),
        TypeFilter::Permanent => record.core_types.iter().any(|core| {
            matches!(
                core,
                CoreType::Artifact
                    | CoreType::Battle
                    | CoreType::Creature
                    | CoreType::Enchantment
                    | CoreType::Land
                    | CoreType::Planeswalker
            )
        }),
        TypeFilter::Card | TypeFilter::Any => true,
        TypeFilter::Non(inner) => !entry_type_filter_matches(record, inner, all_creature_types),
        // CR 702.73a + CR 205.3m: a Changeling entrant is every creature type. The entry
        // snapshot is taken pre-layer (`record_zone_change`), so `record.subtypes`
        // is NOT layer-expanded — but `record.keywords` carries Changeling, which is all the
        // single authority needs. Mirrors `filter::zone_change_record_matches_type_filter`,
        // the same helper over the sibling snapshot type.
        TypeFilter::Subtype(subtype) => {
            crate::game::filter::subtype_matches_with_changeling(
                subtype,
                &record.subtypes,
                &record.keywords,
                all_creature_types,
            ) || crate::game::filter::subtype_matches_host_supertype(subtype, &record.supertypes)
        }
        TypeFilter::AnyOf(filters) => filters
            .iter()
            .any(|inner| entry_type_filter_matches(record, inner, all_creature_types)),
        // CR 308.1: Kindred type check.
        TypeFilter::Kindred => record.core_types.contains(&CoreType::Kindred),
        // CR 403.3: permanents exist only on the battlefield, so a battlefield-entry
        // record is never an instant or a sorcery. `false` is the correct verdict here,
        // not a fail-closed one, and `Non(Instant)` correctly inverts to `true`.
        // Exhaustive on purpose: a new `TypeFilter` variant must fail to compile rather
        // than silently join this arm while `ledger_filter_is_evaluable`
        // keeps reporting type filters evaluable.
        // CR 314.1: scheme cards are nontraditional cards that are never
        // permanents and never enter the battlefield, so a battlefield-entry
        // record is never a scheme either.
        TypeFilter::Instant | TypeFilter::Sorcery | TypeFilter::Scheme => false,
    }
}

fn entry_color_matches(record: &BattlefieldEntryRecord, color: &ManaColor) -> bool {
    record.colors.iter().any(|entry_color| entry_color == color)
}

pub(crate) fn battlefield_entry_matches_filter(
    record: &BattlefieldEntryRecord,
    filter: &TargetFilter,
    player: PlayerId,
    // CR 702.73a: runtime creature-type catalog, for Changeling subtype expansion
    // against the pre-layer entry snapshot.
    all_creature_types: &[String],
    // CR 109.1: the ability source for the "another" exclusion. `None` on the
    // player-attribute count paths that carry no ability source — there
    // `FilterProp::Another` excludes nothing it could match (stays `false`),
    // preserving the prior `_ => false` behavior.
    source_id: Option<ObjectId>,
) -> bool {
    match filter {
        TargetFilter::Any => true,
        TargetFilter::Typed(typed) => {
            if let Some(controller) = &typed.controller {
                if !entry_controller_matches(controller, record.controller, player) {
                    return false;
                }
            }
            if !typed.type_filters.iter().all(|type_filter| {
                entry_type_filter_matches(record, type_filter, all_creature_types)
            }) {
                return false;
            }
            typed.properties.iter().all(|prop| match prop {
                FilterProp::HasColor { color } => entry_color_matches(record, color),
                FilterProp::InZone { zone } => *zone == Zone::Battlefield,
                // CR 702.9b: keyword presence is read from the entry-time snapshot
                // (record.keywords) — "a creature with flying entered this turn".
                // allow-raw-authority: entry-time snapshot lookup on BattlefieldEntryRecord.keywords; no live object to consult
                FilterProp::WithKeyword { value } => record.keywords.contains(value),
                // CR 708.2: face-down status at entry time — "a face-down creature
                // entered this turn" (Tunnel Tipster). The entry snapshot captures
                // whether the object was face down when it entered (morph, disguise,
                // manifest, cloak), before any turn-face-up replacement applies.
                FilterProp::FaceDown => {
                    matches!(
                        record.face_state,
                        crate::types::game_state::FaceState::FaceDown
                    )
                }
                // CR 109.1: "another [type]" is a same-object identity check —
                // excludes the ability's own source object (e.g. Flying Drone's
                // "another creature with flying entered this turn"). Mirrors the
                // existing record-based Another check in game/filter.rs. With no
                // source context the predicate cannot exclude self, so it stays
                // false (the prior behavior for this prop on these paths).
                FilterProp::Another => source_id.is_some_and(|s| record.object_id != s),
                // CR 111.1 + CR 608.2i: use the token identity captured at entry.
                FilterProp::Token => record.token_status == Some(EntryTokenStatus::Token),
                FilterProp::NonToken => record.token_status == Some(EntryTokenStatus::Nontoken),
                _ => false,
            })
        }
        // CR 608.2i: the entry ledger is a look-back-in-time read, so a permanent that has
        // since left still counts. The connective recursion below is engine plumbing, not a
        // rules construct — only the MONOTONE connectives are supported. `any`/`all` are monotone
        // in the leaf verdict, so an unsupported leaf's fail-closed `false` can
        // only make the result more `false` — never a false positive.
        //
        // KNOWN COST of that monotonicity: under `Or`, an unsupported leaf turns
        // what is today a LOUD constant 0 into a SILENT PARTIAL COUNT — the
        // supported leaves still match and the dropped leaf is invisible.
        // Measured: `Or[Typed(Mount), Typed(Vehicle+Tapped)]` reads 0 today and
        // would read 1 post-change with one leaf silently dropped. Accepted here
        // because 0/5 migrating cards carry an unsupported `FilterProp` in a leaf
        // (`Another` IS supported), so there is no live undercount; a future card
        // that does needs the tri-state refactor below, not another connective.
        //
        // `TargetFilter::Not` is ANTI-monotone: it would invert an unsupported
        // leaf's fail-closed `false` into a false POSITIVE, so it stays in the
        // fail-closed arm until this matcher becomes tri-state (`Option<bool>`
        // with the callers failing closed on `None`). No printed card in the
        // class uses a top-level `Not` (measured: 0/34).
        TargetFilter::Or { filters } => filters.iter().any(|inner| {
            battlefield_entry_matches_filter(record, inner, player, all_creature_types, source_id)
        }),
        TargetFilter::And { filters } => filters.iter().all(|inner| {
            battlefield_entry_matches_filter(record, inner, player, all_creature_types, source_id)
        }),
        _ => false,
    }
}

/// CR 400.7: Record a zone-change snapshot for data-driven condition queries.
/// Returns the per-turn zone-change index assigned to this record.
pub fn record_zone_change(
    state: &mut crate::types::game_state::GameState,
    record: &mut crate::types::game_state::ZoneChangeRecord,
) -> usize {
    let object_id = record.object_id;
    let to_zone = record.to_zone;
    let turn_zone_change_index = state.zone_changes_this_turn.len();
    record.recorded_turn_number = state.turn_number;
    record.turn_zone_change_index = turn_zone_change_index;
    state.zone_changes_this_turn.push_back(record.clone());
    state.record_zone_change_library_knowledge_stamp(record);

    if to_zone == Zone::Battlefield {
        record_battlefield_entry(state, object_id);
    }

    turn_zone_change_index
}

/// CR 601.3: Verify casting restrictions are satisfied before allowing a spell to be cast.
pub fn check_casting_restrictions(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    source_id: ObjectId,
    restrictions: &[CastingRestriction],
) -> Result<(), EngineError> {
    let anchor = if restrictions.contains(&CastingRestriction::DuringCombat) {
        CombatWindowAnchor::CombatInProgress
    } else {
        CombatWindowAnchor::FirstCombatOfTurn
    };
    for restriction in restrictions {
        if !casting_restriction_applies(state, player, source_id, restriction, anchor) {
            return Err(EngineError::ActionNotAllowed(format!(
                "Casting restriction not satisfied: {restriction:?}"
            )));
        }
    }

    Ok(())
}

/// CR 602.5: A player can't begin to activate an ability that's prohibited from being activated.
pub fn check_activation_restrictions(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability_index: usize,
    restrictions: &[ActivationRestriction],
) -> Result<(), EngineError> {
    let gates = ActivationRestrictionStaticGates::compute(state);
    check_activation_restrictions_with_static_gates(
        state,
        player,
        source_id,
        ability_index,
        restrictions,
        &gates,
    )
}

pub fn check_activation_restrictions_with_static_gates(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability_index: usize,
    restrictions: &[ActivationRestriction],
    gates: &ActivationRestrictionStaticGates,
) -> Result<(), EngineError> {
    let anchor = if restrictions.contains(&ActivationRestriction::DuringCombat) {
        CombatWindowAnchor::CombatInProgress
    } else {
        CombatWindowAnchor::FirstCombatOfTurn
    };
    for restriction in restrictions {
        if !activation_restriction_applies(
            state,
            player,
            source_id,
            ability_index,
            restriction,
            gates,
            anchor,
        ) {
            return Err(EngineError::ActionNotAllowed(format!(
                "Activation restriction not satisfied: {restriction:?}"
            )));
        }
    }

    Ok(())
}

/// CR 302.6 + CR 602.5a: A creature's activated ability with the tap symbol ({T}) or
/// untap symbol ({Q}) in its activation cost can't be activated unless the creature has
/// been under its controller's control continuously since their most recent turn began.
/// Creatures with haste (CR 702.10c) are exempt.
///
/// This is a universal rule applied to every activated ability whose cost contains Tap
/// or Untap, regardless of Oracle text — it is not an `ActivationRestriction` variant
/// because it is not derivable from printed text. Delegates the summoning-sickness
/// determination to `summoning_sick_for_tap_ability`, which consults both the
/// `combat::has_summoning_sickness` base rule and the
/// `StaticMode::CanActivateAbilitiesAsThoughHaste` bypass (Tyvar, Jubilant Brawler).
///
/// Non-creature permanents with tap costs (e.g., Sensei's Divining Top) are unaffected:
/// `combat::has_summoning_sickness` returns false for non-creatures, matching the
/// wording "A creature's activated ability…". Animated permanents that are currently
/// creatures are correctly subject to the rule because the check reads the current
/// `GameObject::card_types` after layer evaluation.
pub(crate) fn check_summoning_sickness_for_cost(
    state: &crate::types::game_state::GameState,
    source: &GameObject,
    cost: &AbilityCost,
) -> Result<(), EngineError> {
    if !cost_contains_tap_or_untap(cost) {
        return Ok(());
    }
    // CR 701.26a + CR 508.1f: a permanent with a "can't become tapped" restriction
    // can't pay a {T} activation cost (the restriction is lifted only by attacker
    // declaration, which is not an activation cost). A {Q} untap cost is unaffected
    // — untapping is governed by `StaticMode::CantUntap`, not CantTap.
    if cost_contains_tap(cost) && object_cant_tap(state, source.id) {
        return Err(EngineError::ActionNotAllowed(
            "This permanent can't become tapped: its {T} ability can't be activated".to_string(),
        ));
    }
    if summoning_sick_for_tap_ability(state, source) {
        return Err(EngineError::ActionNotAllowed(
            "Creature has summoning sickness: activated abilities with {T} or {Q} \
             can't be activated this turn (CR 302.6)"
                .to_string(),
        ));
    }
    Ok(())
}

/// CR 602.5a + CR 702.10c: Does `obj` count as summoning-sick for the purpose of
/// activating a `{T}`/`{Q}` ability?
///
/// Returns `false` when `obj` is not summoning-sick at all. Otherwise it is
/// summoning-sick under the base rule, and we return `false` only when a
/// `StaticMode::CanActivateAbilitiesAsThoughHaste` static (Tyvar, Jubilant
/// Brawler) applies to `obj` — that static lifts the CR 602.5a activation gate
/// "as though those creatures had haste". This is the single shared predicate
/// used by both the activation-time check and the mana-source candidate
/// generation, so the bypass is honored uniformly across both paths.
pub(crate) fn summoning_sick_for_tap_ability(
    state: &crate::types::game_state::GameState,
    obj: &GameObject,
) -> bool {
    if !super::combat::has_summoning_sickness(obj) {
        return false;
    }
    !super::static_abilities::check_static_ability(
        state,
        StaticMode::CanActivateAbilitiesAsThoughHaste,
        &super::static_abilities::StaticCheckContext {
            target_id: Some(obj.id),
            ..Default::default()
        },
    )
}

/// Recursively inspects an `AbilityCost` for a `Tap` or `Untap` component, descending
/// into `Composite` costs. Used exclusively by `check_summoning_sickness_for_cost` to
/// gate the CR 302.6 check — no other caller should need to enumerate cost components.
fn cost_contains_tap_or_untap(cost: &AbilityCost) -> bool {
    match cost {
        AbilityCost::Tap | AbilityCost::Untap => true,
        AbilityCost::Composite { costs } => costs.iter().any(cost_contains_tap_or_untap),
        AbilityCost::OneOf { costs } => {
            !costs.is_empty() && costs.iter().all(cost_contains_tap_or_untap)
        }
        _ => false,
    }
}

/// Recursively inspects an `AbilityCost` for a `Tap` component only ({T}, not
/// {Q}). A `StaticMode::CantTap` restriction forbids *becoming tapped*, so it
/// gates a {T} cost but not a {Q} untap cost (that is `StaticMode::CantUntap`).
fn cost_contains_tap(cost: &AbilityCost) -> bool {
    match cost {
        AbilityCost::Tap => true,
        AbilityCost::Composite { costs } => costs.iter().any(cost_contains_tap),
        AbilityCost::OneOf { costs } => !costs.is_empty() && costs.iter().all(cost_contains_tap),
        _ => false,
    }
}

/// CR 701.26a + CR 508.1f: does `id` currently carry a "can't become tapped"
/// restriction (`StaticMode::CantTap`)? Single authority for the predicate,
/// consulted by every tap chokepoint (cost-driven taps via
/// [`tap_permanent_for_cost`], effect-driven taps via
/// `effects::tap_untap::process_one_tap`, {T}-ability activation legality, mana
/// -source readiness, and the AI/MP legal-action offers).
///
/// A restricted creature can still tap by attacking: CR 508.1f says tapping a
/// creature as it's declared an attacker isn't a cost, so the declare-attackers
/// path deliberately never consults this predicate.
pub(crate) fn object_cant_tap(state: &crate::types::game_state::GameState, id: ObjectId) -> bool {
    // Fast path: with no CantTap static anywhere on the board, nothing can be
    // restricted — skip the per-object layered-static scan entirely. This keeps
    // every routed tap chokepoint a zero-cost no-op in the common case.
    if !static_kind_present(state, StaticModeKind::CantTap) {
        return false;
    }
    let Some(obj) = state.objects.get(&id) else {
        return false;
    };
    // Intrinsic path: Ood Sphere's Red-Eye grants CantTap onto the goaded
    // creature's OWN `static_definitions` (a layer-6 `GrantStaticAbility`, the
    // same mechanism `AttackOnlyNeighbor` relies on), so
    // `active_static_definitions` yields it directly. A REMOTE CantTap (an
    // `affected` filter naming another permanent) is out of scope for every
    // current card; if one is ever printed, add the `check_static_ability(CantTap,
    // ctx{ target_id: Some(id) })` OR-branch here exactly as `CantAttack` does —
    // no call-site changes required.
    active_static_definitions(state, obj).any(|sd| matches!(sd.mode, StaticMode::CantTap))
}

/// CR 601.2b + CR 601.2h: whether `id` is held for the in-flight spell's
/// deferred tap cost (conspire or teamwork selected before targets). Until the
/// payment commit taps it, a held permanent can't pay another part of that cost
/// (convoke, Harmonize, another tap cost), and automatic payment won't tap it
/// for mana; the player may still tap it for mana (CR 601.2g,
/// `ManaActivationPurpose::Explicit`) if it is untapped again by the commit.
/// This is a payment reservation, not CR 701.26a "can't become
/// tapped", so effect taps and `object_cant_tap` don't read it. The single
/// authority read at every payment-eligibility chokepoint; the in-flight root is
/// `state.pending_cast` (published through `with_payment_root` during payment
/// preparation).
pub(crate) fn payment_tap_reserved(
    state: &crate::types::game_state::GameState,
    id: ObjectId,
) -> bool {
    state
        .pending_cast
        .as_deref()
        .is_some_and(|pending| pending.holds_tap_reservation(id))
}

/// CR 107.14 and CR 601.2h: energy held for a spell's locked costs is
/// unavailable to the mana abilities used to pay that same spell.
pub(crate) fn energy_available_for_payment(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
) -> u32 {
    let held = state
        .pending_cast
        .as_deref()
        .or_else(|| state.waiting_for.pending_cast_ref())
        .filter(|pending| pending.ability.controller == player)
        .map_or(0, |pending| pending.unpaid_replicate_energy);
    state
        .players
        .get(player.0 as usize)
        .map_or(0, |payer| payer.energy.saturating_sub(held))
}

/// CR 701.26a + CR 118.1: `payer` taps `id` to pay a cost, honoring any `StaticMode::CantTap`
/// ("can't become tapped") restriction. Single authority for every cost-driven
/// creature/permanent tap ({T} activation costs, convoke, crew, station, saddle,
/// harmonize, tap-N additional costs, {T} mana abilities) so the restriction is
/// enforced in exactly one place instead of being re-checked at each scattered
/// call site.
///
/// CR 508.1f attacker declaration is NOT a cost and never routes here, so a
/// restricted creature still taps by attacking. The rules-correct PRIMARY gate is
/// the choice/legal-action layer (a can't-tap creature is never offered to
/// crew/convoke/tap-for-cost); this error is the defensive backstop, mirroring
/// how `CantAttack` filters at declaration time yet still errors on an illegal
/// commit.
pub(crate) fn tap_permanent_for_cost(
    state: &mut crate::types::game_state::GameState,
    payer: PlayerId,
    id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    if object_cant_tap(state, id) {
        return Err(EngineError::ActionNotAllowed(
            "This permanent can't become tapped".to_string(),
        ));
    }
    if crate::game::object_state::resolve_and_apply_object_edit(
        state,
        id,
        crate::types::resolved_commands::ResolvedObjectStatus::Tapped,
        true,
    )
    .map_err(|error| EngineError::InvalidAction(error.to_string()))?
    {
        events.push(GameEvent::permanent_tapped(state, id, Some(payer), None));
    }
    Ok(())
}

/// CR 118.3 + CR 601.2h + CR 701.26b + CR 614.17b + CR 122.1d: Pay the untap
/// component of a cost by untapping one selected permanent. A prevented untap
/// (CR 614.17b; e.g. Blossombind's "can't become untapped") can't be chosen as
/// a cost event at all (CR 101.2), so reject without partial payment. Otherwise
/// route through the replacement pipeline and the shared untap transition, so a
/// stun counter replaces the untap with its removal (CR 122.1d) and the cost is
/// still paid. The existing class has no optional untap replacement; a choice
/// request during cost payment is rejected deterministically before any
/// transition applies rather than improvising a prompt mid-payment.
pub(crate) fn untap_permanent_for_cost(
    state: &mut crate::types::game_state::GameState,
    id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    let on_battlefield = state
        .objects
        .get(&id)
        .is_some_and(|object| object.zone == Zone::Battlefield);
    if !on_battlefield {
        return Err(EngineError::InvalidAction(
            "Permanent is not on the battlefield".to_string(),
        ));
    }
    if crate::game::replacement::untap_would_be_prevented(state, id) {
        return Err(EngineError::ActionNotAllowed(
            "This permanent can't become untapped".to_string(),
        ));
    }
    let proposed = crate::types::proposed_event::ProposedEvent::Untap {
        object_id: id,
        applied: std::collections::HashSet::new(),
    };
    match crate::game::replacement::replace_event(state, proposed, events) {
        crate::game::replacement::ReplacementResult::Execute(event) => {
            if let crate::types::proposed_event::ProposedEvent::Untap { object_id, .. } = event {
                crate::game::effects::tap_untap::apply_untap_transition(state, object_id, events)
                    .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
            }
            Ok(())
        }
        // A replacement that substitutes an alternative effect for the untap
        // (rather than preventing payment) completes the cost event.
        crate::game::replacement::ReplacementResult::Prevented => Ok(()),
        crate::game::replacement::ReplacementResult::NeedsChoice(_) => {
            Err(EngineError::ActionNotAllowed(
                "Untapping this permanent requires a replacement choice that cost payment does not support".to_string(),
            ))
        }
    }
}

/// CR 602.5b: If an activated ability has a restriction on its use (e.g., "Activate only once
/// each turn"), the restriction continues to apply even if its controller changes.
///
/// CR 602.5b + CR 602.5c + CR 113.2c: the per-instance usage key for the
/// ability at `ability_index` on `source_id`, bound at activation-check or
/// record time from the resolved definition — never stored on the def. The
/// index is not in the key: layer recomputes shift indices while the
/// acquisition (provenance stamp + rules text) stays the same. `None` when
/// the source or slot no longer resolves (e.g. the source was sacrificed to
/// pay its own cost before the placement recorded): the check side then reads
/// a missing entry as count 0 and the record side skips, matching today's
/// missing-entry semantics.
///
/// Shared with phase-ai's AI loop guards, which fold the same per-acquisition
/// budget through this helper rather than rebuilding the key. Keep the
/// `None` => count-0 / record-skip contract when changing this.
pub fn ability_usage_key(
    state: &crate::types::game_state::GameState,
    source_id: ObjectId,
    ability_index: usize,
) -> Option<AbilityUsageKey> {
    let definition =
        super::casting::activation_ability_definition(state, source_id, ability_index)?;
    Some(ability_usage_key_for_definition(source_id, &definition))
}

/// CR 602.2a + CR 113.2c: the key a resolution of `ability` is counted under:
/// its announced usage key when it carries one, else its source and stamped slot;
/// an ability with no slot is not counted.
pub fn ability_resolution_key(ability: &ResolvedAbility) -> Option<AbilityResolutionKey> {
    let ability_index = ability.ability_index?;
    Some(match ability.announced_usage_key.clone() {
        Some(key) => AbilityResolutionKey::Activated(key),
        None => AbilityResolutionKey::Indexed {
            source: ability.source_id,
            ability_index,
        },
    })
}

/// CR 602.2a + CR 602.5c: normalize the definition's `(cost, effect,
/// ability_tag)` triple. The fingerprint depends on the definition body
/// and is identical at load synthesis, runtime synthesis, layer
/// recompute, and index shift — cost concretization runs inside
/// `activation_ability_definition` before this is computed, so Brawl-style
/// placeholders never fingerprint as `{0}`.
///
/// CR 612.1 + CR 612.2: the triple is deworded through the engine's own
/// carrier classifier before fingerprinting — every serialized string leaf
/// sitting at a `Word`-classified carrier position (the exact positions a
/// text-changing effect may rewrite) is blanked, in BOTH word domains. A
/// Magical Hack rewrite moves only those leaves, so the post-rewrite live
/// re-derivation equals the announced key and the acquisition budget follows
/// the ability through the rewrite (CR 602.5c). Non-carrier leaves are
/// touched by neither rewrite nor dewording, so distinct bodies (two equip
/// costs, reconfigure's attach vs unattach modes) still fingerprint apart.
/// A spellbook instruction is fingerprinted without its list, which its text does
/// not hold and an older save does not have.
///
/// The normalized triple prints as its canonical JSON `Value`
/// (`serde_json::Map` is key-sorted, so the encoding is deterministic within
/// a save-compatible binary — saves already fail closed across binaries).
pub(crate) fn ability_text_fingerprint(definition: &AbilityDefinition) -> String {
    use crate::types::ability::TextWordDomain;
    use crate::types::text_word_carriers::{carrier_class, walk_strings, WordClass};
    let definition = super::effects::spellbook::ability_without_books(definition);
    let mut value = crate::types::display_only::rules_projection(&(
        &definition.cost,
        &definition.effect,
        &definition.ability_tag,
    ))
    .expect("ability triple serializes");
    walk_strings(&mut value, None, "", &mut |tag, key, leaf| {
        let is_word = [TextWordDomain::ColorWord, TextWordDomain::BasicLandType]
            .iter()
            .any(|domain| carrier_class(tag, key, *domain) == Some(WordClass::Word));
        if is_word {
            leaf.clear();
        }
    });
    format!("{value:?}")
}

/// CR 113.2c + CR 602.5c: identical abilities granted by different transient
/// modifications have independent activation budgets.
pub fn ability_fingerprint(definition: &AbilityDefinition) -> String {
    let text = ability_text_fingerprint(definition);
    match definition.activated_ability_grant {
        Some(grant) => format!("{text}@{}:{}", grant.transient_id, grant.mod_index),
        None => text,
    }
}

/// Returns true iff `fingerprint` already ends with `@<transient_id>:<mod_index>`.
fn has_grant_identity_suffix(fingerprint: &str) -> bool {
    let Some((_, suffix)) = fingerprint.rsplit_once('@') else {
        return false;
    };
    let Some((transient_id, mod_index)) = suffix.split_once(':') else {
        return false;
    };
    !transient_id.is_empty()
        && !mod_index.is_empty()
        && transient_id.bytes().all(|b| b.is_ascii_digit())
        && mod_index.bytes().all(|b| b.is_ascii_digit())
}

/// The grant instances a decoded save had already stamped on its permanents.
/// Their tallies were written with the grant identity, so they own no
/// identity-less key. Captured at decode, before rehydration and the layer pass
/// rewrite the saved abilities.
#[derive(Debug, Default)]
pub(crate) struct SavedGrantStamps(std::collections::HashSet<(ObjectId, u64, usize)>);

impl SavedGrantStamps {
    pub(crate) fn capture(state: &crate::types::game_state::GameState) -> Self {
        Self(
            state
                .objects
                .iter()
                .flat_map(|(&id, obj)| {
                    obj.abilities
                        .iter()
                        .filter_map(move |def| def.activated_ability_grant)
                        .map(move |grant| (id, grant.transient_id, grant.mod_index))
                })
                .collect(),
        )
    }

    fn contains(&self, id: ObjectId, grant: crate::types::ability::ActivatedAbilityGrant) -> bool {
        self.0.contains(&(id, grant.transient_id, grant.mod_index))
    }
}

/// CR 602.5b: the restrictions that are checked against an activation tally.
fn reads_activation_tally(restriction: &ActivationRestriction) -> bool {
    matches!(
        restriction,
        ActivationRestriction::OnlyOnceEachTurn
            | ActivationRestriction::OnlyOnce
            | ActivationRestriction::MaxTimesEachTurn { .. }
    )
}

#[derive(Default)]
struct LegacyGrantCandidates {
    grant_keys: Vec<AbilityUsageKey>,
    non_grant_count: usize,
}

/// CR 602.5c + CR 113.2c: migrate activation budgets saved under a legacy
/// fingerprint (pre-grant-identity, no `@transient_id:mod_index` suffix) onto
/// the live grant instances stamped by the layer pass.
///
/// Only a grant the save held without an identity can own a legacy key. A save
/// that stamped its grants writes identity-less keys for printed and static
/// abilities alone, and those are left as they are.
///
/// - A key already carrying `@transient_id:mod_index` is left unchanged.
/// - A key whose ability has no restriction that reads a tally is left unchanged.
/// - A legacy key matching no newly stamped grant is left unchanged.
/// - A legacy key matching exactly one newly stamped grant and no unstamped
///   ability on that permanent moves onto that grant's key.
/// - A legacy key matching several of these, at least one a newly stamped grant
///   (or colliding with an existing new-format entry), is ambiguous and refuses
///   the save.
pub(crate) fn migrate_legacy_activation_budgets(
    state: &mut crate::types::game_state::GameState,
    saved_stamps: &SavedGrantStamps,
) -> Result<(), crate::types::game_state::PersistedRestoreError> {
    use crate::types::game_state::PersistedRestoreError;

    let mut candidates: std::collections::HashMap<AbilityUsageKey, LegacyGrantCandidates> =
        std::collections::HashMap::new();
    for (&id, obj) in state.objects.iter() {
        for def in obj.abilities.iter() {
            if !def
                .activation_restrictions
                .iter()
                .any(reads_activation_tally)
                || def
                    .activated_ability_grant
                    .is_some_and(|grant| saved_stamps.contains(id, grant))
            {
                continue;
            }
            let legacy_key = AbilityUsageKey {
                source: id,
                provenance: def.granting_object,
                description: def.description.clone(),
                fingerprint: ability_text_fingerprint(def),
                grant_chain: def.grant_chain.clone(),
            };
            let entry = candidates.entry(legacy_key).or_default();
            if def.activated_ability_grant.is_some() {
                entry
                    .grant_keys
                    .push(ability_usage_key_for_definition(id, def));
            } else {
                entry.non_grant_count += 1;
            }
        }
    }

    let resolve_legacy_key =
        |key: &AbilityUsageKey| -> Result<Option<AbilityUsageKey>, PersistedRestoreError> {
            if has_grant_identity_suffix(&key.fingerprint) {
                return Ok(None);
            }
            let Some(matched) = candidates.get(key) else {
                return Ok(None);
            };
            if matched.grant_keys.is_empty() {
                return Ok(None);
            }
            if matched.grant_keys.len() == 1 && matched.non_grant_count == 0 {
                return Ok(Some(matched.grant_keys[0].clone()));
            }
            Err(PersistedRestoreError::AmbiguousLegacyActivationBudget {
                object_id: key.source,
            })
        };

    let migrate_map =
        |map: &mut im::HashMap<AbilityUsageKey, u32>| -> Result<(), PersistedRestoreError> {
            if map.is_empty() {
                return Ok(());
            }
            let entries: Vec<(AbilityUsageKey, u32)> =
                map.iter().map(|(k, v)| (k.clone(), *v)).collect();
            let mut migrated = im::HashMap::new();
            for (key, count) in entries {
                let target = match resolve_legacy_key(&key)? {
                    Some(live_key) => live_key,
                    None => key,
                };
                let source = target.source;
                if migrated.insert(target, count).is_some() {
                    return Err(PersistedRestoreError::AmbiguousLegacyActivationBudget {
                        object_id: source,
                    });
                }
            }
            *map = migrated;
            Ok(())
        };

    migrate_map(&mut state.activated_abilities_this_turn)?;
    migrate_map(&mut state.activated_abilities_this_game)?;
    state.visit_mut_live_announced_usage_keys(&mut |key| {
        if let Some(live_key) = resolve_legacy_key(key)? {
            *key = live_key;
        }
        Ok(())
    })?;
    Ok(())
}

/// CR 602.2a: pure constructor for the per-instance usage key from an
/// already-resolved definition (the announcement's own def, or the check
/// side's live re-derivation). The announcement capture path binds the key
/// here; the check side reaches the same value through `ability_usage_key`.
pub fn ability_usage_key_for_definition(
    source_id: ObjectId,
    definition: &AbilityDefinition,
) -> AbilityUsageKey {
    AbilityUsageKey {
        source: source_id,
        provenance: definition.granting_object,
        description: definition.description.clone(),
        fingerprint: ability_fingerprint(definition),
        grant_chain: definition.grant_chain.clone(),
    }
}

/// CR 602.2 + CR 601.2i: `record` is the activation's facts captured before
/// its cost was paid; it joins the activator's turn journal here. `key` is
/// the announcement-bound usage key the placement consumed off the placed
/// entry — never re-derived here, so a cost that moved the source cannot
/// unresolve the slot (CR 400.7).
pub fn record_ability_activation(
    state: &mut crate::types::game_state::GameState,
    key: AbilityUsageKey,
    record: Option<crate::types::game_state::AbilityActivationRecord>,
) -> AbilityUsageKey {
    crate::game::ledger::record_ability_activation(state, key.clone(), record)
        .expect("activated ability must have a valid ledger prefix");
    key
}

/// CR 702.142b: Compute the effective per-turn activation limit for an ability.
/// Normally `OnlyOnceEachTurn` means limit = 1, but `ModifyActivationLimit` statics
/// can override this for abilities matching a keyword tag (e.g., boast).
fn effective_activation_limit(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability_index: usize,
    gates: &ActivationRestrictionStaticGates,
) -> u32 {
    // Check if the ability at this index has a keyword tag
    let ability_tag = state
        .objects
        .get(&source_id)
        .and_then(|obj| obj.abilities.get(ability_index))
        .and_then(|def| def.ability_tag);
    let Some(tag) = ability_tag else {
        return 1; // No tag → default once-per-turn
    };
    activation_limit_from_statics(state, player, source_id, tag.keyword_str(), gates)
}

/// CR 606.3 + CR 611.3a: The loyalty-activation cap's static term — the max
/// `new_limit` over `ModifyActivationLimit { keyword: "loyalty" }` statics
/// (Oath of Teferi class) whose controller is `player` and whose affected
/// filter matches the planeswalker `source_id`. Base limit 1; max semantics
/// (multiple Oaths do not stack, per the card's ruling). Read live at
/// activation time — nothing is latched. Fills `None` gates via the O(1)
/// presence index.
pub(crate) fn loyalty_activation_cap_from_statics(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    source_id: ObjectId,
    gates: Option<&ActivationRestrictionStaticGates>,
) -> u32 {
    match gates {
        Some(gates) => activation_limit_from_statics(state, player, source_id, "loyalty", gates),
        None => activation_limit_from_statics(
            state,
            player,
            source_id,
            "loyalty",
            &ActivationRestrictionStaticGates::compute(state),
        ),
    }
}

/// CR 602.5b: Scan the battlefield for `ModifyActivationLimit` statics that
/// raise the activation cap for `keyword`-tagged abilities on `source_id`. The
/// static is scope-agnostic (it reads no per-turn/per-game counter), so both the
/// per-turn (`effective_activation_limit`) and per-game
/// (`effective_activation_limit_per_game`) paths share this scan. Base limit 1.
fn activation_limit_from_statics(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    source_id: ObjectId,
    keyword: &str,
    gates: &ActivationRestrictionStaticGates,
) -> u32 {
    if !gates.has_modify_activation_limit {
        return 1;
    }

    let mut limit: u32 = 1;
    crate::game::perf_counters::record_restriction_static_exact_scan();
    for (bf_obj, static_def) in
        crate::game::functioning_abilities::battlefield_active_statics(state)
    {
        if bf_obj.controller != player {
            continue;
        }
        if let StaticMode::ModifyActivationLimit {
            keyword: ref kw,
            new_limit,
        } = static_def.mode
        {
            if kw == keyword {
                // Check if the source object is affected by this static
                if static_def.affected.as_ref().is_some_and(|filter| {
                    super::filter::matches_target_filter(
                        state,
                        source_id,
                        filter,
                        &super::filter::FilterContext::from_source_with_controller(
                            bf_obj.id,
                            bf_obj.controller,
                        ),
                    )
                }) {
                    limit = limit.max(u32::from(new_limit));
                }
            }
        }
    }
    limit
}

/// CR 602.5b: Compute the effective per-game activation limit for
/// an ability carrying `ActivationRestriction::OnlyOnce`. Base limit 1, raised by
/// `ModifyActivationLimit` statics (Wonder Man / Hollywood Hero). Returns only
/// the cap — the per-game counter comparison stays in the `OnlyOnce` consult arm,
/// so the per-game and per-turn counters/scopes are never conflated.
fn effective_activation_limit_per_game(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability_index: usize,
    gates: &ActivationRestrictionStaticGates,
) -> u32 {
    let ability_tag = state
        .objects
        .get(&source_id)
        .and_then(|obj| obj.abilities.get(ability_index))
        .and_then(|def| def.ability_tag);
    let Some(tag) = ability_tag else {
        return 1; // No tag → default once-per-game
    };
    activation_limit_from_statics(state, player, source_id, tag.keyword_str(), gates)
}

/// CR 606.3 + CR 304.5 + CR 702.6a: Single matching authority for an
/// `ActivateAsInstant` static definition, shared by printed/emblem statics
/// (`game_active_statics`) and live player-scoped transient continuous effects.
fn activate_as_instant_def_matches(
    state: &crate::types::game_state::GameState,
    source_id: ObjectId,
    ability_tag: Option<AbilityTag>,
    cost_categories: &[CostCategory],
    def: &StaticDefinition,
    static_source_id: ObjectId,
    controller: PlayerId,
) -> bool {
    let StaticMode::ActivateAsInstant {
        cost_category: permitted_category,
        keyword,
    } = &def.mode
    else {
        return false;
    };
    // CR 702.6a class-narrowing: when the static names an ability tag
    // (Leonin Shikari's "equip abilities"), match the activating
    // ability's `AbilityTag` directly instead of its cost category.
    // The tagged class isn't defined by cost shape — an Equip ability
    // with a non-mana cost (e.g. a sacrifice cost) still carries
    // `AbilityTag::Equip` and must still gain the permission — so
    // `cost_category` is only consulted when there's no tag to match.
    match keyword {
        Some(keyword) => {
            if ability_tag != Some(*keyword) {
                return false;
            }
        }
        None => {
            if !cost_categories.contains(permitted_category) {
                return false;
            }
        }
    }
    // CR 109.5 + CR 608.2c: Evaluate the affected filter against the granting
    // player's controller context (safe even when a resolution-installed source
    // has moved to graveyard or exile).
    def.affected.as_ref().is_some_and(|filter| {
        super::filter::matches_target_filter(
            state,
            source_id,
            filter,
            &super::filter::FilterContext::from_source_with_controller(
                static_source_id,
                controller,
            ),
        )
    })
}

fn has_activate_as_instant_permission(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability_index: usize,
    gates: &ActivationRestrictionStaticGates,
) -> bool {
    // CR 702.6a: use the same effective-ability lookup as activation itself
    // (`activation_ability_definition`), not the raw stored `obj.abilities`
    // list — a runtime-granted Equip ability (e.g. from a keyword-granting
    // effect) lives past the end of that list and is synthesized on demand,
    // so reading `obj.abilities` directly would silently miss it and deny
    // the permission to every dynamically granted Equip ability.
    let Some(ability) =
        super::casting::activation_ability_definition(state, source_id, ability_index)
    else {
        return false;
    };
    let cost_categories = ability.cost_categories();
    if cost_categories.is_empty() {
        return false;
    }

    let ability_tag = ability.ability_tag;

    // CR 114.4: emblem abilities function in the command zone, so the static
    // permission scan is game-scoped (battlefield + command zone), not
    // battlefield-only — Teferi's Talent / Temporal Archmage emblems grant
    // instant loyalty timing from the command zone. This aligns the exact scan
    // with its presence gate, which already folds command-zone statics (the
    // layers refresh builds it from `game_functioning_statics`).
    let static_scan = || {
        crate::game::perf_counters::record_restriction_static_exact_scan();
        crate::game::functioning_abilities::game_active_statics(state).any(
            |(static_source, def)| {
                static_source.controller == player
                    && activate_as_instant_def_matches(
                        state,
                        source_id,
                        ability_tag,
                        &cost_categories,
                        def,
                        static_source.id,
                        static_source.controller,
                    )
            },
        )
    };

    // CR 611.2 + CR 611.2c + CR 606.3 + CR 304.5: Resolution-installed
    // player-scoped instant-timing permissions (e.g. Jace's Machinations).
    // `player_scoped_transient_grant_definitions` owns the player scope and the
    // CR 611.2b liveness gate; this scan only decides whether a live grant of
    // this definition matches the activating ability. Unlike object-targeted
    // continuous effects, rules-modifying continuous effects apply dynamically
    // to objects matching `definition.affected` throughout their duration
    // (CR 611.2c) and survive their source leaving the stack/graveyard.
    let transient_scan = || {
        super::static_abilities::player_scoped_transient_grant_definitions(state, Some(player)).any(
            |(static_source_id, controller, definition)| {
                // CR 611.2c: This resolution-generated rules effect applies dynamically.
                // Evaluate the granted definition's condition against the current state.
                if let Some(ref condition) = definition.condition {
                    if !super::layers::evaluate_condition(
                        state,
                        condition,
                        player,
                        static_source_id,
                    ) {
                        return false;
                    }
                }
                activate_as_instant_def_matches(
                    state,
                    source_id,
                    ability_tag,
                    &cost_categories,
                    definition,
                    static_source_id,
                    controller,
                )
            },
        )
    };

    match gates.activate_as_instant_sources {
        ActivateAsInstantSources::None => false,
        ActivateAsInstantSources::StaticOnly => static_scan(),
        ActivateAsInstantSources::TransientOnly => transient_scan(),
        ActivateAsInstantSources::Both => static_scan() || transient_scan(),
    }
}

/// CR 307.5: Does `restriction` confine `player`'s activation of ability
/// `ability_index` of `source_id` to sorcery timing (priority in a main phase
/// of their turn with an empty stack), as things stand now? The one timing
/// classification that activation legality (`activation_restriction_applies`)
/// and [`ability_confined_to_sorcery_timing`] share, so neither restates it and
/// a new restriction must be classified here. `gates` are the caller's
/// precomputed static gates; `None` computes them only for the arm that reads
/// them (as [`loyalty_activation_cap_from_statics`] does).
fn restriction_confines_to_sorcery_timing(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability_index: usize,
    restriction: &ActivationRestriction,
    gates: Option<&ActivationRestrictionStaticGates>,
) -> bool {
    match restriction {
        // CR 602.5d + CR 606.3: "Activate only as a sorcery", which is also a
        // loyalty ability's timing, unless an ActivateAsInstant static lets
        // `player` activate it any time they could cast an instant (CR 304.5;
        // The Wandering Emperor, Leonin Shikari).
        ActivationRestriction::AsSorcery => {
            let permitted = match gates {
                Some(gates) => has_activate_as_instant_permission(
                    state,
                    player,
                    source_id,
                    ability_index,
                    gates,
                ),
                None => has_activate_as_instant_permission(
                    state,
                    player,
                    source_id,
                    ability_index,
                    &ActivationRestrictionStaticGates::compute(state),
                ),
            };
            !permitted
        }
        // CR 702.62a: "If you could begin to cast this card": confined unless the card is an
        // instant (CR 304.1) or its cast could begin at instant speed now. A missing source
        // makes no claim; legality refuses it separately.
        ActivationRestriction::MatchesCardCastTiming => {
            state.objects.get(&source_id).is_some_and(|obj| {
                !obj.card_types.core_types.contains(&CoreType::Instant)
                    && !hand_cast_may_begin_at_instant_speed(state, player, source_id)
            })
        }
        // Not sorcery timing: other windows, activation counts, conditions
        // and source states.
        ActivationRestriction::AsInstant
        | ActivationRestriction::DuringYourTurn
        | ActivationRestriction::DuringYourUpkeep
        | ActivationRestriction::DuringCombat
        | ActivationRestriction::BeforeAttackersDeclared
        | ActivationRestriction::BeforeCombatDamage
        | ActivationRestriction::OnlyOnceEachTurn
        | ActivationRestriction::OnlyOnce
        | ActivationRestriction::MaxTimesEachTurn { .. }
        | ActivationRestriction::RequiresCondition { .. }
        | ActivationRestriction::IsSolved
        | ActivationRestriction::SourceIsHarnessed
        | ActivationRestriction::ClassLevelIs { .. }
        | ActivationRestriction::LevelCounterRange { .. }
        | ActivationRestriction::CounterThreshold { .. } => false,
    }
}

fn activation_restriction_applies(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability_index: usize,
    restriction: &ActivationRestriction,
    gates: &ActivationRestrictionStaticGates,
    anchor: CombatWindowAnchor,
) -> bool {
    // CR 602.5c: the usage budget is per acquisition, not per index. A slot
    // that no longer resolves reads a missing entry as count 0.
    let key = ability_usage_key(state, source_id, ability_index);

    match restriction {
        // CR 602.5d: "Activate only as a sorcery" means the player must follow sorcery timing rules.
        // The window is tested first, so the ActivateAsInstant scan runs only outside it.
        ActivationRestriction::AsSorcery => {
            is_sorcery_speed_window(state, player)
                || !restriction_confines_to_sorcery_timing(
                    state,
                    player,
                    source_id,
                    ability_index,
                    restriction,
                    Some(gates),
                )
        }
        // CR 304.5 + CR 605.3a: This printed restriction limits mana activation to priority.
        ActivationRestriction::AsInstant => {
            matches!(state.waiting_for, crate::types::WaitingFor::Priority { player: holder } if holder == player)
                && state.pending_cast.is_none()
        }
        // CR 702.62a + CR 702.62c: "If you could begin to cast this card by putting it onto the
        // stack from your hand": its timing, split second, and the prohibitions checked by the cast
        // proposal. The window is tested first, so the flash scans run only outside it. A missing
        // source can't be activated.
        ActivationRestriction::MatchesCardCastTiming => {
            (is_sorcery_speed_window(state, player)
                || !restriction_confines_to_sorcery_timing(
                    state,
                    player,
                    source_id,
                    ability_index,
                    restriction,
                    Some(gates),
                ))
                && super::casting::hand_cast_may_begin(state, player, source_id)
        }
        // CR 602.5 + CR 805.4a: on a shared team turn "your turn" is every active team member's.
        ActivationRestriction::DuringYourTurn => super::players::is_turn_player(state, player),
        ActivationRestriction::DuringYourUpkeep => {
            super::players::is_turn_player(state, player) && state.phase == Phase::Upkeep
        }
        // CR 500.1 + CR 506.1: combat-phase activation windows.
        ActivationRestriction::DuringCombat => state.phase.is_combat(),
        ActivationRestriction::BeforeAttackersDeclared => {
            before_combat_step(state, Phase::DeclareAttackers, anchor)
        }
        ActivationRestriction::BeforeCombatDamage => {
            before_combat_step(state, Phase::CombatDamage, anchor)
        }
        // CR 602.5b: Per-turn activation limit tracked via ability activation counter.
        // CR 702.142b: ModifyActivationLimit statics may raise the limit for tagged abilities.
        ActivationRestriction::OnlyOnceEachTurn => {
            let current_count = key
                .as_ref()
                .and_then(|key| state.activated_abilities_this_turn.get(key).copied())
                .unwrap_or(0);
            let limit = effective_activation_limit(state, player, source_id, ability_index, gates);
            current_count < limit
        }
        // CR 602.5b: Per-object activation limit. `zones::move_to_zone` clears
        // this count when CR 400.7 makes the stored id represent a new object.
        // ModifyActivationLimit statics (Wonder Man) may raise the per-game cap
        // above 1, so the gate is `count < limit`, not `count == 0`.
        ActivationRestriction::OnlyOnce => {
            let count = key
                .as_ref()
                .and_then(|key| state.activated_abilities_this_game.get(key).copied())
                .unwrap_or(0);
            count
                < effective_activation_limit_per_game(
                    state,
                    player,
                    source_id,
                    ability_index,
                    gates,
                )
        }
        // CR 602.5b: Per-turn activation count limit (e.g. "Activate only twice each turn").
        ActivationRestriction::MaxTimesEachTurn { count } => {
            key.as_ref()
                .and_then(|key| state.activated_abilities_this_turn.get(key).copied())
                .unwrap_or(0)
                < u32::from(*count)
        }
        // CR 201.5a + CR 602.5c: the condition reads the granter stamped on the ability being activated.
        ActivationRestriction::RequiresCondition { condition } => {
            condition.as_ref().is_none_or(|cond| {
                let granting_object = state
                    .objects
                    .get(&source_id)
                    .and_then(|obj| obj.abilities.get(ability_index))
                    .and_then(|ability| ability.granting_object);
                evaluate_condition_for_granter(state, player, source_id, granting_object, cond)
            })
        }
        // CR 720.3c: Only activatable while the source Case is solved.
        ActivationRestriction::IsSolved => state
            .objects
            .get(&source_id)
            .and_then(|obj| obj.case_state.as_ref())
            .is_some_and(|cs| cs.is_solved),
        // CR 701.64b + CR 702.186b: ∞ activated ability is present (legal to
        // activate) only while the source permanent is harnessed.
        ActivationRestriction::SourceIsHarnessed => state
            .objects
            .get(&source_id)
            .is_some_and(|obj| obj.harnessed),
        // CR 717.2a: "[Cost]: Level N" activates only while the Class is level N-1.
        // CR 717.2d: a source with no stored level is level 1, so a Class copy
        // (Mirrormade) can gain its first level like any printed Class.
        ActivationRestriction::ClassLevelIs { level } => state
            .objects
            .get(&source_id)
            .is_some_and(|obj| obj.level() == *level),
        // CR 711.2a + CR 711.2b: Leveler counter range — activatable when source has
        // level counters in the specified range [minimum, maximum] (or >= minimum if unbounded).
        ActivationRestriction::LevelCounterRange { minimum, maximum } => {
            let level_counter = CounterType::Generic("level".to_string());
            let count = state
                .objects
                .get(&source_id)
                .and_then(|obj| obj.counters(Reader::Ability).get(&level_counter))
                .copied()
                .unwrap_or(0);
            count >= *minimum && maximum.is_none_or(|max| count <= max)
        }
        // CR 722.2a: "{N+}[abilities]" gate — activatable when the source has `minimum`
        // (and at most `maximum`, if specified) counters matching `counters`.
        // `CounterMatch::Any` sums across every counter type on the source;
        // `OfType(ct)` reads a single type. Mirrors `StaticCondition::HasCounters`
        // evaluation in `layers.rs` and `TriggerCondition::HasCounters` in `triggers.rs`.
        ActivationRestriction::CounterThreshold {
            counters,
            minimum,
            maximum,
        } => {
            // CR 122.1: exact total, compared in u64 so an upper bound is never
            // satisfied by a count that actually exceeds it.
            let count = state
                .objects
                .get(&source_id)
                .map(|obj| counters.count_in(obj.counters(Reader::Ability)))
                .unwrap_or(0);
            crate::game::conditions::counter_count_within_bounds(count, *minimum, *maximum)
        }
    }
}

/// CR 601.3: Evaluate individual casting restrictions against the current game state.
fn casting_restriction_applies(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    source_id: ObjectId,
    restriction: &CastingRestriction,
    anchor: CombatWindowAnchor,
) -> bool {
    match restriction {
        // CR 307.1: A player may cast a sorcery during a main phase of their turn when the stack is empty.
        CastingRestriction::AsSorcery => is_sorcery_speed_window(state, player),
        CastingRestriction::DuringCombat => state.phase.is_combat(),
        // CR 102.3 / CR 805.4a: "an opponent's turn" is a team-aware relation.
        // Under shared team turns a turn where a teammate holds `active_player`
        // still belongs to the caster's own team, so `active_player != player`
        // over-permits. Same authority as `ParsedCondition::IsOpponentsTurn`.
        CastingRestriction::DuringOpponentsTurn => super::players::is_opponents_turn(state, player),
        // CR 601.3 + CR 805.4a: on a shared team turn "your turn" is every active team member's.
        CastingRestriction::DuringYourTurn => super::players::is_turn_player(state, player),
        CastingRestriction::DuringYourUpkeep => {
            super::players::is_turn_player(state, player) && state.phase == Phase::Upkeep
        }
        CastingRestriction::DuringOpponentsUpkeep => {
            super::players::is_opponents_turn(state, player) && state.phase == Phase::Upkeep
        }
        CastingRestriction::DuringAnyUpkeep => state.phase == Phase::Upkeep,
        CastingRestriction::DuringYourEndStep => {
            super::players::is_turn_player(state, player) && state.phase == Phase::End
        }
        CastingRestriction::DuringOpponentsEndStep => {
            super::players::is_opponent(state, player, state.active_player)
                && state.phase == Phase::End
        }
        // CR 508.1: Declare attackers step.
        CastingRestriction::DeclareAttackersStep => state.phase == Phase::DeclareAttackers,
        // CR 509.1: Declare blockers step.
        CastingRestriction::DeclareBlockersStep => state.phase == Phase::DeclareBlockers,
        CastingRestriction::BeforeAttackersDeclared => {
            before_combat_step(state, Phase::DeclareAttackers, anchor)
        }
        CastingRestriction::BeforeBlockersDeclared => {
            before_combat_step(state, Phase::DeclareBlockers, anchor)
        }
        // CR 509.1 + CR 510.1 + CR 511.1: "after blockers are declared" opens
        // once the declare-blockers turn-based action has placed blockers and
        // stays open through combat damage and end of combat — the exact
        // complement of BeforeBlockersDeclared within the combat phase (CR 506.1).
        // ANDed with the separately-emitted DuringCombat, the effective
        // legal window is exactly these three steps.
        CastingRestriction::AfterBlockersDeclared => matches!(
            state.phase,
            Phase::DeclareBlockers | Phase::CombatDamage | Phase::EndCombat
        ),
        CastingRestriction::BeforeCombatDamage => {
            before_combat_step(state, Phase::CombatDamage, anchor)
        }
        CastingRestriction::AfterCombat => matches!(
            state.phase,
            Phase::EndCombat | Phase::PostCombatMain | Phase::End | Phase::Cleanup
        ),
        CastingRestriction::RequiresCondition { condition } => condition
            .as_ref()
            .is_none_or(|cond| evaluate_condition(state, player, source_id, cond)),
        // Not a timing gate: "can't spend mana" restricts how the cost is paid,
        // never when. Always satisfied here; enforced in the mana-payment path.
        CastingRestriction::CantSpendMana => true,
        // CR 601.2b / CR 601.2h: "Spend only ... on X" restricts how the cost is paid,
        // never when. Always satisfied here; enforced in the mana-payment path.
        CastingRestriction::SpendOnlyOnX { .. } => true,
        // CR 601.2b + CR 107.3a: "X can't be 0" bounds the announced X, never when the
        // spell may be cast. Always satisfied here; enforced at the announcement
        // (`casting::announced_x_floor`).
        CastingRestriction::MinimumX { .. } => true,
        // CR 601.3 + CR 113.6f: the cast's ORIGIN zone must be one the object
        // may be cast from. Consulted at announcement, where the object still
        // occupies its origin — unless an in-flight pending cast (CR 601.2a has
        // already moved it to the stack) records it. The persisted post-finalize
        // origin is deliberately NOT consulted: at a NEW announcement it can only
        // describe a PREVIOUS cast of this object, and a stale graveyard stamp
        // must not admit a later hand cast. The origin zone's owner is the
        // object's owner (CR 400.3).
        CastingRestriction::OnlyFromZones { .. } => {
            // CR 707.12 + CR 113.6f: A copy of a card synthesized physically in
            // exile carries its logical cast origin (`copied_from_zone`, both
            // zone and zone owner); non-copy objects use their pending/live origin.
            let origin = state.objects.get(&source_id).map(|obj| {
                obj.copied_from_zone.unwrap_or_else(|| CastOrigin {
                    zone: super::casting::pending_cast_origin_zone_for(state, source_id)
                        .unwrap_or(obj.zone),
                    zone_owner: obj.owner,
                })
            });
            restriction_permits_cast_origin(restriction, player, origin)
        }
    }
}

/// CR 601.3 + CR 113.6f: whether an object's own casting restrictions permit
/// `caster` to cast it from `origin`. The single answer to the cast-origin
/// question, shared by the announcement check ([`check_casting_restrictions`])
/// and the CR 707.12 cast-a-copy routes, which create the copy in the
/// original's zone and cast it from there without announcing through the cast
/// pipeline.
///
/// `origin: None` means the caller can't establish the origin. A restriction on
/// the origin then refuses (fail closed); every other restriction is
/// origin-independent and permits.
pub(crate) fn restrictions_permit_cast_origin(
    restrictions: &[CastingRestriction],
    caster: PlayerId,
    origin: Option<CastOrigin>,
) -> bool {
    restrictions
        .iter()
        .all(|restriction| restriction_permits_cast_origin(restriction, caster, origin))
}

fn restriction_permits_cast_origin(
    restriction: &CastingRestriction,
    caster: PlayerId,
    origin: Option<CastOrigin>,
) -> bool {
    match restriction {
        CastingRestriction::OnlyFromZones { zones, pool } => origin.is_some_and(|origin| {
            zones.contains(&origin.zone) && cast_origin_in_pool(origin, *pool, caster)
        }),
        // Timing, condition, payment and announcement restrictions say nothing about origin.
        CastingRestriction::AsSorcery
        | CastingRestriction::DuringCombat
        | CastingRestriction::DuringOpponentsTurn
        | CastingRestriction::DuringYourTurn
        | CastingRestriction::DuringYourUpkeep
        | CastingRestriction::DuringOpponentsUpkeep
        | CastingRestriction::DuringAnyUpkeep
        | CastingRestriction::DuringYourEndStep
        | CastingRestriction::DuringOpponentsEndStep
        | CastingRestriction::DeclareAttackersStep
        | CastingRestriction::DeclareBlockersStep
        | CastingRestriction::BeforeAttackersDeclared
        | CastingRestriction::BeforeBlockersDeclared
        | CastingRestriction::AfterBlockersDeclared
        | CastingRestriction::BeforeCombatDamage
        | CastingRestriction::AfterCombat
        | CastingRestriction::RequiresCondition { .. }
        | CastingRestriction::CantSpendMana
        | CastingRestriction::SpendOnlyOnX { .. }
        | CastingRestriction::MinimumX { .. } => true,
    }
}

/// CR 601.2b + CR 107.3a: each casting restriction's contribution to the
/// lowest X the caster may announce. Exhaustive: a new restriction variant
/// must decide its X floor here.
pub(crate) fn restriction_announced_x_floor(restriction: &CastingRestriction) -> Option<u32> {
    match restriction {
        CastingRestriction::MinimumX { value } => Some(*value),
        // Timing, condition, origin and payment restrictions bound when, where
        // or how a spell is cast, never which X is announced.
        CastingRestriction::AsSorcery
        | CastingRestriction::DuringCombat
        | CastingRestriction::DuringOpponentsTurn
        | CastingRestriction::DuringYourTurn
        | CastingRestriction::DuringYourUpkeep
        | CastingRestriction::DuringOpponentsUpkeep
        | CastingRestriction::DuringAnyUpkeep
        | CastingRestriction::DuringYourEndStep
        | CastingRestriction::DuringOpponentsEndStep
        | CastingRestriction::DeclareAttackersStep
        | CastingRestriction::DeclareBlockersStep
        | CastingRestriction::BeforeAttackersDeclared
        | CastingRestriction::BeforeBlockersDeclared
        | CastingRestriction::AfterBlockersDeclared
        | CastingRestriction::BeforeCombatDamage
        | CastingRestriction::AfterCombat
        | CastingRestriction::RequiresCondition { .. }
        | CastingRestriction::CantSpendMana
        | CastingRestriction::SpendOnlyOnX { .. }
        | CastingRestriction::OnlyFromZones { .. } => None,
    }
}

/// CR 109.5 + CR 400.1: whether `origin` lies in the graveyard pool an
/// `OnlyFromZones` restriction names. "Your graveyard" is the caster's
/// (CR 109.5: the would-be controller's), and each player has their own
/// graveyard (CR 400.1), so an `OwnGraveyard` pool admits a graveyard origin
/// only when the caster owns it. The pool says nothing about other zones.
fn cast_origin_in_pool(
    origin: CastOrigin,
    pool: crate::types::statics::GraveyardPermissionPool,
    caster: PlayerId,
) -> bool {
    use crate::types::statics::GraveyardPermissionPool;
    match (origin.zone, pool) {
        (Zone::Graveyard, GraveyardPermissionPool::OwnGraveyard) => origin.zone_owner == caster,
        (Zone::Graveyard, GraveyardPermissionPool::AnyGraveyard)
        | (
            Zone::Library
            | Zone::Hand
            | Zone::Battlefield
            | Zone::Stack
            | Zone::Exile
            | Zone::Command,
            GraveyardPermissionPool::OwnGraveyard | GraveyardPermissionPool::AnyGraveyard,
        ) => true,
    }
}

/// Evaluate a parsed restriction condition against the current game state.
/// CR 601.3 / CR 602.5: These conditions gate whether a spell can be cast or ability activated.
pub(crate) fn evaluate_condition(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    source_id: ObjectId,
    condition: &ParsedCondition,
) -> bool {
    evaluate_condition_for_granter(state, player, source_id, None, condition)
}

/// CR 201.5a: [`evaluate_condition`] for a definition carrying a granter stamp.
fn evaluate_condition_for_granter(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    source_id: ObjectId,
    granting_object: Option<crate::types::identifiers::ObjectIncarnationRef>,
    condition: &ParsedCondition,
) -> bool {
    match condition {
        ParsedCondition::SourceMatchesFilter { filter } => {
            let context =
                super::filter::FilterContext::from_source_with_controller(source_id, player)
                    .with_granting_object(granting_object);
            state.objects.contains_key(&source_id)
                && super::filter::matches_target_filter(state, source_id, filter, &context)
        }
        ParsedCondition::SourceInZone { zone } => state
            .objects
            .get(&source_id)
            .is_some_and(|obj| obj.zone == *zone),
        ParsedCondition::SourceIsAttacking => is_source_attacking(state, source_id),
        ParsedCondition::SourceIsAttackingOrBlocking => {
            is_source_attacking(state, source_id) || is_source_blocking(state, source_id)
        }
        ParsedCondition::SourceIsBlocked => is_source_blocked(state, source_id),
        ParsedCondition::SourcePowerAtLeast { minimum } => state
            .objects
            .get(&source_id)
            .and_then(|obj| obj.power(Reader::Ability))
            .is_some_and(|power| power >= *minimum),
        ParsedCondition::SourceHasCounterAtLeast {
            counter_type,
            count,
        } => {
            state
                .objects
                .get(&source_id)
                .and_then(|obj| obj.counters(Reader::Ability).get(counter_type))
                .copied()
                .unwrap_or(0)
                >= *count
        }
        ParsedCondition::SourceHasNoCounter { counter_type } => {
            state
                .objects
                .get(&source_id)
                .and_then(|obj| obj.counters(Reader::Ability).get(counter_type))
                .copied()
                .unwrap_or(0)
                == 0
        }
        // CR 302.6: "Summoning sickness" — a creature can't attack or use {T} abilities
        // unless controlled since start of turn. This condition checks ETB timing.
        ParsedCondition::SourceEnteredThisTurn => state
            .objects
            .get(&source_id)
            .and_then(|obj| obj.entered_battlefield_turn)
            .is_some_and(|turn| turn == state.turn_number),
        // CR 702.142a: Boast — "activate only if this creature attacked this turn".
        ParsedCondition::SourceAttackedThisTurn => {
            state.creatures_attacked_this_turn.contains(&source_id)
        }
        ParsedCondition::SourceIsCreature => state
            .objects
            .get(&source_id)
            .is_some_and(|obj| obj.card_types.core_types.contains(&CoreType::Creature)),
        // CR 301.5 + CR 602.5b: Attachment activation gates only apply when
        // the source is attached to an object of the required type. Player
        // hosts have no core types, so `as_object()` correctly rejects them.
        ParsedCondition::SourceAttachedTo { required_type } => state
            .objects
            .get(&source_id)
            .and_then(|obj| obj.attached_to)
            .and_then(|t| t.as_object())
            .and_then(|attached_to| state.objects.get(&attached_to))
            .is_some_and(|obj| obj.card_types.core_types.contains(required_type)),
        // CR 301.5 + CR 303.4: This condition is meaningful only when the host is
        // an object (Equipment/Aura attached to a permanent). A player host
        // (CR 303.4 + CR 702.5d, Curse cycle) has no `tapped` or core_type, so
        // the predicate is false by construction — `as_object()` filters it out.
        ParsedCondition::SourceUntappedAttachedTo { required_type } => state
            .objects
            .get(&source_id)
            .and_then(|obj| obj.attached_to)
            .and_then(|t| t.as_object())
            .and_then(|attached_to| state.objects.get(&attached_to))
            .is_some_and(|obj| !obj.tapped && obj.card_types.core_types.contains(required_type)),
        ParsedCondition::SourceLacksKeyword { keyword } => state
            .objects
            .get(&source_id)
            .is_some_and(|obj| !obj.has_keyword(keyword)),
        ParsedCondition::SourceIsColor { color } => state
            .objects
            .get(&source_id)
            .is_some_and(|obj| obj.color.contains(color)),
        ParsedCondition::FirstSpellThisGame => {
            state
                .spells_cast_this_game
                .get(&player)
                .copied()
                .unwrap_or(0)
                == 0
        }
        ParsedCondition::OpponentSearchedLibraryThisTurn => state
            .players_who_searched_library_this_turn
            .iter()
            .any(|searched| *searched != player),
        ParsedCondition::BeenAttackedThisStep => state.players_attacked_this_step.contains(&player),
        ParsedCondition::ZoneCardCountAtLeast { zone, count } => {
            player_zone_ids(state, player, *zone).count() >= *count
        }
        ParsedCondition::ZoneCardTypeCountAtLeast { zone, count } => {
            distinct_zone_card_type_count(state, player, *zone) >= *count
        }
        ParsedCondition::ZoneCoreTypeCardCountAtLeast {
            zone,
            core_type,
            count,
        } => {
            player_zone_ids(state, player, *zone)
                .filter(|object_id| {
                    state
                        .objects
                        .get(object_id)
                        .is_some_and(|obj| obj.card_types.core_types.contains(core_type))
                })
                .count()
                >= *count
        }
        ParsedCondition::ZoneSubtypeCardCountAtLeast {
            zone,
            subtype,
            count,
        } => {
            player_zone_ids(state, player, *zone)
                .filter(|object_id| {
                    state.objects.get(object_id).is_some_and(|obj| {
                        obj.card_types
                            .subtypes
                            .iter()
                            .any(|item| item.eq_ignore_ascii_case(subtype))
                    })
                })
                .count()
                >= *count
        }
        ParsedCondition::OpponentPoisonAtLeast { count } => state
            .players
            .iter()
            .any(|candidate| candidate.id != player && candidate.poison_counters >= *count),
        ParsedCondition::HandSizeExact { count } => player_hand_size(state, player) == *count,
        ParsedCondition::HandSizeOneOf { counts } => {
            counts.contains(&player_hand_size(state, player))
        }
        ParsedCondition::QuantityVsEachOpponent {
            lhs,
            comparator,
            rhs,
        } => {
            let lhs_expr = QuantityExpr::Ref { qty: lhs.clone() };
            let lhs_val = crate::game::quantity::resolve_quantity_scoped(
                state,
                &lhs_expr,
                source_id,
                player,
                granting_object,
            );
            // CR 102.2 + CR 102.3 + CR 800.4a: each opponent still in the game,
            // not every other seat (a player who left the game or a teammate is
            // not an opponent).
            crate::game::players::opponents(state, player)
                .into_iter()
                .all(|opponent| {
                    let rhs_expr = QuantityExpr::Ref { qty: rhs.clone() };
                    let rhs_val = crate::game::quantity::resolve_quantity_scoped(
                        state,
                        &rhs_expr,
                        source_id,
                        opponent,
                        granting_object,
                    );
                    comparator.evaluate(lhs_val, rhs_val)
                })
        }
        ParsedCondition::QuantityComparison {
            lhs,
            comparator,
            rhs,
        } => {
            let lhs_val = crate::game::quantity::resolve_quantity_scoped(
                state,
                lhs,
                source_id,
                player,
                granting_object,
            );
            let rhs_val = crate::game::quantity::resolve_quantity_scoped(
                state,
                rhs,
                source_id,
                player,
                granting_object,
            );
            comparator.evaluate(lhs_val, rhs_val)
        }
        ParsedCondition::CreaturesYouControlTotalPowerAtLeast { minimum } => {
            total_power_of_controlled_creatures(state, player) >= *minimum
        }
        ParsedCondition::YouControlLandSubtypeAny { subtypes } => {
            you_control_land_with_any_subtype(state, player, subtypes)
        }
        ParsedCondition::YouControlSubtypeCountAtLeast { subtype, count } => {
            you_control_subtype_count(state, player, subtype, *count)
        }
        ParsedCondition::YouControlCoreTypeCountAtLeast { core_type, count } => {
            controlled_objects_matching_count(state, player, |obj| {
                obj.card_types.core_types.contains(core_type)
            }) >= *count
        }
        ParsedCondition::YouControlColorPermanentCountAtLeast { color, count } => {
            controlled_objects_matching_count(state, player, |obj| obj.color.contains(color))
                >= *count
        }
        ParsedCondition::YouControlSubtypeOrGraveyardCardSubtype { subtype } => {
            you_control_subtype_count(state, player, subtype, 1)
                || graveyard_has_subtype_card(state, player, subtype)
        }
        ParsedCondition::YouControlLegendaryCreature => {
            controlled_objects_matching_count(state, player, |obj| {
                obj.card_types.core_types.contains(&CoreType::Creature)
                    && obj.card_types.supertypes.contains(&Supertype::Legendary)
            }) >= 1
        }
        ParsedCondition::YouControlNamedPlaneswalker { name } => {
            controlled_objects_matching_count(state, player, |obj| {
                obj.card_types.core_types.contains(&CoreType::Planeswalker)
                    && obj.name.contains(name.as_str())
            }) >= 1
        }
        // CR 602.5b: honor the parameterized controller scope.
        ParsedCondition::ControlsCreatureWithKeyword {
            controller,
            keyword,
        } => match controller {
            ControllerRef::You => you_control_creature_with_keyword(state, player, keyword),
            _ => opponent_controls_creature_with_keyword(state, player, keyword),
        },
        ParsedCondition::YouControlCreatureWithPowerAtLeast { minimum } => {
            controlled_objects_matching_count(state, player, |obj| {
                obj.card_types.core_types.contains(&CoreType::Creature)
                    && obj
                        .power(Reader::Ability)
                        .is_some_and(|power| power >= *minimum)
            }) >= 1
        }
        ParsedCondition::YouControlCreatureWithPt { power, toughness } => {
            controlled_objects_matching_count(state, player, |obj| {
                obj.card_types.core_types.contains(&CoreType::Creature)
                    && obj.power(Reader::Ability) == Some(*power)
                    && obj.toughness(Reader::Ability) == Some(*toughness)
            }) >= 1
        }
        ParsedCondition::YouControlAnotherColorlessCreature => {
            controlled_objects_matching_count(state, player, |obj| {
                obj.id != source_id
                    && obj.card_types.core_types.contains(&CoreType::Creature)
                    && obj.color.is_empty()
            }) >= 1
        }
        ParsedCondition::YouControlSnowPermanentCountAtLeast { count } => {
            controlled_objects_matching_count(state, player, |obj| {
                obj.card_types.supertypes.contains(&Supertype::Snow)
            }) >= *count
        }
        ParsedCondition::YouControlDifferentPowerCreatureCountAtLeast { count } => {
            controlled_creature_power_count(state, player) >= *count
        }
        ParsedCondition::YouControlLandsWithSameNameAtLeast { count } => {
            controlled_land_same_name_count(state, player) >= *count
        }
        ParsedCondition::YouControlNoCreatures => {
            controlled_objects_matching_count(state, player, |obj| {
                obj.card_types.core_types.contains(&CoreType::Creature)
            }) == 0
        }
        ParsedCondition::YouAttackedThisTurn => state.players_attacked_this_turn.contains(&player),
        // CR 508.6 + CR 508.5 + CR 109.5: "you attacked [the source's controller]
        // or a planeswalker they control this turn". `has_attacked` reads
        // `attacked_defenders_this_turn`, whose entries are the CR-508.5-collapsed
        // defending player (planeswalker/battle → controller), so both disjuncts
        // resolve to one membership check. The defender is the SOURCE controller
        // (CR 109.5 "you" on the static), resolved from `source_id` — never a
        // hardcoded player. Sandswirl Wanderglyph.
        ParsedCondition::YouAttackedSourceControllerThisTurn => state
            .objects
            .get(&source_id)
            .is_some_and(|src| state.has_attacked(player, src.controller)),
        // CR 508.1a: "you attacked with N+ [filter] this turn". Unfiltered uses
        // the fast per-player count; filtered scans declaration-time snapshots so
        // attackers that have left the battlefield still count.
        ParsedCondition::YouAttackedWithAtLeast { count, filter } => match filter {
            None => {
                state
                    .attacking_creatures_this_turn
                    .get(&player)
                    .copied()
                    .unwrap_or(0)
                    >= *count
            }
            Some(filter) => {
                let filter_ctx = crate::game::filter::FilterContext::from_source_with_controller(
                    source_id, player,
                )
                .with_granting_object(granting_object);
                state
                    .attacker_declarations_this_turn
                    .iter()
                    .filter(|record| {
                        record.lki.controller == player
                            && crate::game::filter::matches_target_filter_on_attack_declaration_record(
                                state,
                                record,
                                filter,
                                &filter_ctx,
                            )
                    })
                    .count() as u32
                    >= *count
            }
        },
        ParsedCondition::YouPlayedLandThisTurn => state
            .players
            .get(usize::from(player.0))
            .is_some_and(|player| player.lands_played_this_turn > 0),
        ParsedCondition::YouCastSpellThisTurn { filter } => state
            .spells_cast_this_turn_by_player
            .get(&player)
            .is_some_and(|spells| {
                spells.iter().any(|record| {
                    filter.as_ref().is_none_or(|filter| {
                        crate::game::filter::spell_record_matches_filter(
                            record,
                            filter,
                            player,
                            &state.all_creature_types,
                        )
                    })
                })
            }),
        ParsedCondition::YouCastNoncreatureSpellThisTurn => state
            .spells_cast_this_turn_by_player
            .get(&player)
            .is_some_and(|spells| {
                spells
                    .iter()
                    .any(|record| !record.core_types.contains(&CoreType::Creature))
            }),
        ParsedCondition::YouCastSpellCountAtLeast { count } => {
            state
                .spells_cast_this_turn_by_player
                .get(&player)
                .map_or(0, |spells| spells.len() as u32)
                >= *count
        }
        ParsedCondition::YouGainedLifeThisTurn => state
            .players
            .iter()
            .find(|candidate| candidate.id == player)
            .is_some_and(|candidate| candidate.life_gained_this_turn > 0),
        ParsedCondition::YouCreatedTokenThisTurn => {
            state.players_who_created_token_this_turn.contains(&player)
        }
        ParsedCondition::YouDiscardedCardThisTurn => {
            state.players_who_discarded_card_this_turn.contains(&player)
        }
        ParsedCondition::YouSacrificedArtifactThisTurn => state
            .players_who_sacrificed_artifact_this_turn
            .contains(&player),
        // CR 700.4: "Dies" = creature moved from battlefield to graveyard.
        ParsedCondition::CreatureDiedThisTurn => state.zone_changes_this_turn.iter().any(|r| {
            r.core_types.contains(&CoreType::Creature)
                && r.from_zone == Some(Zone::Battlefield)
                && r.to_zone == Zone::Graveyard
        }),
        ParsedCondition::YouHadCreatureEnterThisTurn => state
            .battlefield_entries_this_turn
            .iter()
            .any(|r| r.core_types.contains(&CoreType::Creature) && r.controller == player),
        ParsedCondition::YouHadAngelOrBerserkerEnterThisTurn => {
            state.battlefield_entries_this_turn.iter().any(|r| {
                r.core_types.contains(&CoreType::Creature)
                    && r.controller == player
                    && r.subtypes.iter().any(|s| {
                        s.eq_ignore_ascii_case("Angel") || s.eq_ignore_ascii_case("Berserker")
                    })
            })
        }
        ParsedCondition::YouHadArtifactEnterThisTurn => state
            .battlefield_entries_this_turn
            .iter()
            .any(|r| r.core_types.contains(&CoreType::Artifact) && r.controller == player),
        ParsedCondition::BattlefieldEntriesThisTurn { filter, count } => {
            state
                .battlefield_entries_this_turn
                .iter()
                .filter(|record| {
                    battlefield_entry_matches_filter(
                        record,
                        filter,
                        player,
                        &state.all_creature_types,
                        Some(source_id),
                    )
                })
                .count() as u32
                >= *count
        }
        ParsedCondition::CardsLeftYourGraveyardThisTurnAtLeast { count } => {
            state
                .zone_changes_this_turn
                .iter()
                .filter(|r| r.from_zone == Some(Zone::Graveyard) && r.owner == player)
                .count() as u32
                >= *count
        }
        // CR 602.5: "Activate only if [player condition]" — count matching non-eliminated
        // players (departed ones too for the life-history filters, CR 800.4i).
        ParsedCondition::PlayerCountAtLeast { filter, minimum } => {
            crate::game::quantity::resolve_player_count(
                state,
                filter,
                player,
                crate::game::quantity::QuantityContext {
                    granting_object,
                    ..crate::game::quantity::QuantityContext::new(source_id)
                },
            ) as usize
                >= *minimum
        }
        // CR 702.131c: The city's blessing is a player designation that effects
        // and restrictions may identify.
        ParsedCondition::HasCityBlessing => state.city_blessing.contains(&player),
        // CR 726.1: "if you're the monarch" reads the monarch designation off
        // the activating player (CR 109.5), not off the source's controller —
        // CR 602.2 can let someone else activate the ability. If no player
        // is the monarch, the leaf is false.
        ParsedCondition::IsMonarch => eval_is_monarch(state, player),
        // CR 702.195b: The enduring story is a player designation effects and
        // restrictions may identify.
        ParsedCondition::HasEnduringStory => state.enduring_story.contains(&player),
        // CR 309.7: "A player completes a dungeon as that dungeon card is removed
        // from the game." CR 602.5b makes the printed "Activate only if you've
        // completed a dungeon" (Sarevok's Tome) a restriction on the ability's use.
        //
        // Activator-relative like its designation siblings above, not
        // source-relative like `HasMaxSpeed`: the clause prints "if YOU'VE
        // completed", addressed to whoever is activating.
        //
        // Delegates to the single `game::dungeon` authority that
        // `AbilityCondition::CompletedDungeon` and
        // `TriggerCondition::CompletedDungeon` also call, so the restriction
        // reading of this clause cannot disagree with the resolution and
        // intervening-if readings about what "completed" means.
        ParsedCondition::CompletedDungeon { specific } => {
            crate::game::dungeon::has_completed_dungeon(state, player, specific)
        }
        // CR 702.178a + the "Max Speed" glossary entry, sense 2: the keyword
        // grants its ability "only if that permanent's controller (or that
        // card's owner, if it isn't on the battlefield) has a speed of 4".
        //
        // SOURCE-relative, not activator-relative — the one place this leaf
        // differs from its designation siblings above. `player` here is whoever
        // is activating, and CR 602.2's "unless the object specifically says
        // otherwise" lets an `activator_filter` of `PlayerFilter::All` ("Any
        // player may activate this ability", 42 cards in the pool) make the
        // activator someone other than the controller.
        // `HasCityBlessing` reading `player` is right because its cards print
        // "only if YOU have the city's blessing", addressed to the activator;
        // CR 702.178a's "your" is addressed to the source instead.
        //
        // CR 702.178b keeps a max speed ability functioning in whatever zone the
        // granted ability names, which is what makes the off-battlefield branch
        // reachable: five Aetherdrift Surveyors activate theirs from a graveyard.
        //
        // Delegates to the single `game::speed` authority — the same helper
        // `layers.rs` uses for `StaticCondition::HasMaxSpeed` — so CR 702.179e
        // ("a player has max speed if their speed is 4") and the CR 101.1
        // card-over-rule override that lets a static raise that cap (Gomif) read
        // identically whether a card gates a static ability or an activation.
        ParsedCondition::HasMaxSpeed => state.objects.get(&source_id).is_some_and(|object| {
            let whose_speed = if object.zone == Zone::Battlefield {
                object.controller
            } else {
                object.owner
            };
            super::speed::has_max_speed(state, whose_speed)
        }),
        // CR 903.3 / CR 903.3d: owner-scoped ("your commander") vs any-owner ("a
        // commander") control. Delegates to the single `game::commander` authority —
        // the same helpers `layers.rs` uses for `StaticCondition::ControlsCommander` —
        // so a live re-evaluation at every activation-legality query correctly
        // distinguishes owning your commander from merely controlling a stolen one.
        ParsedCondition::ControlsCommander { ownership } => match ownership {
            CommanderOwnership::Own => super::commander::controls_own_commander(state, player),
            CommanderOwnership::Any => super::commander::controls_any_commander(state, player),
        },
        // CR 102.1 + CR 805.4a: it is the turn of every member of the active team.
        ParsedCondition::IsYourTurn => super::players::is_turn_player(state, player),
        // CR 102.3 / CR 805.4a: the active player is on a team other than
        // `player`'s. Delegates to the single team-aware authority, so a turn
        // where a TEAMMATE holds `active_player` (CR 805.4 shared team turns —
        // the active team is still `player`'s own team) is NOT reported as an
        // opponent's turn, which `active_player != player` would do.
        ParsedCondition::IsOpponentsTurn => super::players::is_opponents_turn(state, player),
        // CR 500.1 + CR 602.5: the game is in one of the named steps; player
        // scope, if any, is composed by the caller via `And`.
        ParsedCondition::CurrentPhaseIs { phases } => phases.contains(&state.phase),
        // CR 601.3d + CR 608.2c: "if it targets a [filter]" — gates a casting
        // permission on the chosen targets of the in-flight spell. Read from
        // `state.pending_cast.ability.targets` when targets have been committed.
        // Before target selection (announcement-time check by `flash_timing_cost`),
        // `pending_cast` is `None` for the candidate-generation pass and the
        // committed targets are absent during the cast-announcement check —
        // both cases evaluate to `true` so the cast may be announced and proceed
        // to target selection. Final validation runs at
        // `finish_pending_cast_cost_or_pay` against the now-committed targets,
        // where this same evaluator returns the authoritative answer.
        ParsedCondition::SpellTargetsFilter { filter } => {
            spell_targets_filter(state, source_id, filter)
        }
        // CR 601.3 / CR 602.5: Compound restriction — all inner conditions must be true.
        ParsedCondition::And { conditions } => conditions
            .iter()
            .all(|c| evaluate_condition_for_granter(state, player, source_id, granting_object, c)),
        // CR 601.3 / CR 602.5: Disjunctive restriction — any inner condition must be true.
        ParsedCondition::Or { conditions } => conditions
            .iter()
            .any(|c| evaluate_condition_for_granter(state, player, source_id, granting_object, c)),
        // CR 601.3 / CR 602.5: Logical negation — true when the inner condition is false.
        ParsedCondition::Not { condition } => {
            !evaluate_condition_for_granter(state, player, source_id, granting_object, condition)
        }
    }
}

/// CR 601.3d + CR 608.2c: Evaluate `SpellTargetsFilter` against the in-flight
/// spell's chosen targets, if any are committed.
///
/// Returns:
/// - `true` when targets have not yet been chosen (the cast may proceed to
///   target selection; final validation runs at finalize).
/// - `true` when at least one committed object target satisfies `filter`.
/// - `false` only when targets have been chosen AND none of them match.
///
/// Target lookup priority:
/// 1. `state.pending_cast` — set during the mid-cast WaitingFor::TargetSelection
///    and post-target validation gate. Read its `ability.targets`.
/// 2. The top of the stack — once `finalize_cast` has installed the spell with
///    its `ResolvedAbility`, the targets live on the stack entry.
///
/// Final validation in `finish_pending_cast_cost_or_pay` calls
/// `target_dependent_flash_permission_satisfied` directly with the now-committed
/// `ResolvedAbility` so it does not depend on `state.pending_cast` being
/// installed at that exact instant.
fn spell_targets_filter(
    state: &crate::types::game_state::GameState,
    source_id: ObjectId,
    filter: &crate::types::ability::TargetFilter,
) -> bool {
    use crate::types::ability::TargetRef;
    // Prefer the in-flight pending cast when it matches the source, else fall
    // through to the stack: a spell whose ResolvedAbility carries committed
    // targets is the authoritative source post-announcement. An unrelated
    // pending cast (different `object_id`) is not relevant — keep walking.
    let targets: Option<Vec<TargetRef>> = state
        .pending_cast
        .as_ref()
        .filter(|pending| pending.object_id == source_id)
        .map(|pending| super::ability_utils::declared_targets_in_chain(&pending.ability))
        .or_else(|| {
            state
                .stack
                .iter()
                .rev()
                .find(|entry| entry.id == source_id)
                .and_then(|entry| match &entry.kind {
                    crate::types::game_state::StackEntryKind::Spell {
                        ability: Some(resolved),
                        ..
                    } => Some(super::ability_utils::declared_targets_in_chain(resolved)),
                    _ => None,
                })
        });
    let Some(targets) = targets else {
        // Neither a matching pending cast nor a stack entry: the source is
        // pre-announcement (the candidate-generator pass `flash_timing_cost`
        // runs against). Defer the verdict to finalize.
        return true;
    };
    if targets.is_empty() {
        // CR 601.2c: pre-target-selection — defer the verdict to finalize.
        return true;
    }
    let ctx = super::filter::FilterContext::from_source(state, source_id);
    targets.iter().any(|target| match target {
        crate::types::ability::TargetRef::Object(object_id) => {
            super::filter::matches_target_filter(state, *object_id, filter, &ctx)
        }
        crate::types::ability::TargetRef::Player(_) => false,
    })
}

fn target_filter_accepts_player(filter: &crate::types::ability::TargetFilter) -> bool {
    use crate::types::ability::TargetFilter;
    match filter {
        TargetFilter::Player => true,
        TargetFilter::Or { filters } => filters.iter().any(target_filter_accepts_player),
        TargetFilter::And { filters } => filters.iter().all(target_filter_accepts_player),
        TargetFilter::Not { filter } => !target_filter_accepts_player(filter),
        _ => false,
    }
}

/// CR 109.2 + CR 110.1: whether one of a spell's targets fits an "if it targets
/// [filter]" description. "A permanent" or "a creature" is one on the
/// battlefield, not a card in a graveyard or a spell.
pub(crate) fn target_ref_matches_spell_targets_filter(
    state: &crate::types::game_state::GameState,
    target: &crate::types::ability::TargetRef,
    filter: &crate::types::ability::TargetFilter,
    context: &super::filter::FilterContext,
) -> bool {
    use crate::types::ability::TargetRef;
    match target {
        TargetRef::Player(_) => target_filter_accepts_player(filter),
        TargetRef::Object(object_id) => {
            super::filter::matches_stack_entry_object_target(state, *object_id, filter, context)
        }
    }
}

fn spell_cast_targets(
    state: &crate::types::game_state::GameState,
    spell_id: crate::types::identifiers::ObjectId,
) -> Option<Vec<crate::types::ability::TargetRef>> {
    use crate::types::events::GameEvent;
    use crate::types::game_state::StackEntryKind;

    state
        .stack
        .iter()
        .rev()
        .find(|entry| entry.id == spell_id)
        .and_then(|entry| match &entry.kind {
            StackEntryKind::Spell {
                ability: Some(resolved),
                ..
            } => Some(super::ability_utils::declared_targets_in_chain(resolved)),
            _ => None,
        })
        .or_else(|| {
            state
                .current_trigger_event
                .as_ref()
                .and_then(|event| match event {
                    GameEvent::SpellCast { object_id, .. } if *object_id == spell_id => state
                        .stack
                        .iter()
                        .rev()
                        .find(|entry| entry.id == spell_id)
                        .and_then(|entry| match &entry.kind {
                            StackEntryKind::Spell {
                                ability: Some(resolved),
                                ..
                            } => Some(super::ability_utils::declared_targets_in_chain(resolved)),
                            _ => None,
                        }),
                    _ => None,
                })
        })
        .filter(|targets| !targets.is_empty())
}

/// CR 603.2c + CR 608.2c: Committed targets of a spell still on the stack (or
/// re-read from the stack while a `SpellCast` trigger event is in scope).
pub(crate) fn triggering_spell_targets(
    state: &crate::types::game_state::GameState,
    spell_id: crate::types::identifiers::ObjectId,
) -> Option<Vec<crate::types::ability::TargetRef>> {
    spell_cast_targets(state, spell_id)
}

/// CR 608.2c + CR 603.2: Evaluate `TriggeringSpellTargetsFilter` against the
/// triggering spell's committed targets at resolution time.
///
/// `context` scopes filter-relative terms like `FilterProp::Another`: an
/// `AbilityCondition` uses its triggering spell, while a `TriggerCondition`
/// carries the exact trigger source (Orvar — "other permanents you control").
pub(crate) fn triggering_spell_targets_filter(
    state: &crate::types::game_state::GameState,
    spell_id: crate::types::identifiers::ObjectId,
    filter: &crate::types::ability::TargetFilter,
    context: &super::filter::FilterContext,
) -> bool {
    let Some(targets) = spell_cast_targets(state, spell_id) else {
        return false;
    };
    targets
        .iter()
        .any(|target| target_ref_matches_spell_targets_filter(state, target, filter, context))
}

/// CR 601.3d + CR 702.8a: Validate, post-target, that every target-dependent
/// flash permission on the cast object is satisfied by the chosen targets in
/// `ability`. Returns `Ok(())` when each `AsThoughHadFlash` option whose
/// `condition` is a `SpellTargetsFilter` either does not gate this cast or
/// passes against the targets.
///
/// Consulted only when the cast was proposed under the spell's own option
/// (`CastTimingRoute::SpellOption`); an independent flash route recorded at
/// proposal never reaches it (CR 601.6). If no flash option's condition passes
/// against the chosen targets, the cast is illegal under CR 601.3d and must be
/// aborted.
pub(crate) fn target_dependent_flash_permission_satisfied(
    state: &crate::types::game_state::GameState,
    object_id: ObjectId,
    ability: &crate::types::ability::ResolvedAbility,
) -> bool {
    use crate::types::ability::{ParsedCondition, SpellCastingOptionKind, TargetRef};
    let Some(obj) = state.objects.get(&object_id) else {
        return true;
    };
    let targets = super::ability_utils::declared_targets_in_chain(ability);
    let ctx = super::filter::FilterContext::from_source(state, object_id);
    let evaluate_target_filter = |filter: &crate::types::ability::TargetFilter| -> bool {
        targets.iter().any(|t| match t {
            TargetRef::Object(id) => super::filter::matches_target_filter(state, *id, filter, &ctx),
            TargetRef::Player(_) => false,
        })
    };
    // CR 601.3d: For each AsThoughHadFlash option whose condition is
    // target-dependent, re-evaluate now (we couldn't at announcement). For
    // unconditional options or options with a non-target-dependent condition
    // (e.g. "if you control a Faerie"), defer to the announcement-time check
    // performed by `flash_timing_cost`: that check already gated the cast on
    // entry, and re-running it here would over-strictly reject casts where the
    // game state changed mid-cast (an unusual but possible edge case the rules
    // do not require us to police a second time).
    let flash_options: Vec<_> = obj
        .casting_options
        .iter()
        .filter(|o| o.kind == SpellCastingOptionKind::AsThoughHadFlash)
        .collect();
    // CR 118.9 + CR 702.8a: Instant-speed permission from a battlefield
    // `CastWithAlternativeCost` grant (Primal Prayers class) is not encoded as
    // a spell `casting_options` entry — only alternative-cost spell options
    // carry target-dependent flash riders (Timely Ward class).
    if flash_options.is_empty() {
        return true;
    }
    flash_options
        .iter()
        .any(|option| match option.condition.as_ref() {
            None => true,
            Some(ParsedCondition::SpellTargetsFilter { filter }) => evaluate_target_filter(filter),
            Some(_other_non_target_condition) => true,
        })
}

/// CR 601.3d: For a spell whose only instant-speed permission is a
/// target-dependent flash option, a cast can only legally proceed if at
/// least one legal target for the spell ALSO satisfies the flash option's
/// `SpellTargetsFilter`. This is the pre-target (candidate-generation)
/// FEASIBILITY check — distinct from the post-target SATISFACTION gate
/// `target_dependent_flash_permission_satisfied`, which tests the player's
/// already-chosen targets. CR 702.8a: a real Flash keyword bypasses entirely.
/// `fused` projects a pre-payment fused split spell's COMBINED characteristics
/// (CR 702.102b) into the `has_real_flash` short-circuit so a value-keyed
/// `CastWithKeyword{Flash}` grant (CR 702.8a) is seen for the fused spell during
/// candidate generation, before the `fused_split_spell` marker is set. Non-fused /
/// single-face callers pass `false` (byte-identical to the pre-fix behavior).
pub(crate) fn target_dependent_flash_permission_feasible(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    object_id: ObjectId,
    fused: bool,
) -> bool {
    use crate::types::ability::{SpellCastingOptionKind, TargetRef};

    // CR 702.8a / CR 601.3b: an unconditional flash route (keyword or as-though
    // permission) authorizes instant-speed casting independent of any
    // conditional flash option — short-circuit before any feasibility analysis.
    let has_real_flash = super::casting::spell_has_effective_flash(state, player, object_id, fused);
    if has_real_flash {
        return true;
    }

    let Some(obj) = state.objects.get(&object_id) else {
        return true;
    };

    // Collect every target-dependent flash gating filter. With none, there is
    // no target-dependent flash permission to police (unconditional or
    // non-target-dependent flash) — mirror the post-target gate's deferral.
    let gating_filters: Vec<&crate::types::ability::TargetFilter> = obj
        .casting_options
        .iter()
        .filter(|o| o.kind == SpellCastingOptionKind::AsThoughHadFlash)
        .filter_map(|o| match o.condition.as_ref() {
            Some(ParsedCondition::SpellTargetsFilter { filter }) => Some(filter),
            _ => None,
        })
        .collect();
    if gating_filters.is_empty() {
        return true;
    }

    // CR 601.3d: Layers must be evaluated before computing legal targets so
    // granted types/keywords are visible — mirror `spell_has_legal_targets`
    // (casting.rs). `find_legal_targets` does not evaluate layers itself.
    let mut simulated = state.clone();
    super::layers::flush_layers(&mut simulated);
    let Some(obj) = simulated.objects.get(&object_id) else {
        return true;
    };

    // Branch dispatch mirrors `spell_has_legal_targets`: Aura → modal → normal.
    let base_legal_targets: Vec<TargetRef> = if obj.card_types.subtypes.iter().any(|s| s == "Aura")
    {
        // 4a. Aura: targets via the Enchant keyword filter.
        let Some(enchant_filter) = obj.keywords.iter().find_map(|k| match k {
            Keyword::Enchant(filter) => Some(filter.clone()),
            _ => None,
        }) else {
            return false;
        };
        super::targeting::find_legal_targets(&simulated, &enchant_filter, player, obj.id)
    } else if obj.modal.is_some() {
        // 4b. Modal: targets are chosen after mode selection — defer to the
        // finalize-time satisfaction gate.
        return true;
    } else {
        // 4c. Normal: union of every Spell-ability target slot's legal targets.
        let Some(def) = super::casting::combined_spell_ability_def(obj) else {
            // Permanent with no spell ability needs no targets.
            return true;
        };
        let resolved = super::ability_utils::build_resolved_from_def(&def, obj.id, player);
        match super::ability_utils::build_target_slots(&simulated, &resolved) {
            Ok(slots) => {
                if slots.is_empty() {
                    // A SpellTargetsFilter condition requires a target slot to
                    // satisfy — an empty slot set cannot be feasible.
                    return false;
                }
                slots
                    .into_iter()
                    .flat_map(|slot| slot.legal_targets)
                    .collect()
            }
            Err(_) => return false,
        }
    };

    // CR 601.3d: Feasibility = some base legal target ALSO matches a gating
    // flash filter. The flash filter is object-scoped, so a `Player` target can
    // never satisfy it — mirror `target_dependent_flash_permission_satisfied`.
    let ctx = super::filter::FilterContext::from_source(&simulated, object_id);
    gating_filters.iter().any(|flash_filter| {
        base_legal_targets.iter().any(|target| match target {
            TargetRef::Object(id) => {
                super::filter::matches_target_filter(&simulated, *id, flash_filter, &ctx)
            }
            TargetRef::Player(_) => false,
        })
    })
}

/// CR 307.1 + CR 805.5a: Sorcery-speed timing — main phase, stack empty,
/// active player (or, under the shared team turns option, any player on the
/// active team — CR 805.5a: "A player may cast a spell, activate an ability,
/// or take a special action when their team has priority") has priority.
/// CR 805.4a + CR 805.5a: whether `player` may act on the active turn — the
/// active player themselves, or any living teammate when the active player's
/// side takes shared team turns (the turn-structure predicate in
/// `topology::side_takes_shared_turn`, so a future individual-turn team
/// format stays correctly excluded).
/// The single membership authority behind spell timing,
/// `is_sorcery_speed_window`, the teammate-aware special-action gates
/// (foretell, ninjutsu-family offers, room unlocks), and the auto-pass
/// recommendation rungs: one spelling, so offer and enforcement cannot drift.
/// (Phase-stop scope used to consult this too; `GameState::phase_stop_hit`
/// now matches `PhaseStopScope` against `is_turn_player`/`is_opponents_turn`
/// so a turn without an active player quiets both directional scopes per
/// CR 800.4j.)
pub(crate) fn acts_on_active_turn(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
) -> bool {
    state.active_player == player
        || (super::topology::side_takes_shared_turn(state, state.active_player)
            && super::topology::team_members(state, state.active_player).contains(&player))
}

pub(crate) fn is_sorcery_speed_window(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
) -> bool {
    matches!(state.phase, Phase::PreCombatMain | Phase::PostCombatMain)
        && state.stack.is_empty()
        && acts_on_active_turn(state, player)
}

/// CR 506.1: the combat phase a "before <combat step>" window is measured in.
#[derive(Clone, Copy)]
enum CombatWindowAnchor {
    /// Bare "before blockers are declared": a point in the turn, so the turn's first combat phase.
    FirstCombatOfTurn,
    /// "During combat before blockers are declared": each combat phase.
    CombatInProgress,
}

/// CR 500.1 + CR 506.1: whether `step` of the combat phase `anchor` names has not begun yet.
/// A turn property, not priority-gated (CR 508.1 + CR 508.2: attackers are declared before priority).
fn before_combat_step(
    state: &crate::types::game_state::GameState,
    step: Phase,
    anchor: CombatWindowAnchor,
) -> bool {
    use crate::types::phase::{PhaseGroup, TurnSegment};
    // `Phase` orders steps in turn order.
    match anchor {
        // Chosen only alongside `DuringCombat`, which confines the phase to a combat step.
        CombatWindowAnchor::CombatInProgress => state.phase < step,
        CombatWindowAnchor::FirstCombatOfTurn => {
            // CR 500.11 + CR 505.1a: outside combat, open while a combat phase is ahead — the turn's
            // own combat (an added main phase is labelled postcombat) or a queued added one.
            let ahead = if state.phase.is_combat() {
                state.phase < step
            } else {
                state
                    .extra_phase_resume
                    .first()
                    .map_or(state.phase, |unit| unit.anchor)
                    < Phase::BeginCombat
                    || state
                        .extra_phases
                        .iter()
                        .any(|ep| ep.segment == TurnSegment::Phase(PhaseGroup::Combat))
            };
            ahead && !super::turns::first_phase_of_turn_has_ended(state, PhaseGroup::Combat)
        }
    }
}

fn you_control_creature_with_keyword(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    keyword: &Keyword,
) -> bool {
    controlled_objects_matching_count(state, player, |obj| {
        obj.card_types.core_types.contains(&CoreType::Creature) && obj.has_keyword(keyword)
    }) >= 1
}

/// CR 602.5b: True when any opponent of `player` controls a creature with `keyword`.
fn opponent_controls_creature_with_keyword(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    keyword: &Keyword,
) -> bool {
    crate::game::players::opponents(state, player)
        .into_iter()
        .any(|opponent| you_control_creature_with_keyword(state, opponent, keyword))
}

fn you_control_land_with_any_subtype(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    subtypes: &[String],
) -> bool {
    state.battlefield.iter().any(|object_id| {
        state.objects.get(object_id).is_some_and(|obj| {
            // CR 702.26b: a phased-out land "does not exist" for this condition.
            obj.controller == player
                && obj.is_phased_in()
                && obj.card_types.core_types.contains(&CoreType::Land)
                && obj.card_types.subtypes.iter().any(|subtype| {
                    subtypes
                        .iter()
                        .any(|wanted| wanted == &subtype.to_lowercase())
                })
        })
    })
}

fn you_control_subtype_count(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    subtype: &str,
    minimum: usize,
) -> bool {
    state
        .battlefield
        .iter()
        .filter(|object_id| {
            state.objects.get(object_id).is_some_and(|obj| {
                // CR 702.26b: a phased-out permanent does not exist for "you control" counts.
                if obj.controller != player || !obj.is_phased_in() {
                    return false;
                }
                if subtype.eq_ignore_ascii_case("commander") {
                    return obj.is_commander;
                }
                obj.card_types
                    .subtypes
                    .iter()
                    .any(|candidate| candidate.eq_ignore_ascii_case(subtype))
            })
        })
        .count()
        >= minimum
}

fn controlled_objects_matching_count(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    predicate: impl Fn(&GameObject) -> bool,
) -> usize {
    state
        .battlefield
        .iter()
        .filter(|object_id| {
            state
                .objects
                .get(object_id)
                // CR 702.26b: a phased-out permanent "does not exist" — exclude it.
                .is_some_and(|obj| obj.controller == player && obj.is_phased_in() && predicate(obj))
        })
        .count()
}

fn controlled_creature_power_count(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
) -> usize {
    let mut powers = std::collections::HashSet::new();
    for object_id in &state.battlefield {
        let Some(obj) = state.objects.get(object_id) else {
            continue;
        };
        // CR 702.26b: phased-out creatures do not contribute to controlled-creature counts.
        if obj.controller != player
            || !obj.is_phased_in()
            || !obj.card_types.core_types.contains(&CoreType::Creature)
        {
            continue;
        }
        if let Some(power) = obj.power(Reader::Ability) {
            powers.insert(power);
        }
    }
    powers.len()
}

fn controlled_land_same_name_count(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
) -> usize {
    let mut counts = std::collections::HashMap::<String, usize>::new();
    for object_id in &state.battlefield {
        let Some(obj) = state.objects.get(object_id) else {
            continue;
        };
        // CR 702.26b: phased-out lands do not contribute to controlled-land counts.
        if obj.controller == player
            && obj.is_phased_in()
            && obj.card_types.core_types.contains(&CoreType::Land)
        {
            *counts.entry(obj.name.clone()).or_insert(0) += 1;
        }
    }
    crate::game::extremum::greatest(counts.into_values()).unwrap_or(0)
}

fn total_power_of_controlled_creatures(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
) -> i32 {
    crate::game::arithmetic::sum_saturating_i32(
        state
            .battlefield
            .iter()
            .filter_map(|object_id| state.objects.get(object_id))
            .filter(|obj| {
                // CR 702.26b: phased-out creatures do not contribute to the total.
                obj.controller == player
                    && obj.is_phased_in()
                    && obj.card_types.core_types.contains(&CoreType::Creature)
            })
            .map(|obj| obj.power(Reader::Ability).unwrap_or(0)),
    )
}

fn player_hand_size(state: &crate::types::game_state::GameState, player: PlayerId) -> usize {
    state
        .players
        .iter()
        .find(|candidate| candidate.id == player)
        .map(|candidate| candidate.hand.len())
        .unwrap_or(0)
}

fn player_zone_ids<'a>(
    state: &'a crate::types::game_state::GameState,
    player: PlayerId,
    zone: crate::types::zones::Zone,
) -> Box<dyn Iterator<Item = &'a ObjectId> + 'a> {
    let Some(p) = state
        .players
        .iter()
        .find(|candidate| candidate.id == player)
    else {
        return Box::new(std::iter::empty());
    };
    match zone {
        crate::types::zones::Zone::Graveyard => Box::new(state.graveyard_of(p.id).iter()),
        crate::types::zones::Zone::Hand => Box::new(p.hand.iter()),
        crate::types::zones::Zone::Library => Box::new(state.library_of(p.id).iter()),
        _ => Box::new(std::iter::empty()),
    }
}

fn distinct_zone_card_type_count(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    zone: crate::types::zones::Zone,
) -> usize {
    let mut card_types = std::collections::HashSet::new();
    for object_id in player_zone_ids(state, player, zone) {
        let Some(obj) = state.objects.get(object_id) else {
            continue;
        };
        for core_type in &obj.card_types.core_types {
            card_types.insert(*core_type);
        }
    }
    card_types.len()
}

fn graveyard_has_subtype_card(
    state: &crate::types::game_state::GameState,
    player: PlayerId,
    subtype: &str,
) -> bool {
    player_zone_ids(state, player, crate::types::zones::Zone::Graveyard).any(|object_id| {
        state.objects.get(object_id).is_some_and(|obj| {
            obj.card_types
                .subtypes
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(subtype))
        })
    })
}

/// CR 508.1k: A chosen creature becomes an attacking creature until removed from combat.
pub(crate) fn is_source_attacking(
    state: &crate::types::game_state::GameState,
    source_id: ObjectId,
) -> bool {
    state.combat.as_ref().is_some_and(|combat| {
        combat
            .attackers
            .iter()
            .any(|attacker| attacker.object_id == source_id)
    })
}

/// CR 509.1g: A chosen creature becomes a blocking creature until removed from combat.
pub(crate) fn is_source_blocking(
    state: &crate::types::game_state::GameState,
    source_id: ObjectId,
) -> bool {
    state
        .combat
        .as_ref()
        .is_some_and(|combat| combat.blocker_to_attacker.contains_key(&source_id))
}

/// CR 509.1h: An attacking creature with blockers declared for it becomes a blocked creature.
pub(crate) fn is_source_blocked(
    state: &crate::types::game_state::GameState,
    source_id: ObjectId,
) -> bool {
    // CR 509.1h: "blocked" is the attacker's `blocked` flag, not the presence of
    // blocker assignments — a creature made blocked by an effect (no blockers) is
    // still blocked, and a creature stays blocked even if all its blockers are
    // removed. Mirrors `combat::attacker_block_status` / `FilterProp::BlockStatus`, which read
    // the same flag.
    state.combat.as_ref().is_some_and(|combat| {
        combat
            .attackers
            .iter()
            .any(|a| a.object_id == source_id && a.blocked)
    })
}

/// CR 109.5 + CR 508.1c: Whether a declared `AttackTarget` falls within a
/// combat restriction's defended scope. `source_controller` is the
/// authoritative controller-relative anchor (the carrier's controller or a
/// snapshotted installing player), while `source_owner` anchors owner-relative
/// scopes.
pub(crate) fn attack_target_matches_defended_scope(
    state: &crate::types::game_state::GameState,
    // CR 508.6: the object carrying the restriction — required by the
    // source-object-relative scopes ("a player it has already attacked this
    // turn"), which read that object's own attack history.
    source_id: ObjectId,
    attack_target: Option<&crate::game::combat::AttackTarget>,
    filter: &crate::types::triggers::AttackTargetFilter,
    source_controller: PlayerId,
    source_owner: PlayerId,
) -> bool {
    use crate::game::combat::AttackTarget;
    use crate::types::triggers::AttackTargetFilter;
    let Some(target) = attack_target else {
        return false;
    };
    let permanent_controller =
        |id: ObjectId| -> Option<PlayerId> { state.objects.get(&id).map(|obj| obj.controller) };
    match (filter, target) {
        (AttackTargetFilter::Player, AttackTarget::Player(p)) => *p == source_controller,
        // CR 205.3j + CR 508.1c: `subtype: None` defends every planeswalker
        // the protected player controls; `Some(_)` ("can't attack
        // [Subtype]s you control") additionally requires the named subtype.
        // Live controller comparison (not the `Owner*` exception): only a
        // planeswalker the protected player currently controls is defended.
        // Every other pairing (players, battles) is false.
        (AttackTargetFilter::Planeswalker { subtype }, AttackTarget::Planeswalker(pw_id)) => {
            permanent_controller(*pw_id) == Some(source_controller)
                && subtype.as_ref().is_none_or(|s| {
                    state
                        .objects
                        .get(pw_id)
                        .is_some_and(|obj| obj.card_types.subtypes.iter().any(|sub| sub == s))
                })
        }
        (AttackTargetFilter::PlayerOrPlaneswalker, AttackTarget::Player(p)) => {
            *p == source_controller
        }
        (AttackTargetFilter::PlayerOrPlaneswalker, AttackTarget::Planeswalker(pw_id)) => {
            permanent_controller(*pw_id) == Some(source_controller)
        }
        (AttackTargetFilter::Battle, AttackTarget::Battle(b_id)) => {
            permanent_controller(*b_id) == Some(source_controller)
        }
        // CR 506.2 + CR 508.1c: "can't attack its owner" — compare against the
        // permanent's owner, distinct from its controller.
        (AttackTargetFilter::Owner, AttackTarget::Player(p)) => *p == source_owner,
        // CR 506.2 + CR 508.1c: "can't attack its owner or planeswalkers its
        // owner controls" also restricts attacks against the owning player's
        // planeswalkers.
        (AttackTargetFilter::OwnerOrPlaneswalker, AttackTarget::Player(p)) => *p == source_owner,
        (AttackTargetFilter::OwnerOrPlaneswalker, AttackTarget::Planeswalker(pw_id)) => {
            permanent_controller(*pw_id) == Some(source_owner)
        }
        // CR 508.1c + CR 109.5: "can't attack you or permanents you control" — the
        // "you" being defended is the static's/restriction's controller.
        (AttackTargetFilter::PlayerOrPermanents, AttackTarget::Player(p)) => {
            *p == source_controller
        }
        // CR 109.4 + CR 508.5: a defended planeswalker compares its controller
        // against the protected player.
        (AttackTargetFilter::PlayerOrPermanents, AttackTarget::Planeswalker(pw_id)) => {
            permanent_controller(*pw_id) == Some(source_controller)
        }
        // CR 109.4 + CR 508.5 + CR 310.5: battles are attackable permanents, so
        // "permanents you control" also defends a battle the protected player
        // controls (the distinctive arm vs `PlayerOrPlaneswalker`, which has none).
        (AttackTargetFilter::PlayerOrPermanents, AttackTarget::Battle(b_id)) => {
            permanent_controller(*b_id) == Some(source_controller)
        }
        // CR 508.1c + CR 508.6: "a player it has already attacked this turn" —
        // match only a PLAYER the source has already attacked this turn, read from
        // `creature_attacked_defenders_this_turn` (the single per-creature attack
        // ledger, written at declaration and cleared at cleanup). Kind-gated: a
        // planeswalker or battle attack is not an attack on a player (CR 506.3),
        // so those pairings never match and the restriction leaves them legal
        // (Port Razer ruling 2024-04-12).
        (AttackTargetFilter::PlayerAttackedBySourceThisTurn, AttackTarget::Player(p)) => state
            .creature_attacked_defenders_this_turn
            .get(&source_id)
            .is_some_and(|defenders| defenders.contains(p)),
        (AttackTargetFilter::PlayerAttackedBySourceThisTurn, _) => false,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::game_object::{PhaseOutCause, PhaseStatus};
    use crate::game::zones::create_object;
    use crate::parser::oracle_condition::parse_restriction_condition;
    use crate::types::ability::{
        ledger_filter_is_evaluable, AbilityKind, Effect, ParsedCondition, QuantityExpr,
    };
    use crate::types::card_type::CoreType;
    use crate::types::counter::CounterType;
    use crate::types::game_state::{ArrivalIdentity, WaitingFor, ZoneChangeRecord};
    use crate::types::identifiers::CardId;
    use crate::types::zones::Zone;

    #[test]
    fn suspended_source_restriction_reads_the_grant_on_the_exiled_card() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::ability::ActivationRestriction;
        use crate::types::counter::CounterType;
        use crate::types::keywords::KeywordKind;
        use crate::types::mana::{ManaColor, ManaCost, ManaCostShard};
        use crate::types::phase::Phase;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_basic_land(P0, ManaColor::Blue);
        let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let spell = scenario.add_spell_to_hand_from_oracle(P0, "Suspend", true,
            "Exile target creature and put two time counters on it. If it doesn't have suspend, it gains suspend. (At the beginning of its owner's upkeep, they remove a time counter. When the last is removed, they may play it without paying its mana cost. If it's a creature, it has haste.)")
            .with_mana_cost(ManaCost::Cost { generic: 0, shards: vec![ManaCostShard::Blue] }).id();
        let mut runner = scenario.build();
        runner.cast(spell).target_object(bear).resolve();
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Suspend 10—{R}\nSacrifice an artifact, creature, or land: Remove a time counter from this card. Activate only if this card is suspended.",
            "Greater Gargadon", &["Suspend".into()], &["Creature".into()], &[]);
        let condition = parsed
            .abilities
            .iter()
            .flat_map(|a| &a.activation_restrictions)
            .find_map(|r| match r {
                ActivationRestriction::RequiresCondition {
                    condition: Some(condition),
                } => Some(condition),
                _ => None,
            })
            .unwrap();
        assert_eq!(runner.state().objects[&bear].zone, Zone::Exile);
        assert_eq!(
            runner.state().objects[&bear].counters(Reader::Outside)[&CounterType::Time],
            2
        );
        assert!(crate::game::keywords::object_has_effective_keyword_kind(
            runner.state(),
            bear,
            KeywordKind::Suspend
        ));
        assert!(evaluate_condition(runner.state(), P0, bear, condition));
        // A second exile incarnation with time counters does not inherit that grant.
        for zone in [Zone::Graveyard, Zone::Exile] {
            crate::game::zones::move_to_zone(runner.state_mut(), bear, zone, &mut vec![]);
        }
        runner
            .state_mut()
            .objects
            .get_mut(&bear)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Time, 2);
        assert!(!crate::game::keywords::object_has_effective_keyword_kind(
            runner.state(),
            bear,
            KeywordKind::Suspend
        ));
        assert!(!evaluate_condition(runner.state(), P0, bear, condition));
    }

    /// CR 109.5 + CR 400.1: the shared cast-origin predicate's whole matrix —
    /// caster vs the origin zone's owner, each pool, a graveyard vs a shared
    /// zone, a zone outside the list, and an unknown origin. Every caller (the
    /// announcement check and both CR 707.12 copy routes) reaches the
    /// ownership question only through this predicate.
    #[test]
    fn only_from_zones_origin_matrix() {
        use crate::types::statics::GraveyardPermissionPool::{AnyGraveyard, OwnGraveyard};
        let only = |zones: Vec<Zone>, pool| vec![CastingRestriction::OnlyFromZones { zones, pool }];
        let at = |zone, owner| {
            Some(CastOrigin {
                zone,
                zone_owner: PlayerId(owner),
            })
        };
        let me = PlayerId(0);
        let graveyard = only(vec![Zone::Graveyard], OwnGraveyard);
        assert!(restrictions_permit_cast_origin(
            &graveyard,
            me,
            at(Zone::Graveyard, 0)
        ));
        assert!(
            !restrictions_permit_cast_origin(&graveyard, me, at(Zone::Graveyard, 1)),
            "another player's graveyard is not \"your graveyard\""
        );
        assert!(!restrictions_permit_cast_origin(
            &graveyard,
            me,
            at(Zone::Hand, 0)
        ));
        assert!(!restrictions_permit_cast_origin(
            &graveyard,
            me,
            at(Zone::Exile, 0)
        ));
        assert!(
            !restrictions_permit_cast_origin(&graveyard, me, None),
            "an unknown origin fails closed"
        );
        let any = only(vec![Zone::Graveyard], AnyGraveyard);
        assert!(restrictions_permit_cast_origin(
            &any,
            me,
            at(Zone::Graveyard, 1)
        ));
        let with_exile = only(vec![Zone::Graveyard, Zone::Exile], OwnGraveyard);
        assert!(
            restrictions_permit_cast_origin(&with_exile, me, at(Zone::Exile, 1)),
            "exile is shared, so the graveyard pool doesn't scope it"
        );
        assert!(!restrictions_permit_cast_origin(
            &with_exile,
            me,
            at(Zone::Graveyard, 1)
        ));
        assert!(
            restrictions_permit_cast_origin(&[CastingRestriction::AsSorcery], me, None),
            "an origin-independent restriction permits any origin"
        );
    }

    /// CR 601.2b + CR 107.3a: "X can't be 0" bounds the announced X only. It
    /// never gates when the spell may be cast (CR 601.3) nor where from.
    #[test]
    fn minimum_x_never_gates_timing_or_origin() {
        let floor = [CastingRestriction::MinimumX { value: 1 }];
        let me = PlayerId(0);
        assert!(
            restrictions_permit_cast_origin(&floor, me, None),
            "an announcement floor permits any origin, even an unknown one"
        );

        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let src = ObjectId(10);
        state.active_player = me;
        state.priority_player = me;
        state.waiting_for = WaitingFor::Priority { player: me };
        state.phase = Phase::DeclareBlockers;
        // Reach guard: outside a main phase a timing restriction is refused here.
        assert!(
            check_casting_restrictions(&state, me, src, &[CastingRestriction::AsSorcery]).is_err(),
            "AsSorcery must be refused in combat, or this state proves nothing"
        );
        assert!(
            check_casting_restrictions(&state, me, src, &floor).is_ok(),
            "an announcement floor is not a timing restriction"
        );
    }

    #[test]
    fn cards_left_your_graveyard_counts_the_departure_owner() {
        let mut state = crate::types::game_state::GameState::new(
            crate::types::format::FormatConfig::dandan(),
            2,
            42,
        );
        let mut record =
            ZoneChangeRecord::test_minimal(ObjectId(1), Some(Zone::Graveyard), Zone::Battlefield);
        record.owner = PlayerId(0);
        record.controller = PlayerId(0);
        record.arrival = ArrivalIdentity {
            owner: PlayerId(1),
            controller: PlayerId(1),
        };
        state.zone_changes_this_turn.push_back(record);
        let condition = ParsedCondition::CardsLeftYourGraveyardThisTurnAtLeast { count: 1 };
        assert!(
            evaluate_condition(&state, PlayerId(0), ObjectId(9), &condition),
            "the card left the departure owner's graveyard"
        );
        assert!(
            !evaluate_condition(&state, PlayerId(1), ObjectId(9), &condition),
            "the installed owner's graveyard lost nothing"
        );
    }

    /// Two-step pattern: parse condition text, then evaluate.
    /// Returns `true` for unrecognized conditions (matching prior permissive behavior).
    fn parse_and_evaluate_condition(
        state: &crate::types::game_state::GameState,
        player: PlayerId,
        source_id: ObjectId,
        text: &str,
    ) -> bool {
        match parse_restriction_condition(text) {
            Some(cond) => evaluate_condition(state, player, source_id, &cond),
            None => true,
        }
    }

    #[test]
    fn activation_once_each_turn_uses_shared_counter() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        // CR 602.5c: the counter is keyed by the resolved acquisition, so the
        // fixture installs a real printed ability — a bare id records nothing.
        let source = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Counter Source".to_string(),
            Zone::Battlefield,
        );
        std::sync::Arc::make_mut(
            &mut state
                .objects
                .get_mut(&source)
                .expect("just created")
                .abilities,
        )
        .push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            )
            .activation_restrictions(vec![ActivationRestriction::OnlyOnceEachTurn]),
        );
        let announced = ability_usage_key(&state, source, 0).expect("fixture slot resolves");
        record_ability_activation(&mut state, announced, None);

        let result = check_activation_restrictions(
            &state,
            PlayerId(0),
            source,
            0,
            &[ActivationRestriction::OnlyOnceEachTurn],
        );

        assert!(result.is_err());
    }

    #[test]
    fn city_blessing_restriction_checks_player_designation() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let player = PlayerId(0);
        let source_id = ObjectId(10);
        let condition = ParsedCondition::HasCityBlessing;

        assert!(!evaluate_condition(&state, player, source_id, &condition));
        state.city_blessing.insert(player);
        assert!(evaluate_condition(&state, player, source_id, &condition));
    }

    /// CR 309.7 + CR 602.5b: Sarevok's Tome's "Activate only if you've completed
    /// a dungeon". Peer of the two designation tests around it, and the
    /// restriction-layer half of the gate: parsing the clause is only half the
    /// fix — before this variant existed the phrase failed to convert and the
    /// ability was activatable with no dungeon requirement at all.
    ///
    /// Also pins the per-player scoping: an opponent's completion must not
    /// satisfy your gate, since `dungeon_progress` is keyed by player.
    #[test]
    fn completed_dungeon_restriction_checks_player_progress() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let player = PlayerId(0);
        let opponent = PlayerId(1);
        let source_id = ObjectId(10);
        let condition = ParsedCondition::CompletedDungeon { specific: None };

        assert!(!evaluate_condition(&state, player, source_id, &condition));

        // An opponent's completed dungeon must not satisfy your gate.
        state
            .dungeon_progress
            .entry(opponent)
            .or_default()
            .completed
            .insert(crate::game::dungeon::DungeonId::TombOfAnnihilation);
        assert!(!evaluate_condition(&state, player, source_id, &condition));

        state
            .dungeon_progress
            .entry(player)
            .or_default()
            .completed
            .insert(crate::game::dungeon::DungeonId::TombOfAnnihilation);
        assert!(evaluate_condition(&state, player, source_id, &condition));
    }

    /// CR 309.7: the `specific` axis must discriminate — completing one dungeon
    /// does not satisfy a gate naming a different one. Guards the field against
    /// collapsing into the unqualified reading.
    #[test]
    fn completed_dungeon_restriction_honors_specific_dungeon() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let player = PlayerId(0);
        let source_id = ObjectId(10);
        state
            .dungeon_progress
            .entry(player)
            .or_default()
            .completed
            .insert(crate::game::dungeon::DungeonId::TombOfAnnihilation);

        assert!(evaluate_condition(
            &state,
            player,
            source_id,
            &ParsedCondition::CompletedDungeon {
                specific: Some(crate::game::dungeon::DungeonId::TombOfAnnihilation),
            }
        ));
        assert!(!evaluate_condition(
            &state,
            player,
            source_id,
            &ParsedCondition::CompletedDungeon {
                specific: Some(crate::game::dungeon::DungeonId::Undercity),
            }
        ));
    }

    #[test]
    fn enduring_story_restriction_checks_player_designation() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let player = PlayerId(0);
        let source_id = ObjectId(10);
        let condition = ParsedCondition::HasEnduringStory;

        assert!(!evaluate_condition(&state, player, source_id, &condition));
        state.enduring_story.insert(player);
        assert!(evaluate_condition(&state, player, source_id, &condition));
    }

    #[test]
    fn land_played_restriction_checks_player_land_count() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let player = PlayerId(0);
        let source_id = ObjectId(10);
        let condition = ParsedCondition::YouPlayedLandThisTurn;

        assert!(!evaluate_condition(&state, player, source_id, &condition));
        state.players[usize::from(player.0)].lands_played_this_turn = 1;
        assert!(evaluate_condition(&state, player, source_id, &condition));
    }

    #[test]
    fn zone_core_type_card_count_condition_checks_hand_card_types() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let player = PlayerId(0);
        let source_id = ObjectId(10);
        let no_land_cards_in_hand = ParsedCondition::Not {
            condition: Box::new(ParsedCondition::ZoneCoreTypeCardCountAtLeast {
                zone: Zone::Hand,
                core_type: CoreType::Land,
                count: 1,
            }),
        };

        assert!(evaluate_condition(
            &state,
            player,
            source_id,
            &no_land_cards_in_hand
        ));

        let forest = create_object(
            &mut state,
            CardId(2),
            player,
            "Forest".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&forest)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);

        assert!(!evaluate_condition(
            &state,
            player,
            source_id,
            &no_land_cards_in_hand
        ));
    }

    /// MSH Wave 2 (Flying Drone): `BattlefieldEntriesThisTurn` with a filter
    /// carrying `FilterProp::Another` + `FilterProp::WithKeyword { Flying }` must
    /// evaluate against the entry-time keyword snapshot, excluding the source.
    /// Drives the production `evaluate_condition` → `battlefield_entry_matches_filter`
    /// seam used by `apply_cost_reduction`.
    #[test]
    fn another_flyer_entered_condition_uses_keyword_snapshot_and_excludes_source() {
        use crate::types::ability::TypedFilter;

        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let player = PlayerId(0);
        let opponent = PlayerId(1);
        let source_id = create_object(
            &mut state,
            CardId(1),
            player,
            "Flying Drone".to_string(),
            Zone::Battlefield,
        );

        let filter = TargetFilter::Typed(
            TypedFilter::default()
                .with_type(TypeFilter::Creature)
                .controller(ControllerRef::You)
                .properties(vec![
                    FilterProp::Another,
                    FilterProp::WithKeyword {
                        value: Keyword::Flying,
                    },
                ]),
        );
        let condition = ParsedCondition::BattlefieldEntriesThisTurn { filter, count: 1 };

        // Helper: create a creature, give it the listed keywords, and record its entry.
        let enter_creature = |state: &mut crate::types::game_state::GameState,
                              card: u64,
                              controller: PlayerId,
                              keywords: &[Keyword]| {
            let id = create_object(
                state,
                CardId(card),
                controller,
                "Helper".to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.keywords = keywords.to_vec();
            record_battlefield_entry(state, id);
            id
        };

        // No entries yet ⇒ condition false.
        assert!(!evaluate_condition(&state, player, source_id, &condition));

        // Another creature with flying enters under your control ⇒ true.
        enter_creature(&mut state, 2, player, &[Keyword::Flying]);
        assert!(evaluate_condition(&state, player, source_id, &condition));

        // Negative: only the source itself "enters" (Another excludes it).
        state.battlefield_entries_this_turn.clear();
        state.objects.get_mut(&source_id).unwrap().keywords = vec![Keyword::Flying];
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        record_battlefield_entry(&mut state, source_id);
        assert!(!evaluate_condition(&state, player, source_id, &condition));

        // Negative: another creature WITHOUT flying ⇒ WithKeyword fails.
        state.battlefield_entries_this_turn.clear();
        enter_creature(&mut state, 3, player, &[]);
        assert!(!evaluate_condition(&state, player, source_id, &condition));

        // Negative: another flyer controlled by an opponent ⇒ controller fails.
        state.battlefield_entries_this_turn.clear();
        enter_creature(&mut state, 4, opponent, &[Keyword::Flying]);
        assert!(!evaluate_condition(&state, player, source_id, &condition));
    }

    /// T24 (Step 8). CR 702.73a: a Changeling entrant is every creature type, so an
    /// entry-ledger `TypeFilter::Subtype` read must route through the single authority
    /// `subtype_matches_with_changeling` (`game/filter.rs:2719`) rather than a bare
    /// `eq_ignore_ascii_case` over the pre-layer snapshot. Mirrors the sibling
    /// `zone_change_record_matches_type_filter` (`game/filter.rs:2871-2878`). Drives the
    /// production `evaluate_condition` → `battlefield_entry_matches_filter` seam.
    ///
    /// REVERT-PROBE: restoring the bare `eq_ignore_ascii_case` Subtype arm flips (a)
    /// `true→false`. Cases (b)/(c)/(d)/(g) pass in BOTH builds and are the vacuity
    /// controls — (a) and (b) differ ONLY in the subtype string, so the type/controller/
    /// prop conjuncts are held constant and no discriminator is dominated by an upstream
    /// conjunct. (e) flips if the host disjunct is dropped; (f) flips if `Another` is
    /// bypassed, and its paired reach-guard proves the Changeling leg really matched.
    #[test]
    fn changeling_entry_ledger_matches_expanded_subtype() {
        use crate::types::ability::TypedFilter;
        use crate::types::card_type::Supertype;

        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let player = PlayerId(0);
        let opponent = PlayerId(1);
        // CR 205.3m: the runtime creature-type namespace Changeling expands into.
        // "Equipment" is an artifact type and is deliberately absent.
        state.all_creature_types = vec![
            "Goblin".to_string(),
            "Human".to_string(),
            "Shapeshifter".to_string(),
        ];
        let source_id = create_object(
            &mut state,
            CardId(1),
            player,
            "Bbfu10 Ledger Reader".to_string(),
            Zone::Battlefield,
        );

        let enter_creature = |state: &mut crate::types::game_state::GameState,
                              card: u64,
                              controller: PlayerId,
                              subtypes: &[&str],
                              supertypes: &[Supertype],
                              keywords: &[Keyword]| {
            let id = create_object(
                state,
                CardId(card),
                controller,
                "Bbfu10 Entrant".to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.card_types.subtypes = subtypes.iter().map(|s| (*s).to_string()).collect();
            obj.card_types.supertypes = supertypes.to_vec();
            obj.keywords = keywords.to_vec();
            record_battlefield_entry(state, id);
            id
        };

        let condition = |subtype: &str, ctrl: ControllerRef, properties: Vec<FilterProp>| {
            ParsedCondition::BattlefieldEntriesThisTurn {
                filter: TargetFilter::Typed(
                    TypedFilter::creature()
                        .subtype(subtype.to_string())
                        .controller(ctrl)
                        .properties(properties),
                ),
                count: 1,
            }
        };

        // Changeling entrant, printed subtype Shapeshifter only.
        enter_creature(
            &mut state,
            2,
            player,
            &["Shapeshifter"],
            &[],
            &[Keyword::Changeling],
        );

        // (a) THE CLAIM — CR 702.73a expands the entry snapshot to every creature type.
        assert!(
            evaluate_condition(
                &state,
                player,
                source_id,
                &condition("Goblin", ControllerRef::You, vec![])
            ),
            "(a) a Changeling entrant is a Goblin for the entry ledger (CR 702.73a)"
        );
        // (b) VACUITY CONTROL — differs from (a) only in the subtype string.
        assert!(
            evaluate_condition(
                &state,
                player,
                source_id,
                &condition("Shapeshifter", ControllerRef::You, vec![])
            ),
            "(b) the printed subtype must still match in both builds"
        );
        // (c) CR 205.3m gate — Changeling confers creature types only.
        assert!(
            !evaluate_condition(
                &state,
                player,
                source_id,
                &condition("Equipment", ControllerRef::You, vec![])
            ),
            "(c) Equipment is not in the creature-type catalog (CR 205.3m)"
        );

        // (d) negative sibling — no Changeling keyword, no expansion.
        state.battlefield_entries_this_turn.clear();
        enter_creature(&mut state, 3, player, &["Human"], &[], &[]);
        assert!(
            !evaluate_condition(
                &state,
                player,
                source_id,
                &condition("Goblin", ControllerRef::You, vec![])
            ),
            "(d) a non-Changeling Human entrant is not a Goblin"
        );

        // (e) pins the `subtype_matches_host_supertype` disjunct: "Host" is a supertype,
        // absent from both the record subtypes and the creature-type catalog.
        state.battlefield_entries_this_turn.clear();
        enter_creature(&mut state, 4, player, &[], &[Supertype::Host], &[]);
        assert!(
            evaluate_condition(
                &state,
                player,
                source_id,
                &condition("Host", ControllerRef::You, vec![])
            ),
            "(e) Supertype::Host answers the `Host` subtype filter"
        );

        // (f) multi-authority: the new Subtype arm must compose with `FilterProp::Another`
        // (CR 109.1), not short-circuit it. The Changeling entrant IS the source.
        state.battlefield_entries_this_turn.clear();
        {
            let obj = state.objects.get_mut(&source_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.card_types.subtypes = vec!["Shapeshifter".to_string()];
            obj.keywords = vec![Keyword::Changeling];
        }
        record_battlefield_entry(&mut state, source_id);
        enter_creature(&mut state, 5, player, &["Human"], &[], &[]);
        // Reach-guard: without `Another`, the Changeling source DOES satisfy the Goblin leg,
        // so the negative below is the `Another` exclusion firing, not a dead fixture.
        assert!(
            evaluate_condition(
                &state,
                player,
                source_id,
                &condition("Goblin", ControllerRef::You, vec![])
            ),
            "(f-guard) the Changeling source itself matches Goblin when `Another` is absent"
        );
        assert!(
            !evaluate_condition(
                &state,
                player,
                source_id,
                &condition("Goblin", ControllerRef::You, vec![FilterProp::Another])
            ),
            "(f) `Another` excludes the source, and the Human entrant is not a Goblin"
        );

        // (g) multi-authority: the controller gate (CR 109.5) still applies.
        state.battlefield_entries_this_turn.clear();
        enter_creature(
            &mut state,
            6,
            opponent,
            &["Shapeshifter"],
            &[],
            &[Keyword::Changeling],
        );
        // Reach-guard: the same record DOES match under `Opponent`.
        assert!(
            evaluate_condition(
                &state,
                player,
                source_id,
                &condition("Goblin", ControllerRef::Opponent, vec![])
            ),
            "(g-guard) the opponent's Changeling entrant matches under ControllerRef::Opponent"
        );
        assert!(
            !evaluate_condition(
                &state,
                player,
                source_id,
                &condition("Goblin", ControllerRef::You, vec![])
            ),
            "(g) `ControllerRef::You` rejects an opponent-controlled entrant"
        );
    }

    /// T25 (Step 8c). CR 403.3: permanents exist only on the battlefield, so a
    /// battlefield-entry record is never an instant or a sorcery — `false` is the
    /// CORRECT verdict there, not a fail-closed one, and `Non(Instant)` correctly
    /// inverts to `true`. `entry_type_filter_matches` is now exhaustive, so the
    /// compiler is the drift gate; this pins the semantics that justify the arm and
    /// the doc claim at `ledger_filter_is_evaluable`.
    ///
    /// REVERT-PROBE: changing the arm to `true` flips both assertions.
    #[test]
    fn entry_type_filter_answers_instant_false_per_cr_403_3() {
        let record = BattlefieldEntryRecord {
            token_status: Some(EntryTokenStatus::Nontoken),
            object_id: ObjectId(10),
            name: "Bbfu10 Permanent".to_string(),
            core_types: vec![CoreType::Creature],
            subtypes: vec![],
            supertypes: vec![],
            colors: vec![],
            keywords: vec![],
            controller: PlayerId(0),
            face_state: crate::types::game_state::FaceState::FaceUp,
        };

        assert!(
            !entry_type_filter_matches(&record, &TypeFilter::Instant, &[]),
            "CR 403.3: a battlefield-entry record is never an instant"
        );
        assert!(
            entry_type_filter_matches(
                &record,
                &TypeFilter::Non(Box::new(TypeFilter::Instant)),
                &[]
            ),
            "CR 403.3: `Non(Instant)` is correctly true for every permanent"
        );
    }

    /// MSH Wave 2 (Fixer, Techno Terror): the elided "[type] entered under your
    /// control this turn" templating (no "the battlefield") must parse and gate
    /// the activation restriction. Drives the production
    /// `parse_restriction_condition` → `evaluate_condition` path. Reverting the
    /// `opt(" the battlefield")` leaves the condition unparsed (None), which
    /// `parse_and_evaluate_condition` treats as permissive `true` — so the no-entry
    /// assertion below flips and fails.
    #[test]
    fn fixer_artifact_entered_elided_battlefield_parses_and_gates() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let player = PlayerId(0);
        let source_id = ObjectId(10);
        let text = "an artifact entered under your control this turn";

        // No artifact has entered ⇒ restriction must NOT hold (requires the
        // elided form to parse; otherwise the helper returns permissive `true`).
        assert!(!parse_and_evaluate_condition(
            &state, player, source_id, text
        ));

        // An artifact enters under your control ⇒ restriction holds.
        let artifact = create_object(
            &mut state,
            CardId(2),
            player,
            "Treasure".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&artifact)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);
        record_battlefield_entry(&mut state, artifact);
        assert!(parse_and_evaluate_condition(
            &state, player, source_id, text
        ));

        // The full "the battlefield" form still parses and gates identically.
        let full = "an artifact entered the battlefield under your control this turn";
        assert!(parse_and_evaluate_condition(
            &state, player, source_id, full
        ));
    }

    #[test]
    fn source_attached_to_condition_checks_host_type() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let player = PlayerId(0);
        let source_id = create_object(
            &mut state,
            CardId(1),
            player,
            "Reconfigurer".to_string(),
            Zone::Battlefield,
        );
        let creature_id = create_object(
            &mut state,
            CardId(2),
            player,
            "Host Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let land_id = create_object(
            &mut state,
            CardId(3),
            player,
            "Host Land".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&land_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        let condition = ParsedCondition::SourceAttachedTo {
            required_type: CoreType::Creature,
        };

        assert!(!evaluate_condition(&state, player, source_id, &condition));

        state.objects.get_mut(&source_id).unwrap().attached_to = Some(creature_id.into());
        assert!(evaluate_condition(&state, player, source_id, &condition));

        state.objects.get_mut(&source_id).unwrap().attached_to = Some(land_id.into());
        assert!(!evaluate_condition(&state, player, source_id, &condition));
    }

    /// CR 702.26b: a phased-out permanent "does not exist" — it must not satisfy
    /// or contribute to "you control …" activation/casting conditions.
    #[test]
    fn phased_out_permanents_excluded_from_control_conditions() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let player = PlayerId(0);
        let source_id = create_object(
            &mut state,
            CardId(1),
            player,
            "Source".to_string(),
            Zone::Battlefield,
        );

        let land = create_object(
            &mut state,
            CardId(2),
            player,
            "Forest".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&land).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Forest".to_string());
        }
        let land_cond = ParsedCondition::YouControlLandSubtypeAny {
            subtypes: vec!["forest".to_string()],
        };

        let matching_land = create_object(
            &mut state,
            CardId(3),
            player,
            "Forest".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&matching_land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        let same_name_land_cond = ParsedCondition::YouControlLandsWithSameNameAtLeast { count: 2 };

        let creature = create_object(
            &mut state,
            CardId(4),
            player,
            "Beast".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&creature).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(4));
        }
        let power_cond = ParsedCondition::CreaturesYouControlTotalPowerAtLeast { minimum: 4 };

        let goblin = create_object(
            &mut state,
            CardId(5),
            player,
            "Goblin One".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&goblin).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.card_types.subtypes.push("Goblin".to_string());
            obj.set_power(Some(1));
        }
        let other_goblin = create_object(
            &mut state,
            CardId(6),
            player,
            "Goblin Two".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&other_goblin).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.card_types.subtypes.push("Goblin".to_string());
            obj.set_power(Some(2));
        }
        let subtype_count_cond = ParsedCondition::YouControlSubtypeCountAtLeast {
            subtype: "Goblin".to_string(),
            count: 2,
        };
        let different_power_cond =
            ParsedCondition::YouControlDifferentPowerCreatureCountAtLeast { count: 3 };

        // Phased in: all conditions hold.
        assert!(evaluate_condition(&state, player, source_id, &land_cond));
        assert!(evaluate_condition(
            &state,
            player,
            source_id,
            &same_name_land_cond
        ));
        assert!(evaluate_condition(&state, player, source_id, &power_cond));
        assert!(evaluate_condition(
            &state,
            player,
            source_id,
            &subtype_count_cond
        ));
        assert!(evaluate_condition(
            &state,
            player,
            source_id,
            &different_power_cond
        ));

        // Phase them out: none of these "you control" conditions hold (CR 702.26b).
        for id in [land, matching_land, creature, goblin, other_goblin] {
            state.objects.get_mut(&id).unwrap().phase_status = PhaseStatus::PhasedOut {
                cause: PhaseOutCause::Directly,
            };
        }
        assert!(
            !evaluate_condition(&state, player, source_id, &land_cond),
            "phased-out Forest must not satisfy YouControlLandSubtypeAny"
        );
        assert!(
            !evaluate_condition(&state, player, source_id, &power_cond),
            "phased-out creature must not contribute to total power"
        );
        assert!(
            !evaluate_condition(&state, player, source_id, &subtype_count_cond),
            "phased-out Goblins must not satisfy YouControlSubtypeCountAtLeast"
        );
        assert!(
            !evaluate_condition(&state, player, source_id, &different_power_cond),
            "phased-out creatures must not satisfy YouControlDifferentPowerCreatureCountAtLeast"
        );
        assert!(
            !evaluate_condition(&state, player, source_id, &same_name_land_cond),
            "phased-out lands must not satisfy YouControlLandsWithSameNameAtLeast"
        );
    }

    #[test]
    fn battlefield_entry_history_condition_survives_object_leaving() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        state
            .battlefield_entries_this_turn
            .push_back(BattlefieldEntryRecord {
                token_status: Some(EntryTokenStatus::Nontoken),
                object_id: ObjectId(99),
                name: "Green Creature".to_string(),
                core_types: vec![CoreType::Creature],
                subtypes: vec![],
                supertypes: vec![],
                colors: vec![ManaColor::Green],
                keywords: vec![],
                controller: PlayerId(1),
                face_state: crate::types::game_state::FaceState::FaceUp,
            });
        let mut filter = crate::types::ability::TypedFilter::creature();
        filter.controller = Some(ControllerRef::Opponent);
        filter.properties.push(FilterProp::HasColor {
            color: ManaColor::Green,
        });
        let condition = ParsedCondition::BattlefieldEntriesThisTurn {
            filter: TargetFilter::Typed(filter),
            count: 1,
        };

        assert!(evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(10),
            &condition
        ));
    }

    /// P02-U3b RUNTIME WITNESS (CR 102.2 + CR 102.3 + CR 608.2h) — Whiplash Trap.
    ///
    /// "If **an opponent** had **two or more** creatures enter the battlefield under
    /// **their** control this turn …". "An opponent" binds ONE player, and "their
    /// control" binds the count to that same player. So the threshold is PER OPPONENT,
    /// never a sum across opponents.
    ///
    /// This is the red-first witness for the multiplayer correction. BEFORE the port the
    /// restriction fallback encoded the opponent INSIDE the TargetFilter
    /// (`controller: Opponent`), so `evaluate_condition` counted every entry under ANY
    /// opponent's control and compared the SUM — two DIFFERENT opponents with one creature
    /// each wrongly satisfied "two or more". This test FAILS on that code. After the port
    /// the phrase is a `QuantityComparison` over
    /// `BattlefieldEntriesThisTurn { player: Opponent { aggregate: Max } }`, which counts
    /// per opponent and takes the largest tally: max(1, 1) = 1 < 2 → correctly FALSE.
    ///
    /// The two readings coincide at two players, which is why this needs THREE seats.
    ///
    /// Placement note: this is a condition-SEMANTICS witness, and `evaluate_condition` is
    /// `pub(crate)`. It lives beside the other runtime condition tests rather than in
    /// `tests/integration/` because reaching it from an integration test would mean
    /// widening the evaluator's visibility purely for a test. It still drives the real
    /// runtime path — a real 3-player `GameState` through `game::quantity`'s
    /// `resolve_per_player_scalar`, not a parse-tree assertion.
    #[test]
    fn opponent_entry_threshold_is_per_opponent_not_summed_across_opponents() {
        const WHIPLASH_TRAP: &str = "an opponent had two or more creatures enter the battlefield under their control this turn";

        fn state_with_entries(entries: &[(PlayerId, u32)]) -> crate::types::game_state::GameState {
            // free-for-all, THREE seats: P1 and P2 are both genuine opponents of P0 (a
            // team format would make one of them a teammate and defeat the point).
            let mut state = crate::types::game_state::GameState::new(
                crate::types::format::FormatConfig::free_for_all(),
                3,
                42,
            );
            let mut next_id = 100u64;
            for (controller, count) in entries {
                for _ in 0..*count {
                    state
                        .battlefield_entries_this_turn
                        .push_back(BattlefieldEntryRecord {
                            token_status: Some(EntryTokenStatus::Nontoken),
                            object_id: ObjectId(next_id),
                            name: "Bear".to_string(),
                            core_types: vec![CoreType::Creature],
                            subtypes: vec![],
                            supertypes: vec![],
                            colors: vec![],
                            keywords: vec![],
                            controller: *controller,
                            face_state: crate::types::game_state::FaceState::FaceUp,
                        });
                    next_id += 1;
                }
            }
            state
        }

        // THE BUG: two DIFFERENT opponents, ONE creature each. No single opponent had two,
        // so the condition must be FALSE. The pre-port fallback summed 1 + 1 = 2 and
        // returned TRUE.
        let split = state_with_entries(&[(PlayerId(1), 1), (PlayerId(2), 1)]);
        assert!(
            !parse_and_evaluate_condition(&split, PlayerId(0), ObjectId(10), WHIPLASH_TRAP),
            "two DIFFERENT opponents with one creature each must NOT satisfy \"an opponent \
             had two or more creatures enter\" — no single opponent had two (CR 102.2/102.3: \
             \"an opponent\" binds one player; \"their control\" binds the count to that same \
             player). Summing across opponents is the pre-port bug this test exists to catch."
        );

        // POSITIVE CONTROL (nonvacuity): ONE opponent with TWO creatures MUST satisfy it.
        // Without this, the assertion above would also pass if the condition were broken to
        // always-false — or if the parse silently stopped producing anything at all.
        let concentrated = state_with_entries(&[(PlayerId(1), 2)]);
        assert!(
            parse_and_evaluate_condition(&concentrated, PlayerId(0), ObjectId(10), WHIPLASH_TRAP),
            "a SINGLE opponent with two creatures entering MUST satisfy the condition — if \
             this fails the per-opponent tally is broken (or the phrase stopped parsing), and \
             the negative assertion above is vacuous"
        );

        // CONTROL: the controller's OWN entries are not an opponent's. Two creatures under
        // the ability controller's control must not satisfy an opponent-scoped threshold.
        let mine = state_with_entries(&[(PlayerId(0), 2)]);
        assert!(
            !parse_and_evaluate_condition(&mine, PlayerId(0), ObjectId(10), WHIPLASH_TRAP),
            "the controller's own battlefield entries must not satisfy an OPPONENT-scoped \
             entry threshold"
        );
    }

    #[test]
    fn evaluates_you_control_creature_with_flying_condition() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let bird = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bird".to_string(),
            Zone::Battlefield,
        );
        let bird_obj = state.objects.get_mut(&bird).unwrap();
        bird_obj.card_types.core_types.push(CoreType::Creature);
        bird_obj.keywords.push(Keyword::Flying);

        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            bird,
            "you control a creature with flying"
        ));
    }

    #[test]
    fn evaluates_opponent_controls_creature_with_flying_condition() {
        // CR 602.5b: Groundling Pouncer — "an opponent controls a creature with flying".
        let mut state = crate::types::game_state::GameState::new_two_player(42);

        // No flyers anywhere → condition false.
        assert!(!parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            "an opponent controls a creature with flying"
        ));

        // YOU control a flyer → still false (the controller scope is honored).
        let your_bird = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Your Bird".to_string(),
            Zone::Battlefield,
        );
        let your_bird_obj = state.objects.get_mut(&your_bird).unwrap();
        your_bird_obj.card_types.core_types.push(CoreType::Creature);
        your_bird_obj.keywords.push(Keyword::Flying);
        assert!(!parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            your_bird,
            "an opponent controls a creature with flying"
        ));

        // An OPPONENT controls a flyer → condition true.
        let opp_bird = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Bird".to_string(),
            Zone::Battlefield,
        );
        let opp_bird_obj = state.objects.get_mut(&opp_bird).unwrap();
        opp_bird_obj.card_types.core_types.push(CoreType::Creature);
        opp_bird_obj.keywords.push(Keyword::Flying);
        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            your_bird,
            "an opponent controls a creature with flying"
        ));
    }

    #[test]
    fn evaluates_you_control_two_or_more_vampires_condition() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        for card_id in 1..=2 {
            let vampire = create_object(
                &mut state,
                CardId(card_id),
                PlayerId(0),
                format!("Vampire {card_id}"),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&vampire).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.card_types.subtypes.push("Vampire".to_string());
        }

        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            "you control two or more vampires"
        ));
    }

    #[test]
    fn evaluates_you_control_a_commander_condition() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let creature = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Legendary Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        assert!(!parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            creature,
            "you control a commander"
        ));

        state.objects.get_mut(&creature).unwrap().is_commander = true;
        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            creature,
            "you control a commander"
        ));
    }

    #[test]
    fn evaluates_opponent_searched_library_this_turn_condition() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        // Production (`effects::search_library`) records the search in BOTH the
        // legacy set and the `PlayerPerformedAction` ledger; the shared grammar
        // now counts the latter, so this test must simulate both halves.
        state
            .players_who_searched_library_this_turn
            .insert(PlayerId(1));
        state.player_actions_this_turn.push((
            PlayerId(1),
            crate::types::events::PlayerActionKind::SearchedLibrary,
        ));

        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            "an opponent searched their library this turn"
        ));
    }

    #[test]
    fn evaluates_you_attacked_with_two_or_more_creatures_this_turn_condition() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        state.active_player = PlayerId(0);
        // The shared grammar counts `attacker_declarations_this_turn` snapshots;
        // production `combat::declare_attackers` records those AND the summary
        // counters, so this test must simulate both halves (see
        // `zero_attacker_declaration_does_not_satisfy_you_attacked_this_turn`).
        for card_id in [2, 3] {
            let attacker = crate::game::zones::create_object(
                &mut state,
                crate::types::identifiers::CardId(card_id),
                PlayerId(0),
                format!("Attacker {card_id}"),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&attacker)
                .unwrap()
                .card_types
                .core_types
                .push(crate::types::card_type::CoreType::Creature);
            let record = state
                .objects
                .get(&attacker)
                .unwrap()
                .snapshot_for_attack_declaration(attacker);
            state.attacker_declarations_this_turn.push(record);
        }
        record_attackers_declared(&mut state, 2);

        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            "you attacked with two or more creatures this turn"
        ));
    }

    /// CR 508.1a: "you attacked this turn" is satisfied only by a declaration that
    /// actually named an attacker.
    ///
    /// The condition is now read by the shared static-condition grammar as a count over
    /// `attacker_declarations_this_turn` — the same per-attacker records that carry the
    /// LKI a filtered variant ("you attacked with a Spacecraft") needs. Production
    /// `combat::declare_attackers` populates those records AND calls
    /// `record_attackers_declared`; this test must therefore simulate both halves, not
    /// just the summary counters.
    #[test]
    fn zero_attacker_declaration_does_not_satisfy_you_attacked_this_turn() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        state.active_player = PlayerId(0);

        record_attackers_declared(&mut state, 0);

        assert!(!parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            "you attacked this turn"
        ));

        let attacker = crate::game::zones::create_object(
            &mut state,
            crate::types::identifiers::CardId(2),
            PlayerId(0),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&attacker)
            .unwrap()
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Creature);
        let record = state
            .objects
            .get(&attacker)
            .unwrap()
            .snapshot_for_attack_declaration(attacker);
        state.attacker_declarations_this_turn.push(record);
        record_attackers_declared(&mut state, 1);

        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            "you attacked this turn"
        ));
    }

    #[test]
    fn is_your_turn_condition_tracks_active_player() {
        // CR 102.1: the active player is the player whose turn it is.
        // Drives the real `evaluate_condition` over `IsYourTurn` and its
        // `Not` wrapper (the form produced for "if it's not your turn").
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let is_your_turn = ParsedCondition::IsYourTurn;
        let not_your_turn = ParsedCondition::Not {
            condition: Box::new(ParsedCondition::IsYourTurn),
        };

        state.active_player = PlayerId(0);
        assert!(evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            &is_your_turn
        ));
        assert!(!evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            &not_your_turn
        ));

        state.active_player = PlayerId(1);
        assert!(!evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            &is_your_turn
        ));
        assert!(evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            &not_your_turn
        ));
    }

    /// Trade Caravan's activated ability, as the Oracle parser actually emits
    /// it. The gate under test is the PARSED restriction, not a hand-built
    /// one, so a parser regression fails these cases too.
    fn trade_caravan_activation_restrictions() -> Vec<ActivationRestriction> {
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Remove two currency counters from ~: Untap target basic land. \
             Activate only during an opponent's upkeep.",
            "Trade Caravan",
            &[],
            &["Creature".to_string()],
            &["Human".to_string(), "Nomad".to_string()],
        );
        assert_eq!(parsed.abilities.len(), 1, "got {:#?}", parsed.abilities);
        parsed.abilities[0].activation_restrictions.clone()
    }

    /// CR 602.5b + CR 102.3 + CR 503.1 + CR 805.4a: "Activate only during an
    /// opponent's upkeep" must gate real activation legality, so this drives the
    /// production entry point `check_activation_restrictions` (which reaches
    /// `activation_restriction_applies`) rather than `evaluate_condition`
    /// directly, across the full turn-scope × step matrix.
    #[test]
    fn opponents_upkeep_activation_gate_allows_only_opponent_upkeep() {
        let restrictions = trade_caravan_activation_restrictions();
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let activator = PlayerId(0);
        let allowed = |state: &crate::types::game_state::GameState| {
            check_activation_restrictions(state, activator, ObjectId(10), 0, &restrictions).is_ok()
        };

        // Opponent's turn, upkeep step -> activation permitted.
        state.active_player = PlayerId(1);
        state.phase = Phase::Upkeep;
        assert!(allowed(&state), "opponent's upkeep must permit activation");

        // Opponent's turn, non-upkeep step -> denied (CurrentPhaseIs false).
        state.phase = Phase::PreCombatMain;
        assert!(
            !allowed(&state),
            "opponent's main phase must deny activation"
        );

        // Your own upkeep -> denied (IsOpponentsTurn false).
        state.active_player = PlayerId(0);
        state.phase = Phase::Upkeep;
        assert!(!allowed(&state), "your own upkeep must deny activation");
    }

    /// CR 102.3 + CR 805.4 + CR 810.2: under shared team turns the turn belongs
    /// to a TEAM, so an upkeep in which a teammate holds `active_player` is the
    /// activator's OWN team's upkeep and must not open the window.
    #[test]
    fn opponents_upkeep_activation_gate_denies_own_team_upkeep_in_two_headed_giant() {
        use crate::types::format::FormatConfig;

        let restrictions = trade_caravan_activation_restrictions();
        // Seats 0/1 are one team, seats 2/3 the other.
        let mut state =
            crate::types::game_state::GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        let activator = PlayerId(0);
        state.phase = Phase::Upkeep;
        let allowed = |state: &crate::types::game_state::GameState| {
            check_activation_restrictions(state, activator, ObjectId(10), 0, &restrictions).is_ok()
        };

        // Teammate holds `active_player` -> still the activator's own team's
        // upkeep (CR 805.4a), so activation is denied.
        state.active_player = PlayerId(1);
        assert!(
            !allowed(&state),
            "a teammate's upkeep is the activator's own team's upkeep, not an opponent's"
        );

        // Opposing team's upkeep -> permitted.
        state.active_player = PlayerId(2);
        assert!(
            allowed(&state),
            "an opposing team's upkeep must permit activation"
        );

        // Activator holds `active_player` -> denied.
        state.active_player = PlayerId(0);
        assert!(!allowed(&state), "your own upkeep must deny activation");
    }

    /// CR 102.3 + CR 805.4a: every opponent-scoped casting restriction uses
    /// the same team-aware relation as the parsed activation condition. A
    /// teammate holding `active_player` is not an opponent, including in the
    /// upkeep and end-step siblings of the whole-turn restriction.
    #[test]
    fn opponent_scoped_casting_restrictions_exclude_teammate_turns() {
        use crate::types::format::FormatConfig;

        let mut state =
            crate::types::game_state::GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        let caster = PlayerId(0);
        let source = ObjectId(10);

        for (restriction, phase) in [
            (
                CastingRestriction::DuringOpponentsTurn,
                Phase::PreCombatMain,
            ),
            (CastingRestriction::DuringOpponentsUpkeep, Phase::Upkeep),
            (CastingRestriction::DuringOpponentsEndStep, Phase::End),
        ] {
            state.phase = phase;
            state.active_player = PlayerId(1);
            assert!(
                check_casting_restrictions(
                    &state,
                    caster,
                    source,
                    std::slice::from_ref(&restriction),
                )
                .is_err(),
                "a teammate's {phase:?} must not satisfy {restriction:?}"
            );

            state.active_player = PlayerId(2);
            assert!(
                check_casting_restrictions(
                    &state,
                    caster,
                    source,
                    std::slice::from_ref(&restriction),
                )
                .is_ok(),
                "an opposing team's {phase:?} must satisfy the restriction"
            );
        }
    }

    #[test]
    fn evaluates_creatures_you_control_total_power_condition() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        for (card_id, power) in [(1, 3), (2, 5)] {
            let creature = create_object(
                &mut state,
                CardId(card_id),
                PlayerId(0),
                format!("Creature {card_id}"),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&creature).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(power));
        }

        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            "creatures you control have total power 8 or greater"
        ));
    }

    #[test]
    fn evaluates_graveyard_card_count_condition() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        for card_id in 1..=7 {
            create_object(
                &mut state,
                CardId(card_id),
                PlayerId(0),
                format!("Card {card_id}"),
                Zone::Graveyard,
            );
        }

        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            "there are seven or more cards in your graveyard"
        ));
    }

    #[test]
    fn evaluates_you_control_three_or_more_artifacts_condition() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        for card_id in 1..=3 {
            let artifact = create_object(
                &mut state,
                CardId(card_id),
                PlayerId(0),
                format!("Artifact {card_id}"),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&artifact)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Artifact);
        }

        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            "you control three or more artifacts"
        ));
    }

    #[test]
    fn evaluates_hand_size_choice_condition() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        for card_id in 1..=7 {
            create_object(
                &mut state,
                CardId(card_id),
                PlayerId(0),
                format!("Card {card_id}"),
                Zone::Hand,
            );
        }

        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            "you have exactly zero or seven cards in hand"
        ));
    }

    #[test]
    fn evaluates_creature_died_this_turn_condition() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        state
            .zone_changes_this_turn
            .push_back(crate::types::game_state::ZoneChangeRecord {
                departed_face_down: None,
                name: "Grizzly Bears".to_string(),
                core_types: vec![CoreType::Creature],
                ..crate::types::game_state::ZoneChangeRecord::test_minimal(
                    ObjectId(99),
                    Some(Zone::Battlefield),
                    Zone::Graveyard,
                )
            });

        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            "a creature died this turn"
        ));
    }

    #[test]
    fn evaluates_cast_instant_or_sorcery_this_turn_condition() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        state.spells_cast_this_turn_by_player.insert(
            PlayerId(0),
            crate::im::Vector::from(vec![crate::types::game_state::SpellCastRecord {
                linked_exile: Vec::new(),
                name: String::new(),
                core_types: vec![CoreType::Instant],
                supertypes: Vec::new(),
                subtypes: Vec::new(),
                keywords: Vec::new(),
                colors: Vec::new(),
                mana_value: 1,
                has_x_in_cost: false,
                has_adventure: false,
                from_zone: Zone::Hand,
                from_zone_owner: None,
                cast_variant: crate::types::game_state::CastingVariant::Normal,
                was_kicked: false,
                spell_object_id: None,
                from_outside_game: false,
                prepared_copy_source: None,
                mana_source_types: None,
            }]),
        );

        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            "you've cast an instant or sorcery spell this turn"
        ));
        assert!(!parse_and_evaluate_condition(
            &state,
            PlayerId(1),
            ObjectId(1),
            "you've cast an instant or sorcery spell this turn"
        ));
    }

    #[test]
    fn evaluates_filtered_spell_count_quantity_restriction() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        state.spells_cast_this_turn_by_player.insert(
            PlayerId(0),
            crate::im::Vector::from(vec![
                crate::types::game_state::SpellCastRecord {
                    linked_exile: Vec::new(),
                    name: String::new(),
                    core_types: vec![CoreType::Instant],
                    supertypes: Vec::new(),
                    subtypes: Vec::new(),
                    keywords: Vec::new(),
                    colors: Vec::new(),
                    mana_value: 1,
                    has_x_in_cost: false,
                    has_adventure: false,
                    from_zone: Zone::Hand,
                    from_zone_owner: None,
                    cast_variant: crate::types::game_state::CastingVariant::Normal,
                    was_kicked: false,
                    spell_object_id: None,
                    from_outside_game: false,
                    prepared_copy_source: None,
                    mana_source_types: None,
                },
                crate::types::game_state::SpellCastRecord {
                    linked_exile: Vec::new(),
                    name: String::new(),
                    core_types: vec![CoreType::Sorcery],
                    supertypes: Vec::new(),
                    subtypes: Vec::new(),
                    keywords: Vec::new(),
                    colors: Vec::new(),
                    mana_value: 2,
                    has_x_in_cost: false,
                    has_adventure: false,
                    from_zone: Zone::Hand,
                    from_zone_owner: None,
                    cast_variant: crate::types::game_state::CastingVariant::Normal,
                    was_kicked: false,
                    spell_object_id: None,
                    from_outside_game: false,
                    prepared_copy_source: None,
                    mana_source_types: None,
                },
                crate::types::game_state::SpellCastRecord {
                    linked_exile: Vec::new(),
                    name: String::new(),
                    core_types: vec![CoreType::Instant],
                    supertypes: Vec::new(),
                    subtypes: Vec::new(),
                    keywords: Vec::new(),
                    colors: Vec::new(),
                    mana_value: 3,
                    has_x_in_cost: false,
                    has_adventure: false,
                    from_zone: Zone::Hand,
                    from_zone_owner: None,
                    cast_variant: crate::types::game_state::CastingVariant::Normal,
                    was_kicked: false,
                    spell_object_id: None,
                    from_outside_game: false,
                    prepared_copy_source: None,
                    mana_source_types: None,
                },
            ]),
        );

        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            "you've cast three or more instant and/or sorcery spells this turn"
        ));
        assert!(!parse_and_evaluate_condition(
            &state,
            PlayerId(1),
            ObjectId(1),
            "you've cast three or more instant and/or sorcery spells this turn"
        ));
    }

    #[test]
    fn evaluates_filtered_morbid_quantity_restriction() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        state
            .zone_changes_this_turn
            .push_back(crate::types::game_state::ZoneChangeRecord {
                departed_face_down: None,
                name: "Skeleton".to_string(),
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Skeleton".to_string()],
                controller: PlayerId(0),
                ..crate::types::game_state::ZoneChangeRecord::test_minimal(
                    ObjectId(99),
                    Some(Zone::Battlefield),
                    Zone::Graveyard,
                )
            });

        assert!(!parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            "a non-Skeleton creature died under your control this turn"
        ));

        state
            .zone_changes_this_turn
            .push_back(crate::types::game_state::ZoneChangeRecord {
                departed_face_down: None,
                name: "Vampire".to_string(),
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Vampire".to_string()],
                controller: PlayerId(0),
                ..crate::types::game_state::ZoneChangeRecord::test_minimal(
                    ObjectId(100),
                    Some(Zone::Battlefield),
                    Zone::Graveyard,
                )
            });

        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            "a non-Skeleton creature died under your control this turn"
        ));
    }

    #[test]
    fn evaluates_artifact_entered_this_turn_condition() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let artifact = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Relic".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&artifact)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);
        record_battlefield_entry(&mut state, artifact);

        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            artifact,
            "this artifact or another artifact entered the battlefield under your control this turn"
        ));
    }

    #[test]
    fn evaluates_cards_left_graveyard_this_turn_condition() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        // Push 3 zone-change records for cards leaving the graveyard.
        for i in 0..3 {
            state
                .zone_changes_this_turn
                .push_back(crate::types::game_state::ZoneChangeRecord {
                    departed_face_down: None,
                    name: format!("Card {}", i),
                    ..crate::types::game_state::ZoneChangeRecord::test_minimal(
                        ObjectId(100 + i),
                        Some(Zone::Graveyard),
                        Zone::Exile,
                    )
                });
        }

        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            ObjectId(1),
            "three or more cards left your graveyard this turn"
        ));
    }

    #[test]
    fn evaluates_source_counter_condition() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let artifact = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Oil Vessel".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&artifact).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Generic("oil".to_string()), 2);

        assert!(parse_and_evaluate_condition(
            &state,
            PlayerId(0),
            artifact,
            "this artifact has two or more oil counters on it"
        ));
    }

    #[test]
    fn spell_timing_allows_flash_override() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        state.phase = Phase::End;
        state.active_player = PlayerId(1);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let mut obj = GameObject::new(
            ObjectId(10),
            CardId(10),
            PlayerId(0),
            "Sorcery".to_string(),
            Zone::Hand,
        );
        obj.card_types.core_types.push(CoreType::Sorcery);
        let ability = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: crate::types::ability::TargetFilter::Controller,
            },
        );

        assert!(check_spell_timing(
            &state,
            PlayerId(0),
            &obj,
            Some(&ability),
            true,
            CastingVariant::Normal
        )
        .is_ok());
    }

    /// CR 601.3d + CR 903.3 + CR 702.8a — Timely Ward class.
    ///
    /// Builds a spell with `SpellCastingOption::as_though_had_flash().condition(
    /// SpellTargetsFilter { IsCommander })` and verifies the post-target gate:
    /// - targets containing a commander → permission satisfied (cast legal)
    /// - targets without a commander → permission unsatisfied (cast illegal)
    #[test]
    fn target_dependent_flash_permission_satisfied_against_commander_target() {
        use crate::game::game_object::GameObject;
        use crate::types::ability::{
            FilterProp, ParsedCondition, ResolvedAbility, SpellCastingOption, TargetFilter,
            TargetRef, TypedFilter,
        };

        let mut state = crate::types::game_state::GameState::new_two_player(42);

        // Caster: PlayerId(0). Opponent: PlayerId(1).
        let caster = PlayerId(0);
        let opponent = PlayerId(1);

        // Spell (Timely Ward stand-in) in caster's hand.
        let mut spell = GameObject::new(
            ObjectId(10),
            CardId(10),
            caster,
            "Timely Ward".to_string(),
            Zone::Hand,
        );
        spell.card_types.core_types.push(CoreType::Enchantment);
        spell
            .casting_options
            .push(SpellCastingOption::as_though_had_flash().condition(
                ParsedCondition::SpellTargetsFilter {
                    filter: TargetFilter::Typed(TypedFilter {
                        properties: vec![FilterProp::IsCommander],
                        ..Default::default()
                    }),
                },
            ));
        state.objects.insert(spell.id, spell);

        // Commander creature controlled by the opponent, on the battlefield.
        let commander = create_object(
            &mut state,
            CardId(20),
            opponent,
            "Some Commander".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&commander).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.is_commander = true;
        }

        // Non-commander creature for the negative case.
        let plain = create_object(
            &mut state,
            CardId(21),
            opponent,
            "Ordinary Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&plain).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
        }

        let ability_with_commander = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 0 },
                target: TargetFilter::Controller,
            },
            vec![TargetRef::Object(commander)],
            ObjectId(10),
            caster,
        );
        let ability_with_plain = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 0 },
                target: TargetFilter::Controller,
            },
            vec![TargetRef::Object(plain)],
            ObjectId(10),
            caster,
        );

        assert!(
            target_dependent_flash_permission_satisfied(
                &state,
                ObjectId(10),
                &ability_with_commander
            ),
            "casting at instant speed targeting a commander must satisfy the flash condition"
        );
        assert!(
            !target_dependent_flash_permission_satisfied(&state, ObjectId(10), &ability_with_plain),
            "casting at instant speed targeting a non-commander must FAIL the flash condition"
        );
    }

    /// CR 601.3d: The pre-target FEASIBILITY check for a target-dependent flash
    /// permission. A conditional-flash Enchantment whose only instant-speed
    /// permission is `SpellTargetsFilter { IsCommander }` is castable at instant
    /// speed only if a commander target legally exists. With only a
    /// non-commander creature present the cast is infeasible; adding a commander
    /// makes it feasible.
    #[test]
    fn target_dependent_flash_permission_feasible_requires_a_commander_target() {
        use crate::game::game_object::GameObject;
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, Effect, FilterProp, ParsedCondition,
            SpellCastingOption, TargetFilter, TypedFilter,
        };

        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let caster = PlayerId(0);
        let opponent = PlayerId(1);

        // Conditional-flash Enchantment with a Spell-kind ability that targets
        // a creature; the only flash permission is gated on IsCommander.
        let mut spell = GameObject::new(
            ObjectId(10),
            CardId(10),
            caster,
            "Timely Ward".to_string(),
            Zone::Hand,
        );
        spell.card_types.core_types.push(CoreType::Enchantment);
        spell
            .casting_options
            .push(SpellCastingOption::as_though_had_flash().condition(
                ParsedCondition::SpellTargetsFilter {
                    filter: TargetFilter::Typed(TypedFilter {
                        properties: vec![FilterProp::IsCommander],
                        ..Default::default()
                    }),
                },
            ));
        std::sync::Arc::make_mut(&mut spell.abilities).push(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Destroy {
                target: TargetFilter::Typed(TypedFilter::creature()),
                cant_regenerate: false,
            },
        ));
        state.objects.insert(spell.id, spell);

        // Non-commander creature only — no commander target exists.
        let plain = create_object(
            &mut state,
            CardId(21),
            opponent,
            "Ordinary Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&plain)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        assert!(
            !target_dependent_flash_permission_feasible(&state, caster, ObjectId(10), false),
            "no commander on the battlefield ⇒ the conditional flash cast is infeasible"
        );

        // Add a commander creature: a satisfying target now exists.
        let commander = create_object(
            &mut state,
            CardId(20),
            opponent,
            "Some Commander".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&commander).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.is_commander = true;
        }
        assert!(
            target_dependent_flash_permission_feasible(&state, caster, ObjectId(10), false),
            "a commander creature on the battlefield ⇒ the conditional flash cast is feasible"
        );
    }

    /// CR 702.8a: A printed Flash keyword short-circuits the pre-target
    /// feasibility check — even with no condition-satisfying target the cast is
    /// feasible because real Flash authorizes instant-speed casting outright.
    #[test]
    fn target_dependent_flash_permission_feasible_real_flash_bypass() {
        use crate::game::game_object::GameObject;
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, Effect, FilterProp, ParsedCondition,
            SpellCastingOption, TargetFilter, TypedFilter,
        };
        use crate::types::keywords::Keyword;

        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let caster = PlayerId(0);
        let opponent = PlayerId(1);

        let mut spell = GameObject::new(
            ObjectId(10),
            CardId(10),
            caster,
            "Has Both".to_string(),
            Zone::Hand,
        );
        spell.card_types.core_types.push(CoreType::Enchantment);
        spell.keywords.push(Keyword::Flash);
        spell
            .casting_options
            .push(SpellCastingOption::as_though_had_flash().condition(
                ParsedCondition::SpellTargetsFilter {
                    filter: TargetFilter::Typed(TypedFilter {
                        properties: vec![FilterProp::IsCommander],
                        ..Default::default()
                    }),
                },
            ));
        std::sync::Arc::make_mut(&mut spell.abilities).push(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Destroy {
                target: TargetFilter::Typed(TypedFilter::creature()),
                cant_regenerate: false,
            },
        ));
        state.objects.insert(spell.id, spell);

        // Only a non-commander target — would fail the conditional flash filter.
        let plain = create_object(
            &mut state,
            CardId(21),
            opponent,
            "Ordinary Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&plain)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        assert!(
            target_dependent_flash_permission_feasible(&state, caster, ObjectId(10), false),
            "printed Flash must bypass the pre-target feasibility check (CR 702.8a)"
        );
    }

    /// CR 601.3d: Modal cards choose targets after mode selection, so the
    /// pre-target feasibility check defers to the finalize-time satisfaction
    /// gate — `obj.modal.is_some()` ⇒ feasible even with no satisfying target.
    #[test]
    fn target_dependent_flash_permission_feasible_modal_defers() {
        use crate::game::game_object::GameObject;
        use crate::types::ability::{
            FilterProp, ModalChoice, ParsedCondition, SpellCastingOption, TargetFilter, TypedFilter,
        };

        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let caster = PlayerId(0);

        let mut spell = GameObject::new(
            ObjectId(10),
            CardId(10),
            caster,
            "Modal Conditional Flash".to_string(),
            Zone::Hand,
        );
        spell.card_types.core_types.push(CoreType::Instant);
        spell.modal = Some(ModalChoice {
            min_choices: 1,
            max_choices: 1,
            mode_count: 2,
            ..Default::default()
        });
        spell
            .casting_options
            .push(SpellCastingOption::as_though_had_flash().condition(
                ParsedCondition::SpellTargetsFilter {
                    filter: TargetFilter::Typed(TypedFilter {
                        properties: vec![FilterProp::IsCommander],
                        ..Default::default()
                    }),
                },
            ));
        state.objects.insert(spell.id, spell);

        // No commander, no targets at all — but the modal branch defers.
        assert!(
            target_dependent_flash_permission_feasible(&state, caster, ObjectId(10), false),
            "modal cards defer the feasibility verdict to the finalize-time gate"
        );
    }

    /// CR 601.3d: Aura branch — a conditional-flash Aura targets via its
    /// `Keyword::Enchant` filter. Feasibility requires a battlefield object that
    /// matches BOTH the Enchant filter AND the flash `SpellTargetsFilter`.
    #[test]
    fn target_dependent_flash_permission_feasible_aura_branch() {
        use crate::game::game_object::GameObject;
        use crate::types::ability::{
            FilterProp, ParsedCondition, SpellCastingOption, TargetFilter, TypedFilter,
        };
        use crate::types::keywords::Keyword;

        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let caster = PlayerId(0);
        let opponent = PlayerId(1);

        // Conditional-flash Aura: Enchant creature, flash gated on IsCommander.
        let mut aura = GameObject::new(
            ObjectId(10),
            CardId(10),
            caster,
            "Conditional Flash Aura".to_string(),
            Zone::Hand,
        );
        aura.card_types.core_types.push(CoreType::Enchantment);
        aura.card_types.subtypes.push("Aura".to_string());
        aura.keywords.push(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )));
        aura.casting_options
            .push(SpellCastingOption::as_though_had_flash().condition(
                ParsedCondition::SpellTargetsFilter {
                    filter: TargetFilter::Typed(TypedFilter {
                        properties: vec![FilterProp::IsCommander],
                        ..Default::default()
                    }),
                },
            ));
        state.objects.insert(aura.id, aura);

        // Non-commander creature only: matches Enchant filter but not the flash
        // filter ⇒ infeasible.
        let plain = create_object(
            &mut state,
            CardId(21),
            opponent,
            "Ordinary Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&plain)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        assert!(
            !target_dependent_flash_permission_feasible(&state, caster, ObjectId(10), false),
            "Aura with only a non-commander enchantable target ⇒ infeasible"
        );

        // Commander creature: matches both the Enchant filter and the flash
        // filter ⇒ feasible.
        let commander = create_object(
            &mut state,
            CardId(20),
            opponent,
            "Some Commander".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&commander).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.is_commander = true;
        }
        assert!(
            target_dependent_flash_permission_feasible(&state, caster, ObjectId(10), false),
            "Aura with a commander enchantable target ⇒ feasible"
        );
    }

    /// CR 117.1 + CR 201.2 + CR 601.2: Cast-pipeline integration for Approach
    /// of the Second Sun's "another spell named ~ this game" gate. Exercises
    /// the full path: `record_spell_cast_from_zone` → `SpellCastRecord.name`
    /// populated on the game-scope history → name-filtered
    /// `QuantityRef::SpellsCastThisGame` resolves correctly.
    ///
    /// The earlier `resolve_quantity_spells_cast_this_game_filtered_by_name`
    /// test hand-populates `spells_cast_this_game_by_player`, bypassing the
    /// pipeline hook. This test fails if any future cast path forks the
    /// recording flow (alt-cost, free cast, escape, etc.) and forgets to
    /// invoke `record_spell_cast_from_zone`, or if the `name` field stops
    /// being captured from the cast object — both regressions Approach of
    /// the Second Sun would silently inherit otherwise.
    #[test]
    fn approach_of_the_second_sun_round_trips_through_record_spell_cast() {
        use crate::game::game_object::GameObject;
        use crate::game::quantity::resolve_quantity;
        use crate::types::ability::{
            CountScope, FilterProp, QuantityExpr, QuantityRef, TargetFilter, TypedFilter,
        };

        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let caster = PlayerId(0);

        // Build an Approach `GameObject` shaped the way the cast pipeline
        // would hand it to `record_spell_cast_from_zone`.
        let approach = GameObject::new(
            ObjectId(10),
            CardId(10),
            caster,
            "Approach of the Second Sun".to_string(),
            Zone::Stack,
        );

        // Mirror the parser's emitted filter exactly: lowercased name match
        // against `SpellCastRecord.name` via `eq_ignore_ascii_case`.
        let approach_filter =
            TargetFilter::Typed(TypedFilter::default().properties(vec![FilterProp::Named {
                name: "approach of the second sun".to_string(),
            }]));
        let approach_count = QuantityExpr::Ref {
            qty: QuantityRef::SpellsCastThisGame {
                scope: CountScope::Controller,
                filter: Some(approach_filter),
            },
        };

        // Pre-cast: no Approaches recorded → count is 0, gate fails.
        assert_eq!(
            resolve_quantity(&state, &approach_count, caster, ObjectId(10)),
            0,
            "no casts recorded yet"
        );

        // First cast: pipeline records the spell.
        record_spell_cast(
            &mut state,
            caster,
            &approach,
            crate::types::game_state::CastingVariant::Normal,
        )
        .expect("test spell-cast ledger is valid");
        let history = state
            .spells_cast_this_game_by_player
            .get(&caster)
            .expect("first cast must populate the game-scope history");
        assert_eq!(history.len(), 1);
        assert_eq!(
            history[0].name, "Approach of the Second Sun",
            "record_spell_cast must capture `obj.name` so name filters can match it"
        );
        assert_eq!(
            resolve_quantity(&state, &approach_count, caster, ObjectId(10)),
            1,
            "first Approach must register against the named-filter count"
        );

        // Second cast: same name, same player. The "another" gate (>= 2)
        // is now satisfied.
        record_spell_cast(
            &mut state,
            caster,
            &approach,
            crate::types::game_state::CastingVariant::Normal,
        )
        .expect("test spell-cast ledger is valid");
        assert_eq!(
            resolve_quantity(&state, &approach_count, caster, ObjectId(10)),
            2,
            "second Approach must bring the count to 2 — `another spell named ~ this game` becomes true"
        );

        // Cross-player scope safety: a different player's casts of the same
        // name must NOT count toward the caster's controller-scoped gate.
        let opponent = PlayerId(1);
        record_spell_cast(
            &mut state,
            opponent,
            &approach,
            crate::types::game_state::CastingVariant::Normal,
        )
        .expect("test spell-cast ledger is valid");
        assert_eq!(
            resolve_quantity(&state, &approach_count, caster, ObjectId(10)),
            2,
            "controller-scoped count must ignore an opponent's named-Approach casts"
        );
    }

    /// CR 702.185c: `record_spell_cast` threads the `CastingVariant` onto the
    /// persisted `SpellCastRecord`, and `spell_cast_with_variant_this_turn`
    /// reads it. A warp cast makes "a spell was warped this turn" true; a
    /// normal cast does not. Verifies the building block — the recording hook
    /// and the resolver — independent of any single card.
    #[test]
    fn spell_cast_with_variant_this_turn_tracks_warp() {
        use crate::game::game_object::GameObject;
        use crate::types::game_state::CastingVariant;

        let mut state = crate::types::game_state::GameState::new_two_player(7);
        let caster = PlayerId(0);
        let spell = GameObject::new(
            ObjectId(20),
            CardId(20),
            caster,
            "Warp Spell".to_string(),
            Zone::Stack,
        );

        // No casts yet → false.
        assert!(!spell_cast_with_variant_this_turn(
            &state,
            &CastingVariant::Warp
        ));

        // A normal cast records `CastingVariant::Normal` → warp query still false.
        record_spell_cast(&mut state, caster, &spell, CastingVariant::Normal)
            .expect("test spell-cast ledger is valid");
        assert_eq!(
            state.spells_cast_this_turn_by_player[&caster][0].cast_variant,
            CastingVariant::Normal
        );
        assert!(!spell_cast_with_variant_this_turn(
            &state,
            &CastingVariant::Warp
        ));

        // A warp cast records `CastingVariant::Warp` → warp query becomes true.
        record_spell_cast(&mut state, caster, &spell, CastingVariant::Warp)
            .expect("test spell-cast ledger is valid");
        assert_eq!(
            state.spells_cast_this_turn_by_player[&caster][1].cast_variant,
            CastingVariant::Warp
        );
        assert!(spell_cast_with_variant_this_turn(
            &state,
            &CastingVariant::Warp
        ));
    }

    /// CR 805.5a: "A player may cast a spell, activate an ability, or take a
    /// special action when their team has priority." Under the shared team
    /// turns option, the nonactive teammate must also have a legal
    /// sorcery-speed timing window during the active team's main phase, not
    /// just the literal active player.
    #[test]
    fn is_sorcery_speed_window_two_headed_giant_includes_nonactive_teammate() {
        let mut state = crate::types::game_state::GameState::new(
            crate::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);

        assert!(is_sorcery_speed_window(&state, PlayerId(0)));
        // P1 is P0's teammate (CR 805.10 team pairing: seats 0+1, 2+3).
        assert!(is_sorcery_speed_window(&state, PlayerId(1)));
        // P2/P3 are the OPPOSING team and have no sorcery-speed window during
        // the active team's main phase.
        assert!(!is_sorcery_speed_window(&state, PlayerId(2)));
        assert!(!is_sorcery_speed_window(&state, PlayerId(3)));
    }

    /// Outside team-based formats, only the literal active player has a
    /// sorcery-speed window — no regression from the CR 805.5a widening.
    #[test]
    fn is_sorcery_speed_window_non_team_format_excludes_other_players() {
        let mut state = crate::types::game_state::GameState::new(
            crate::types::format::FormatConfig::free_for_all(),
            3,
            42,
        );
        state.phase = Phase::PreCombatMain;
        assert!(is_sorcery_speed_window(&state, state.active_player));
        for opponent in crate::game::players::opponents(&state, state.active_player) {
            assert!(!is_sorcery_speed_window(&state, opponent));
        }
    }

    #[test]
    fn is_source_blocked_reads_blocked_flag_not_assignments() {
        // CR 509.1h: `is_source_blocked` must read the attacker's `blocked` flag,
        // so a creature made blocked by an effect reads true without assignments.
        use crate::game::combat::{
            mark_attacker_blocked, place_blocking, AttackTarget, AttackerInfo, CombatState,
        };
        let mut state = crate::types::game_state::GameState::new_two_player(42);

        let effect_blocked = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Effect Attacker".to_string(),
            Zone::Battlefield,
        );
        let normally_blocked = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Declared Attacker".to_string(),
            Zone::Battlefield,
        );
        let blocker = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Blocker".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&blocker).unwrap().controller = PlayerId(1);
        for id in [effect_blocked, normally_blocked, blocker] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }

        let mut combat = CombatState::default();
        combat.attackers.push(AttackerInfo::new(
            effect_blocked,
            AttackTarget::Player(PlayerId(1)),
            PlayerId(1),
        ));
        combat.attackers.push(AttackerInfo::new(
            normally_blocked,
            AttackTarget::Player(PlayerId(1)),
            PlayerId(1),
        ));
        state.combat = Some(combat);

        // Effect-block: no blocker assigned, only the flag set.
        assert!(mark_attacker_blocked(&mut state, effect_blocked));
        assert!(
            is_source_blocked(&state, effect_blocked),
            "an effect-blocked attacker (no assignments) must read as blocked (CR 509.1h)"
        );

        // Reach-guard: a normally place_blocking-blocked attacker also reads true,
        // proving the assertion above is not vacuous.
        assert!(place_blocking(
            &mut state,
            blocker,
            normally_blocked,
            &mut Vec::new()
        ));
        assert!(is_source_blocked(&state, normally_blocked));
    }

    // ── Ood Sphere: "can't become tapped" (StaticMode::CantTap) enforcement ──

    /// Build a battlefield creature carrying a printed `CantTap` static and run a
    /// layers pass so `static_mode_presence` + `static_definitions` reflect it.
    fn creature_with_cant_tap(state: &mut crate::types::game_state::GameState) -> ObjectId {
        use crate::types::statics::StaticMode;
        let id = create_object(
            state,
            CardId(1),
            PlayerId(0),
            "Goaded Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.summoning_sick = false;
            let def = crate::types::ability::StaticDefinition::new(StaticMode::CantTap)
                .affected(crate::types::ability::TargetFilter::SelfRef);
            obj.static_definitions.push(def.clone());
            std::sync::Arc::make_mut(&mut obj.base_static_definitions).push(def);
        }
        crate::game::layers::evaluate_layers(state);
        id
    }

    #[test]
    fn object_cant_tap_reflects_printed_cant_tap_static() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let restricted = creature_with_cant_tap(&mut state);
        assert!(object_cant_tap(&state, restricted));

        // A plain creature (no CantTap) is never restricted.
        let plain = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Plain Bear".to_string(),
            Zone::Battlefield,
        );
        assert!(!object_cant_tap(&state, plain));
    }

    #[test]
    fn tap_permanent_for_cost_refuses_cant_tap_creature() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let restricted = creature_with_cant_tap(&mut state);
        let mut events = Vec::new();
        let result = tap_permanent_for_cost(&mut state, PlayerId(0), restricted, &mut events);
        assert!(
            result.is_err(),
            "a can't-become-tapped creature can't pay a tap cost"
        );
        assert!(
            !state.objects.get(&restricted).unwrap().tapped,
            "the creature must remain untapped after a refused cost tap"
        );
        assert!(
            events.is_empty(),
            "no PermanentTapped event on a refused tap"
        );
    }

    #[test]
    fn tap_permanent_for_cost_taps_unrestricted_creature() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let plain = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Plain Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&plain)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let mut events = Vec::new();
        assert!(tap_permanent_for_cost(&mut state, PlayerId(0), plain, &mut events).is_ok());
        assert!(state.objects.get(&plain).unwrap().tapped);
        assert_eq!(events.len(), 1, "unrestricted tap emits PermanentTapped");
    }

    #[test]
    fn effect_tap_is_a_no_op_on_cant_tap_creature() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let restricted = creature_with_cant_tap(&mut state);
        let mut events = Vec::new();
        // CR 701.26a: an effect can't tap the creature — process_one_tap no-ops.
        crate::game::effects::tap_untap::process_one_tap(
            &mut state,
            PlayerId(0),
            restricted,
            restricted,
            &mut events,
        )
        .unwrap();
        assert!(
            !state.objects.get(&restricted).unwrap().tapped,
            "an effect-driven tap must not tap a can't-become-tapped creature"
        );
    }

    #[test]
    fn tap_ability_activation_refused_but_untap_ability_allowed() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let restricted = creature_with_cant_tap(&mut state);
        let source = state.objects.get(&restricted).unwrap();
        // {T} cost → refused (would become tapped).
        assert!(
            check_summoning_sickness_for_cost(&state, source, &AbilityCost::Tap).is_err(),
            "a {{T}} ability of a can't-become-tapped creature can't be activated"
        );
        // {Q} untap cost → NOT gated by CantTap (that is CantUntap's domain).
        assert!(
            check_summoning_sickness_for_cost(&state, source, &AbilityCost::Untap).is_ok(),
            "a {{Q}} untap ability is unaffected by CantTap"
        );
    }

    // CR 508.1 + CR 508.2: "before attackers are declared" is a phase property,
    // independent of which player holds priority — so a NON-active player casting
    // an instant during the active player's pre-combat (Master Warcraft, Siren's
    // Call) is inside the window. Fails on revert of the phase-only fix (the old
    // `priority_seat == active_player` clause rejected the non-active seat).
    #[test]
    fn before_attackers_window_admits_non_active_caster() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let active = PlayerId(0);
        let non_active = PlayerId(1);
        let src = ObjectId(10);
        let restr = [CastingRestriction::BeforeAttackersDeclared];

        for phase in [Phase::PreCombatMain, Phase::BeginCombat] {
            state.active_player = active;
            state.phase = phase;
            // The non-active player holds priority to cast the instant — exactly
            // the state the old priority_seat clause wrongly rejected.
            state.priority_player = non_active;
            state.waiting_for = WaitingFor::Priority { player: non_active };

            assert!(
                check_casting_restrictions(&state, non_active, src, &restr).is_ok(),
                "non-active player must be inside the before-attackers window in {phase:?}"
            );
            // Reach-guard: the active player is also inside the window, so the
            // assertion above is not vacuously true.
            assert!(
                check_casting_restrictions(&state, active, src, &restr).is_ok(),
                "active player must also be inside the window in {phase:?}"
            );
        }
    }

    // CR 508.1/508.2: the window is strictly before the declare-attackers step;
    // it must be closed once attackers are (or could have been) declared.
    #[test]
    fn before_attackers_window_closes_at_and_after_declaration() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let p = PlayerId(0);
        let src = ObjectId(10);
        let restr = [CastingRestriction::BeforeAttackersDeclared];
        state.active_player = p;
        state.priority_player = p;
        state.waiting_for = WaitingFor::Priority { player: p };

        for phase in [
            Phase::DeclareAttackers,
            Phase::DeclareBlockers,
            Phase::PostCombatMain,
        ] {
            state.phase = phase;
            assert!(
                check_casting_restrictions(&state, p, src, &restr).is_err(),
                "the window must be closed in {phase:?} (attackers already declared)"
            );
        }
        // Reach-guard: open before declaration.
        state.phase = Phase::BeginCombat;
        assert!(check_casting_restrictions(&state, p, src, &restr).is_ok());
    }

    // CR 509.1 + CR 510.1 + CR 511.1: "cast only during combat after blockers are
    // declared" opens once the declare-blockers turn-based action has placed
    // blockers and stays open through combat damage and end of combat — the exact
    // complement of the BeforeBlockersDeclared window. Drives the real CR 601.3
    // enforcement (`check_casting_restrictions`), not just parser shape: the spell
    // must be REJECTED before blockers are declared (Begin Combat / Declare
    // Attackers, and outside combat) and ALLOWED from the declare-blockers step
    // onward. Backs Aleatory, Chaotic Strike, Curtain of Light, Flash Foliage.
    #[test]
    fn after_blockers_declared_window_rejects_pre_blockers_and_admits_post_blockers() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let p = PlayerId(0);
        let src = ObjectId(10);
        state.active_player = p;
        state.priority_player = p;
        state.waiting_for = WaitingFor::Priority { player: p };

        // The lone new restriction: closed before blockers are declared (and
        // outside combat entirely), open from the declare-blockers step onward.
        let after = [CastingRestriction::AfterBlockersDeclared];
        for phase in [
            Phase::PreCombatMain,
            Phase::BeginCombat,
            Phase::DeclareAttackers,
        ] {
            state.phase = phase;
            assert!(
                check_casting_restrictions(&state, p, src, &after).is_err(),
                "the after-blockers window must be closed in {phase:?} (blockers not yet declared)"
            );
        }
        for phase in [
            Phase::DeclareBlockers,
            Phase::CombatDamage,
            Phase::EndCombat,
        ] {
            state.phase = phase;
            assert!(
                check_casting_restrictions(&state, p, src, &after).is_ok(),
                "the after-blockers window must be open in {phase:?} (blockers declared)"
            );
        }

        // The full restriction set the parser emits for these cards
        // (`DuringCombat` AND `AfterBlockersDeclared`): the effective legal window
        // is exactly the declare-blockers, combat-damage, and end-of-combat steps.
        let combined = [
            CastingRestriction::DuringCombat,
            CastingRestriction::AfterBlockersDeclared,
        ];
        for (phase, allowed) in [
            (Phase::PreCombatMain, false),
            (Phase::BeginCombat, false),
            (Phase::DeclareAttackers, false),
            (Phase::DeclareBlockers, true),
            (Phase::CombatDamage, true),
            (Phase::EndCombat, true),
            (Phase::PostCombatMain, false),
        ] {
            state.phase = phase;
            assert_eq!(
                check_casting_restrictions(&state, p, src, &combined).is_ok(),
                allowed,
                "combined DuringCombat+AfterBlockersDeclared legality wrong in {phase:?}"
            );
        }
    }

    // Non-regression: `[DuringYourTurn, BeforeAttackersDeclared]` cards (King's
    // Assassin and the Portal Three Kingdoms tap-ability cycle) must stay pinned
    // to the active player. Widening the before-attackers window to phase-only
    // must NOT let a non-active player activate them — DuringYourTurn (AND-composed)
    // still gates, across the whole widened window (both PreCombatMain and BeginCombat).
    #[test]
    fn during_your_turn_before_attackers_stays_active_player_gated() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let controller = PlayerId(0);
        let opponent = PlayerId(1);
        let src = ObjectId(10);
        let restr = [
            ActivationRestriction::DuringYourTurn,
            ActivationRestriction::BeforeAttackersDeclared,
        ];

        for phase in [Phase::PreCombatMain, Phase::BeginCombat] {
            // Controller's OWN turn: legal.
            state.active_player = controller;
            state.phase = phase;
            state.priority_player = controller;
            state.waiting_for = WaitingFor::Priority { player: controller };
            assert!(
                check_activation_restrictions(&state, controller, src, 0, &restr).is_ok(),
                "own turn {phase:?} must be legal"
            );
            // Opponent's turn: illegal (DuringYourTurn fails) — proves phase-only
            // did not widen these cards to opponents' turns.
            state.active_player = opponent;
            assert!(
                check_activation_restrictions(&state, controller, src, 0, &restr).is_err(),
                "opponent's turn {phase:?} must be illegal (DuringYourTurn gate)"
            );
        }
    }

    #[test]
    fn parsed_combat_window_activation_gates_reach_production_enforcement() {
        let check_window = |oracle: &str,
                            expected: &[ActivationRestriction],
                            legal_phase: Phase,
                            illegal_phase: Phase| {
            let parsed = crate::parser::oracle::parse_oracle_text(
                oracle,
                "Combat Window Test",
                &[],
                &["Artifact".to_string()],
                &[],
            );
            let restrictions = &parsed.abilities[0].activation_restrictions;
            assert_eq!(
                restrictions, expected,
                "parser must expose the enforced gate"
            );

            let mut state = crate::types::game_state::GameState::new_two_player(42);
            let player = PlayerId(0);
            state.active_player = player;
            state.priority_player = player;
            state.waiting_for = WaitingFor::Priority { player };

            state.phase = legal_phase;
            assert!(
                check_activation_restrictions(&state, player, ObjectId(10), 0, restrictions)
                    .is_ok(),
                "activation must be legal in {legal_phase:?}"
            );

            state.phase = illegal_phase;
            assert!(
                check_activation_restrictions(&state, player, ObjectId(10), 0, restrictions)
                    .is_err(),
                "activation must be illegal in {illegal_phase:?}"
            );
        };

        check_window(
            "{T}: Draw a card. Activate only before attackers are declared.",
            &[ActivationRestriction::BeforeAttackersDeclared],
            Phase::BeginCombat,
            Phase::DeclareAttackers,
        );
        check_window(
            "{T}: Draw a card. Activate only before combat damage has been dealt.",
            &[ActivationRestriction::BeforeCombatDamage],
            Phase::DeclareBlockers,
            Phase::CombatDamage,
        );
        check_window(
            "{T}: Draw a card. Activate only during combat before combat damage has been dealt.",
            &[
                ActivationRestriction::DuringCombat,
                ActivationRestriction::BeforeCombatDamage,
            ],
            Phase::DeclareBlockers,
            Phase::CombatDamage,
        );
    }

    /// T23 — the ANTI-DRIFT BINDER for [`ledger_filter_is_evaluable`]'s allow-list.
    /// Each supported predicate must have a matching entry snapshot and pass the guard.
    #[test]
    fn ledger_guard_agrees_with_matcher() {
        let player = PlayerId(0);
        let source_id = ObjectId(99);
        let record = BattlefieldEntryRecord {
            token_status: Some(EntryTokenStatus::Nontoken),
            object_id: ObjectId(10),
            name: "Bbfu10 Binder Entrant".to_string(),
            core_types: vec![CoreType::Creature],
            subtypes: vec![],
            supertypes: vec![Supertype::Legendary],
            colors: vec![ManaColor::Green],
            keywords: vec![Keyword::Flying],
            controller: player,
            face_state: crate::types::game_state::FaceState::FaceUp,
        };
        let typed = |properties: Vec<FilterProp>, controller: Option<ControllerRef>| {
            TargetFilter::Typed(crate::types::ability::TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                controller,
                properties,
            })
        };

        // ALLOWED — the guard says yes AND the matcher really answers yes.
        for prop in [
            FilterProp::HasColor {
                color: ManaColor::Green,
            },
            FilterProp::InZone {
                zone: Zone::Battlefield,
            },
            FilterProp::WithKeyword {
                value: Keyword::Flying,
            },
            FilterProp::Another,
        ] {
            let filter = typed(vec![prop.clone()], None);
            assert!(
                ledger_filter_is_evaluable(&filter),
                "{prop:?} is answered by the matcher, so the allow-list must name it"
            );
            assert!(
                battlefield_entry_matches_filter(&record, &filter, player, &[], Some(source_id)),
                "{prop:?} must MATCH this record — otherwise the allow-list claims an \
                 evaluability the matcher does not have"
            );
        }

        // FaceDown — test with a face-down record.
        let face_down_record = BattlefieldEntryRecord {
            token_status: Some(EntryTokenStatus::Nontoken),
            object_id: ObjectId(11),
            name: "Face Down Creature".to_string(),
            core_types: vec![CoreType::Creature],
            subtypes: vec![],
            supertypes: vec![],
            colors: vec![],
            keywords: vec![],
            controller: player,
            face_state: crate::types::game_state::FaceState::FaceDown,
        };
        let face_down_filter = typed(vec![FilterProp::FaceDown], None);
        assert!(ledger_filter_is_evaluable(&face_down_filter));
        assert!(
            battlefield_entry_matches_filter(
                &face_down_record,
                &face_down_filter,
                player,
                &[],
                Some(source_id)
            ),
            "FaceDown must MATCH a face-down record"
        );
        // FaceDown should NOT match a face-up record.
        assert!(
            !battlefield_entry_matches_filter(
                &record,
                &face_down_filter,
                player,
                &[],
                Some(source_id)
            ),
            "FaceDown must NOT match a face-up record"
        );

        for (prop, expected_status) in [
            (FilterProp::Token, EntryTokenStatus::Token),
            (FilterProp::NonToken, EntryTokenStatus::Nontoken),
        ] {
            let filter = typed(vec![prop], None);
            assert!(ledger_filter_is_evaluable(&filter));
            for status in [
                Some(EntryTokenStatus::Token),
                Some(EntryTokenStatus::Nontoken),
                None,
            ] {
                let snapshot = BattlefieldEntryRecord {
                    token_status: status,
                    ..record.clone()
                };
                assert_eq!(
                    battlefield_entry_matches_filter(
                        &snapshot,
                        &filter,
                        player,
                        &[],
                        Some(source_id)
                    ),
                    status == Some(expected_status),
                    "{filter:?} against {status:?}"
                );
                assert_eq!(snapshot.clone(), snapshot);
                let mut serialized = serde_json::to_value(&snapshot).unwrap();
                if status.is_none() {
                    assert_eq!(
                        serialized.as_object_mut().unwrap().remove("token_status"),
                        Some(serde_json::Value::Null)
                    );
                }
                let decoded: BattlefieldEntryRecord = serde_json::from_value(serialized).unwrap();
                assert_eq!(decoded, snapshot);
            }
        }

        let bare = typed(vec![], None);
        let green = typed(
            vec![FilterProp::HasColor {
                color: ManaColor::Green,
            }],
            None,
        );
        let tapped = typed(vec![FilterProp::Tapped], None);
        let legendary = typed(
            vec![FilterProp::HasSupertype {
                value: Supertype::Legendary,
            }],
            None,
        );
        for unsupported in [&tapped, &legendary] {
            assert!(!ledger_filter_is_evaluable(unsupported));
            assert!(!battlefield_entry_matches_filter(
                &record,
                unsupported,
                player,
                &[],
                Some(source_id)
            ));
        }
        assert!(ledger_filter_is_evaluable(&TargetFilter::Any));
        assert!(ledger_filter_is_evaluable(&TargetFilter::Or {
            filters: vec![bare.clone(), green]
        }));
        assert!(!ledger_filter_is_evaluable(&TargetFilter::Or {
            filters: vec![bare.clone(), tapped.clone()]
        }));
        assert!(!ledger_filter_is_evaluable(&TargetFilter::And {
            filters: vec![bare.clone(), tapped]
        }));
        // CR 608.2i: `Not` is anti-monotone and stays fail-closed at the matcher.
        assert!(!ledger_filter_is_evaluable(&TargetFilter::Not {
            filter: Box::new(bare)
        }));

        // Controller: `entry_controller_matches` answers exactly You / Opponent.
        assert!(ledger_filter_is_evaluable(&typed(
            vec![],
            Some(ControllerRef::You)
        )));
        assert!(ledger_filter_is_evaluable(&typed(
            vec![],
            Some(ControllerRef::Opponent)
        )));
    }
}

#[cfg(test)]
mod dandan_read_sweep_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::ParsedCondition;
    use crate::types::card_type::CoreType;
    use crate::types::format::FormatConfig;
    use crate::types::game_state::GameState;
    use crate::types::identifiers::CardId;
    use crate::types::zones::Zone;

    const P0: PlayerId = PlayerId(0);
    const P1: PlayerId = PlayerId(1);

    fn holds(state: &GameState, seat: PlayerId, condition: ParsedCondition) -> bool {
        evaluate_condition(state, seat, ObjectId(0), &condition)
    }

    fn put(state: &mut GameState, id: u64, owner: PlayerId, zone: Zone, core: CoreType) {
        let object = create_object(state, CardId(id), owner, format!("Card {id}"), zone);
        state
            .objects
            .get_mut(&object)
            .unwrap()
            .card_types
            .core_types
            .push(core);
    }

    /// CR 400.1 + CR 404.1: "N or more cards (of M types) in your graveyard or
    /// library" reads the shared pile for either seat of a shared-pile format.
    #[test]
    fn zone_count_conditions_read_the_shared_pile() {
        let mut state = GameState::new(FormatConfig::dandan(), 2, 1);
        put(&mut state, 1, P1, Zone::Graveyard, CoreType::Creature);
        put(&mut state, 2, P0, Zone::Graveyard, CoreType::Instant);
        put(&mut state, 3, P1, Zone::Graveyard, CoreType::Land);
        put(&mut state, 4, P1, Zone::Library, CoreType::Land);
        put(&mut state, 5, P1, Zone::Library, CoreType::Land);

        for seat in [P0, P1] {
            let zone = |zone, count| ParsedCondition::ZoneCardCountAtLeast { zone, count };
            assert!(holds(&state, seat, zone(Zone::Graveyard, 3)), "{seat:?}");
            assert!(!holds(&state, seat, zone(Zone::Graveyard, 4)), "{seat:?}");
            assert!(holds(&state, seat, zone(Zone::Library, 2)), "{seat:?}");
            assert!(!holds(&state, seat, zone(Zone::Library, 3)), "{seat:?}");
            let types = |count| ParsedCondition::ZoneCardTypeCountAtLeast {
                zone: Zone::Graveyard,
                count,
            };
            assert!(holds(&state, seat, types(3)), "{seat:?}");
            assert!(!holds(&state, seat, types(4)), "{seat:?}");
            assert!(
                holds(
                    &state,
                    seat,
                    ParsedCondition::ZoneCoreTypeCardCountAtLeast {
                        zone: Zone::Graveyard,
                        core_type: CoreType::Land,
                        count: 1,
                    }
                ),
                "{seat:?}"
            );
        }
    }

    #[test]
    fn zone_count_conditions_in_a_per_seat_format_read_the_seats_own_zone() {
        let mut state = GameState::new_two_player(1);
        put(&mut state, 1, P1, Zone::Graveyard, CoreType::Creature);
        let one = ParsedCondition::ZoneCardCountAtLeast {
            zone: Zone::Graveyard,
            count: 1,
        };

        assert!(holds(&state, P1, one.clone()));
        assert!(!holds(&state, P0, one));
    }

    fn tapped_creature_for_untap_cost(state: &mut crate::types::game_state::GameState) -> ObjectId {
        let id = create_object(
            state,
            CardId(9_901),
            PlayerId(0),
            "Cost Creature".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.tapped = true;
        id
    }

    #[test]
    fn untap_permanent_for_cost_untaps_plain_creature() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let id = tapped_creature_for_untap_cost(&mut state);
        let mut events = Vec::new();
        untap_permanent_for_cost(&mut state, id, &mut events).expect("plain untap succeeds");
        assert!(!state.objects[&id].tapped);
        assert!(events.iter().any(
            |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == id)
        ));
    }

    #[test]
    fn untap_permanent_for_cost_removes_one_stun_counter_and_stays_tapped() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let id = tapped_creature_for_untap_cost(&mut state);
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Stun, 2);
        let mut events = Vec::new();
        untap_permanent_for_cost(&mut state, id, &mut events).expect("stun replacement pays");
        assert!(
            state.objects[&id].tapped,
            "CR 122.1d keeps the permanent tapped"
        );
        assert_eq!(
            state.objects[&id]
                .counters(Reader::Outside)
                .get(&CounterType::Stun)
                .copied(),
            Some(1),
            "exactly one stun counter was removed"
        );
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::CounterRemoved {
                object_id,
                counter_type: CounterType::Stun,
                count: 1,
                ..
            } if *object_id == id
        )));
        assert!(!events.iter().any(
            |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == id)
        ));
    }

    #[test]
    fn untap_permanent_for_cost_rejects_prevented_untap() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);
        let host = tapped_creature_for_untap_cost(&mut state);
        let parsed = crate::parser::parse_oracle_text(
            "Enchant creature\nWhen this Aura enters, tap enchanted creature.\nEnchanted creature can't become untapped and can't have counters put on it.",
            "Blossombind",
            &[],
            &["Enchantment".to_string()],
            &["Aura".to_string()],
        );
        assert!(parsed
            .replacements
            .iter()
            .any(|def| def.event == crate::types::replacements::ReplacementEvent::Untap));
        let aura = create_object(
            &mut state,
            CardId(9_902),
            PlayerId(0),
            "Blossombind".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&aura).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.card_types.subtypes.push("Aura".to_string());
            obj.replacement_definitions = parsed.replacements.clone().into();
            obj.attached_to = Some(host.into());
        }
        state.objects.get_mut(&host).unwrap().attachments.push(aura);
        crate::game::layers::flush_layers(&mut state);
        let mut events = Vec::new();
        let upper = untap_permanent_for_cost(&mut state, host, &mut events);
        assert!(upper.is_err(), "CR 614.17b rejects a prevented untap cost");
        assert!(
            state.objects[&host].tapped,
            "the prevented permanent stays tapped"
        );
        assert!(
            events.is_empty(),
            "a rejected cost mutates and emits nothing"
        );
    }
}

#[cfg(test)]
mod migrate_legacy_activation_budgets_tests {
    use super::*;
    use crate::game::game_object::GameObject;
    use crate::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, ActivatedAbilityGrant, Effect, QuantityExpr,
        TargetFilter,
    };
    use crate::types::game_state::{AbilityUsageKey, GameState};
    use crate::types::identifiers::{CardId, ObjectId, ObjectIncarnationRef};
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;
    use std::sync::Arc;

    /// A legacy (pre-grant-identity) activation budget entry keys the grant's
    /// body fingerprint with no `@transient_id:mod_index` suffix. After layers
    /// re-stamp the grant, migration must move the count onto the live grant
    /// key (CR 602.5c + CR 113.2c).
    #[test]
    fn legacy_activation_budget_is_rekeyed_to_its_live_grant() {
        let mut state = GameState::new_two_player(42);
        let source = ObjectId(3);
        let player = PlayerId(0);
        let recipient = ObjectIncarnationRef::of(source, 0);

        let mut def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        def.cost = Some(AbilityCost::Tap);
        def.activation_restrictions = vec![ActivationRestriction::OnlyOnceEachTurn];
        def.description = Some("Draw a card.".to_string());
        def.activated_ability_grant = Some(ActivatedAbilityGrant {
            transient_id: 9,
            mod_index: 0,
            recipient,
            beneficiary: player,
        });

        let mut obj = GameObject::new(
            source,
            CardId(0),
            player,
            "Test Bear".to_string(),
            Zone::Battlefield,
        );
        obj.abilities = Arc::new(vec![def.clone()]);
        state.objects.insert(source, obj);

        let body = ability_text_fingerprint(&def);
        let legacy_key = AbilityUsageKey {
            source,
            provenance: None,
            description: Some("Draw a card.".to_string()),
            fingerprint: body.clone(),
            grant_chain: Vec::new(),
        };
        state
            .activated_abilities_this_turn
            .insert(legacy_key.clone(), 1);

        migrate_legacy_activation_budgets(&mut state, &SavedGrantStamps::default())
            .expect("legacy budget migrates");

        let live_key = ability_usage_key_for_definition(source, &def);
        assert_eq!(
            state.activated_abilities_this_turn.get(&live_key),
            Some(&1),
            "the legacy count moves onto the live grant key"
        );
        assert!(
            !state
                .activated_abilities_this_turn
                .contains_key(&legacy_key),
            "the legacy key is replaced"
        );
    }

    /// An ability with no activation limit has nothing to preserve, so a
    /// shared identity-less tally never refuses the save (Birds of Paradise
    /// under Song of Freyalise).
    #[test]
    fn unrestricted_shared_tally_is_left_unchanged() {
        let mut state = GameState::new_two_player(42);
        let source = ObjectId(3);
        let player = PlayerId(0);
        let printed = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        let mut granted = printed.clone();
        granted.activated_ability_grant = Some(ActivatedAbilityGrant {
            transient_id: 9,
            mod_index: 0,
            recipient: ObjectIncarnationRef::of(source, 0),
            beneficiary: player,
        });
        let mut obj = GameObject::new(
            source,
            CardId(0),
            player,
            "Test Bear".to_string(),
            Zone::Battlefield,
        );
        obj.abilities = Arc::new(vec![printed.clone(), granted]);
        state.objects.insert(source, obj);
        let key = ability_usage_key_for_definition(source, &printed);
        state.activated_abilities_this_turn.insert(key.clone(), 1);

        migrate_legacy_activation_budgets(&mut state, &SavedGrantStamps::default())
            .expect("an unrestricted tally never refuses the save");
        assert_eq!(state.activated_abilities_this_turn.get(&key), Some(&1));
    }

    /// A legacy budget whose body names no live grant (a printed ability, or a
    /// grant whose recipient left play) is left under its original key.
    #[test]
    fn legacy_activation_budget_without_a_live_grant_is_left_unchanged() {
        let mut state = GameState::new_two_player(42);
        let source = ObjectId(3);
        let player = PlayerId(0);
        let mut printed = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        printed.cost = Some(AbilityCost::Tap);
        printed.activation_restrictions = vec![ActivationRestriction::OnlyOnceEachTurn];
        printed.description = Some("Draw a card.".to_string());
        let mut obj = GameObject::new(
            source,
            CardId(0),
            player,
            "Printed Bear".to_string(),
            Zone::Battlefield,
        );
        obj.abilities = Arc::new(vec![printed.clone()]);
        state.objects.insert(source, obj);

        let legacy_key = ability_usage_key_for_definition(source, &printed);
        state
            .activated_abilities_this_turn
            .insert(legacy_key.clone(), 2);

        migrate_legacy_activation_budgets(&mut state, &SavedGrantStamps::default())
            .expect("no-op migrates cleanly");

        assert_eq!(
            state.activated_abilities_this_turn.get(&legacy_key),
            Some(&2),
            "a legacy budget for a printed ability stays under its key"
        );
    }

    /// CR 602.5c + CR 113.2c: when two live resolved grants share the same
    /// legacy body on a permanent, migration cannot know which grant spent the
    /// legacy budget and must refuse the save.
    #[test]
    fn legacy_activation_budget_refused_when_multiple_live_grants_match() {
        let mut state = GameState::new_two_player(42);
        let source = ObjectId(3);
        let player = PlayerId(0);
        let recipient = ObjectIncarnationRef::of(source, 0);

        let make_grant = |transient_id: u64| {
            let mut def = AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            );
            def.cost = Some(AbilityCost::Tap);
            def.activation_restrictions = vec![ActivationRestriction::OnlyOnceEachTurn];
            def.description = Some("Draw a card.".to_string());
            def.activated_ability_grant = Some(ActivatedAbilityGrant {
                transient_id,
                mod_index: 0,
                recipient,
                beneficiary: player,
            });
            def
        };

        let def_a = make_grant(9);
        let def_b = make_grant(10);
        let mut obj = GameObject::new(
            source,
            CardId(0),
            player,
            "Test Bear".to_string(),
            Zone::Battlefield,
        );
        obj.abilities = Arc::new(vec![def_a.clone(), def_b]);
        state.objects.insert(source, obj);

        let legacy_key = AbilityUsageKey {
            source,
            provenance: None,
            description: Some("Draw a card.".to_string()),
            fingerprint: ability_text_fingerprint(&def_a),
            grant_chain: Vec::new(),
        };
        state.activated_abilities_this_turn.insert(legacy_key, 1);

        let err = migrate_legacy_activation_budgets(&mut state, &SavedGrantStamps::default())
            .expect_err("ambiguous dual-grant legacy budget must be refused");
        assert_eq!(
            err,
            crate::types::game_state::PersistedRestoreError::AmbiguousLegacyActivationBudget {
                object_id: source,
            }
        );
    }

    /// CR 602.5c + CR 113.2c: a legacy budget is also ambiguous when a printed
    /// ability and a resolved grant on the same permanent share identical
    /// legacy keys.
    #[test]
    fn legacy_activation_budget_refused_when_printed_and_grant_both_match() {
        let mut state = GameState::new_two_player(42);
        let source = ObjectId(3);
        let player = PlayerId(0);
        let recipient = ObjectIncarnationRef::of(source, 0);

        let mut printed = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        printed.cost = Some(AbilityCost::Tap);
        printed.activation_restrictions = vec![ActivationRestriction::OnlyOnceEachTurn];
        printed.description = Some("Draw a card.".to_string());

        let mut granted = printed.clone();
        granted.activated_ability_grant = Some(ActivatedAbilityGrant {
            transient_id: 9,
            mod_index: 0,
            recipient,
            beneficiary: player,
        });

        let mut obj = GameObject::new(
            source,
            CardId(0),
            player,
            "Test Bear".to_string(),
            Zone::Battlefield,
        );
        obj.abilities = Arc::new(vec![printed.clone(), granted]);
        state.objects.insert(source, obj);

        let legacy_key = ability_usage_key_for_definition(source, &printed);
        state.activated_abilities_this_turn.insert(legacy_key, 1);

        let err = migrate_legacy_activation_budgets(&mut state, &SavedGrantStamps::default())
            .expect_err("printed + grant sharing one legacy key must be refused");
        assert_eq!(
            err,
            crate::types::game_state::PersistedRestoreError::AmbiguousLegacyActivationBudget {
                object_id: source,
            }
        );
    }
}

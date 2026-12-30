use crate::game::object_reads::Reader;
use std::collections::HashMap;
use std::sync::LazyLock;

use crate::game::arithmetic::{i64_to_u32_saturating, u32_to_i32_saturating};
use crate::game::combat::AttackTarget;
use crate::game::filter::{matches_target_filter, FilterContext};
use crate::game::functioning_abilities::{
    battlefield_active_statics, game_active_statics, game_functioning_statics, static_kind_present,
};
use crate::game::game_object::GameObject;
use crate::game::layers::{evaluate_condition, evaluate_condition_with_context, ConditionContext};
use crate::types::ability::{
    CombatDamageScope, ContinuousModification, ControllerRef, CostCategory, ManaSpendPermission,
    StaticCondition, StaticDefinition, TargetFilter, TypedFilter,
};
use crate::types::game_state::{GameState, TransientContinuousEffect, TriggerSourceContext};
use crate::types::identifiers::ObjectId;
use crate::types::keywords::Keyword;
use crate::types::player::PlayerId;
use crate::types::statics::{
    CombatAloneAction, CombatAloneRequirement, CostPaymentProhibition, CrewAction,
    CrewContributionKind, DefendingPlayerAnchorPolarity, ProhibitionScope, RuleModExemptionAction,
    StaticMode, StaticModeKind,
};
use crate::types::zones::Zone;

/// Handler function type for static ability modes.
/// Receives the `StaticMode` variant the handler was registered under.
pub type StaticAbilityHandler =
    fn(state: &GameState, mode: &StaticMode, source_id: ObjectId) -> Vec<StaticEffect>;

/// Describes what a static ability does (returned by handlers).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StaticEffect {
    /// Continuous effect -- evaluated through layers.rs, details in typed modifications.
    Continuous,
    /// Rule modification -- checked at specific game points.
    RuleModification { mode: String },
}

/// Context for checking if a static ability applies to a given scenario.
#[derive(Debug, Clone, Default)]
pub struct StaticCheckContext {
    pub source_id: Option<ObjectId>,
    pub target_id: Option<ObjectId>,
    pub player_id: Option<PlayerId>,
    pub card_name: Option<String>,
    /// CR 508.1c: When checking scoped `CantAttack` statics (`attack_defended`),
    /// the declared attack target for the creature in `target_id`.
    pub attack_target: Option<AttackTarget>,
}

/// Process-wide cached static-ability registry.
///
/// Mirrors [`crate::game::trigger_matchers::trigger_registry`]: the registry
/// is a pure constant (`StaticMode` → fn-pointer), so it is built once.
/// `unimplemented_mechanics` consults it per battlefield object per `apply()`;
/// rebuilding it per call was a display-derivation hot-path cost.
static STATIC_REGISTRY: LazyLock<HashMap<StaticMode, StaticAbilityHandler>> =
    LazyLock::new(build_static_registry);

/// Cached accessor for the static-ability registry. Built once on first use.
pub fn static_registry() -> &'static HashMap<StaticMode, StaticAbilityHandler> {
    &STATIC_REGISTRY
}

/// CR 604.1: Static ability registry — maps StaticMode keys to handlers.
pub fn build_static_registry() -> HashMap<StaticMode, StaticAbilityHandler> {
    let mut registry: HashMap<StaticMode, StaticAbilityHandler> = HashMap::new();

    // Core continuous mode (evaluated through layers)
    registry.insert(StaticMode::Continuous, handle_continuous);

    // Core rule-modification handlers with real logic
    registry.insert(StaticMode::CantAttack, handle_rule_mod);
    registry.insert(StaticMode::CantBlock, handle_rule_mod);
    registry.insert(StaticMode::CantAttackOrBlock, handle_rule_mod);
    // CR 508.1c: The directional attack restriction is a passive rule-modifying
    // marker; enforcement lives in `combat.rs`'s attacker-declaration gate.
    registry.insert(StaticMode::AttackOnlyNeighbor, handle_rule_mod);
    // CR 702.18a / CR 702.11b / CR 109.5: CantBeTargeted is a data-carrying variant (`who`)
    // — runtime enforcement is in targeting.rs::is_valid_target(). Coverage support is via is_data_carrying_static().
    //
    // Note: CantBeCast is a data-carrying variant — runtime enforcement is in
    // casting.rs::is_blocked_by_cant_be_cast(). Coverage support is via is_data_carrying_static().
    //
    // CR 602.5 + CR 603.2a: CantBeActivated is a data-carrying variant (`who` + `source_filter`)
    // — runtime enforcement is in casting.rs::is_blocked_by_cant_be_activated() via
    // can_activate_ability_now(). Coverage support is via is_data_carrying_static().
    // Per CR 603.2a, activation-prohibition effects do NOT affect triggered abilities —
    // see SuppressTriggers for the triggered-ability side of the prohibition family.
    //
    // CR 701.23 + CR 609.3: CantSearchLibrary is a data-carrying variant — runtime
    // enforcement is in effects/search_library.rs::resolve(). Coverage support is via
    // is_data_carrying_static().
    //
    // CR 603.2 + CR 609.3: CantCauseSacrificeOrExile is a data-carrying variant —
    // runtime enforcement is in effects/sacrifice.rs and effects/change_zone.rs via
    // triggered_cause_sacrifice_or_exile_muzzled(). Coverage support is via
    // is_data_carrying_static().
    //
    // CR 701.9a + CR 701.21a + CR 609.3: CantCauseForcedAction is a data-carrying
    // variant — runtime enforcement is in effects/sacrifice.rs and effects/discard.rs
    // via forced_action_muzzled(). Coverage support is via is_data_carrying_static().
    //
    // CR 603.2g + CR 603.6a + CR 700.4: SuppressTriggers is a data-carrying variant —
    // runtime enforcement is in triggers.rs via event_is_suppressed_by_static_triggers().
    // Coverage support is via is_data_carrying_static(). Per CR 603.6d, static
    // "enters tapped" / "enters with counters" / "as X enters" effects are NOT
    // triggered and are unaffected by this variant.
    // CR 702.8a: CastWithFlash — card may be cast at instant speed.
    registry.insert(StaticMode::CastWithFlash, handle_rule_mod);
    // CR 601.2f: ModifyCost (Reduce/Raise modes) is a data-carrying variant — runtime checks are
    // in game/casting.rs::apply_battlefield_cost_modifiers(). Coverage support is via
    // is_data_carrying_static() in game/coverage.rs.
    // Note: ReduceAbilityCost runtime checks are in game/keywords.rs::apply_ability_cost_reduction().
    registry.insert(StaticMode::CantGainLife, handle_rule_mod);
    registry.insert(StaticMode::CantLoseLife, handle_rule_mod);
    registry.insert(StaticMode::UnspentManaLossCausesLifeLoss, handle_rule_mod);
    registry.insert(StaticMode::WinFirstCoinFlipSetEachTurn, handle_rule_mod);
    // CR 120.6 + CR 704.5g + CR 613.11: rule modification read at query time by
    // game/lethal_damage.rs::lethal_damage_basis.
    registry.insert(StaticMode::LethalDamageDeterminedByPower, handle_rule_mod);
    // CR 615.12: the replacement pipeline consults this rule modification live.
    for combat_scope in [
        None,
        Some(CombatDamageScope::CombatOnly),
        Some(CombatDamageScope::NoncombatOnly),
    ] {
        registry.insert(
            StaticMode::DamagePreventionDisabled { combat_scope },
            handle_rule_mod,
        );
    }
    registry.insert(StaticMode::MustAttack, handle_rule_mod);
    registry.insert(StaticMode::MustBlock, handle_rule_mod);
    // Note: CantDraw is a data-carrying variant — runtime enforcement is in
    // game/effects/draw.rs. Coverage support is via is_data_carrying_static().
    // Note: DrawFromBottom (CR 121.1/613.11) is a data-carrying variant — its
    // top-vs-bottom selection is enforced in
    // game/effects/draw.rs::select_cards_to_draw, which all four draw-delivery
    // paths consult. Coverage support is via is_data_carrying_static().
    // Note: DoubleTriggers (CR 603.2d) is a data-carrying variant — runtime
    // enforcement is in triggers.rs::apply_trigger_doubling. Coverage support
    // is via is_data_carrying_static().
    registry.insert(StaticMode::IgnoreHexproof, handle_rule_mod);
    registry.insert(
        StaticMode::ExtraBlockers { count: Some(1) },
        handle_rule_mod,
    );
    registry.insert(StaticMode::ExtraBlockers { count: None }, handle_rule_mod);

    // Note: GraveyardCastPermission and CastFromHandFree are data-carrying variants —
    // runtime enforcement is in casting.rs. Coverage support is via is_data_carrying_static().

    // CR 509.1b: CantBeBlocked — creature cannot be blocked.
    registry.insert(StaticMode::CantBeBlocked, handle_cant_be_blocked);
    // CR 509.1b: CantBeBlockedUnlessAllBlock — creature can't be blocked unless
    // all creatures defending player controls block it (Tromokratis). Runtime
    // enforcement is in combat.rs declare-blockers validation.
    registry.insert(StaticMode::CantBeBlockedUnlessAllBlock, handle_rule_mod);
    // CR 702.16: Protection prevents targeting, blocking, damage, and attachment.
    registry.insert(StaticMode::Protection, handle_protection);

    // Promoted static ability handlers -- Standard-relevant mechanics
    // CR 702.12: Indestructible — prevents destruction by lethal damage and destroy effects.
    registry.insert(StaticMode::Indestructible, handle_indestructible);
    // CR 113.6g: CantBeCountered — spell can't be countered by spells or abilities.
    registry.insert(StaticMode::CantBeCountered, handle_cant_be_countered);
    // CR 707.10: CantBeCopied — spell can't be copied by spells or abilities.
    // Runtime enforcement is in effects/copy_spell.rs via active_static_definitions.
    registry.insert(StaticMode::CantBeCopied, handle_cant_be_copied);
    registry.insert(StaticMode::CantBeDestroyed, handle_cant_be_destroyed);
    // CR 701.19c: CantBeRegenerated — a marked permanent's regeneration shields
    // are not applied the next time it would be destroyed. Passive rule
    // modification; runtime enforcement is in replacement.rs::destroy_applier via
    // object_has_active_cant_be_regenerated(). Registered as a rule-mod so coverage
    // marks the standalone "can't be regenerated" effect as supported.
    registry.insert(StaticMode::CantBeRegenerated, handle_rule_mod);
    // CR 701.32a + CR 904.9: "Schemes can't be set in motion" is a passive
    // rule-modifying marker; enforcement lives in `archenemy.rs`'s
    // set-in-motion gate. Registered as a rule-mod so coverage marks the
    // standalone prohibition as supported.
    registry.insert(StaticMode::CantSetSchemeInMotion, handle_rule_mod);
    // CR 702.34: FlashBack — allows casting from graveyard, exiled after resolution.
    registry.insert(StaticMode::FlashBack, handle_flashback);
    // CR 702.18: Shroud — permanent cannot be the target of spells or abilities.
    registry.insert(StaticMode::Shroud, handle_shroud);
    // CR 702.11: Hexproof — affected player/permanent cannot be the target of
    // spells or abilities an opponent controls. Player-scope grant (e.g.,
    // Crystal Barricade's "You have hexproof.") surfaces as a `RuleModification`
    // marker analogous to Shroud.
    registry.insert(StaticMode::Hexproof, handle_hexproof);
    // CR 702.20: Vigilance — attacking doesn't cause this creature to tap.
    registry.insert(StaticMode::Vigilance, handle_static_vigilance);
    // CR 702.111: Menace — can't be blocked except by two or more creatures.
    registry.insert(StaticMode::Menace, handle_static_menace);
    // CR 702.17: Reach — can block creatures with flying.
    registry.insert(StaticMode::Reach, handle_static_reach);
    // CR 702.9: Flying — can't be blocked except by creatures with flying or reach.
    registry.insert(StaticMode::Flying, handle_static_flying);
    // CR 702.19: Trample — excess combat damage is assigned to the defending player.
    registry.insert(StaticMode::Trample, handle_static_trample);
    // CR 702.2: Deathtouch — any amount of damage dealt is lethal.
    registry.insert(StaticMode::Deathtouch, handle_static_deathtouch);
    // CR 702.15: Lifelink — damage dealt also causes controller to gain that much life.
    registry.insert(StaticMode::Lifelink, handle_static_lifelink);
    registry.insert(StaticMode::CantTap, handle_rule_mod);
    registry.insert(StaticMode::CantUntap, handle_rule_mod);
    // CR 702.26a + CR 101.2: CantPhaseIn — a continuous restriction that
    // overrides the phase-in turn-based action. Runtime enforcement lives in
    // phasing.rs (untap-step TBA) and effects/phase_out.rs (explicit PhaseIn).
    registry.insert(StaticMode::CantPhaseIn, handle_rule_mod);
    // CR 509.1c: MustBeBlocked is now a parameterized, data-carrying variant
    // (`by: Option<TargetFilter>`) — it cannot be an exact HashMap key, so it is
    // NOT registry-keyed (mirrors CantBeBlockedBy). Coverage support is via
    // coverage::is_data_carrying_static; runtime enforcement is direct-match in
    // combat.rs declare-blockers validation.
    // CR 509.1c: MustBeBlockedByAll is now a parameterized, data-carrying variant
    // (`blockers: Option<TargetFilter>` — None = all creatures (Lure), Some =
    // only matching creatures (Talruum Piper flying, Marble Priest Walls)) — it
    // cannot be an exact HashMap key, so it is NOT registry-keyed (mirrors
    // MustBeBlocked). Coverage support is via coverage::is_data_carrying_static;
    // runtime enforcement is direct-match in combat.rs declare-blockers validation.
    // CR 701.15b: Goaded — this creature must attack and avoid the goading
    // player if able. Runtime enforcement lives in combat.rs.
    registry.insert(StaticMode::Goaded, handle_rule_mod);
    // CR 508.1d + CR 701.15b: MustAttackAwayFromSource — the goad requirement
    // pair without the designation (Kardur, Doomscourge; Maximum Carnage I).
    // Nullary, so it is registry-keyable (unlike the data-carrying
    // `MustAttackDefender`). Runtime enforcement lives in combat.rs. The registry
    // key is ALSO what keeps `coverage::unimplemented_mechanics` quiet for every
    // creature this grafts onto — it is load-bearing for the client, not
    // decoration.
    registry.insert(StaticMode::MustAttackAwayFromSource, handle_rule_mod);
    // CR 506.5 + CR 508.1c + CR 509.1b: CombatAlone — parameterized "alone"
    // restriction. Runtime enforcement lives in combat.rs.
    registry.insert(
        StaticMode::CombatAlone {
            action: CombatAloneAction::Attack,
            requirement: CombatAloneRequirement::NeedsCompanion,
        },
        handle_rule_mod,
    );
    registry.insert(
        StaticMode::CombatAlone {
            action: CombatAloneAction::Block,
            requirement: CombatAloneRequirement::NeedsCompanion,
        },
        handle_rule_mod,
    );
    registry.insert(
        StaticMode::CombatAlone {
            action: CombatAloneAction::Attack,
            requirement: CombatAloneRequirement::MustBeSole,
        },
        handle_rule_mod,
    );
    // CR 702.122d: CantCrew — creature can't be tapped to pay a crew cost.
    registry.insert(StaticMode::CantCrew, handle_rule_mod);
    registry.insert(
        StaticMode::MayLookAtTopOfLibrary {
            library: crate::types::ability::ControllerRef::You,
        },
        handle_rule_mod,
    );
    // CR 104.3b: CantLoseTheGame — player can't lose the game (Platinum Angel).
    // Runtime enforcement is in sba.rs::player_has_cant_lose().
    registry.insert(StaticMode::CantLoseTheGame, handle_rule_mod);
    // CR 104.2b: CantWinTheGame — a player can't win the game from effects
    // (Platinum Angel). Runtime enforcement is in effects/win_lose.rs::resolve_win
    // via player_has_cant_win(). Per CR 104.2a, the last-player-standing case
    // is not blocked by this static and is enforced by elimination::check_game_over.
    registry.insert(StaticMode::CantWinTheGame, handle_rule_mod);
    // CR 704.5j: RuleModExemption { action: LegendRule } — affected permanents
    // are excluded from the legend-rule SBA. Runtime enforcement is in
    // sba.rs::legend_rule_exempt() / check_legend_rule().
    registry.insert(
        StaticMode::RuleModExemption {
            action: RuleModExemptionAction::LegendRule,
        },
        handle_rule_mod,
    );
    // CR 704.5i: RuleModExemption { action: ZeroLoyalty } — affected
    // planeswalkers are excluded from the zero-loyalty SBA. Runtime enforcement
    // is in sba.rs::check_zero_loyalty().
    registry.insert(
        StaticMode::RuleModExemption {
            action: RuleModExemptionAction::ZeroLoyalty,
        },
        handle_rule_mod,
    );
    // CR 704.5a / CR 704.5b: RuleModExemption { action: ZeroLife } and
    // { action: EmptyLibraryDraw } — affected players skip that one loss.
    // Runtime enforcement is in sba.rs::player_survives_zero_life() and
    // sba.rs::collect_draw_from_empty_losers().
    registry.insert(
        StaticMode::RuleModExemption {
            action: RuleModExemptionAction::ZeroLife,
        },
        handle_rule_mod,
    );
    registry.insert(
        StaticMode::RuleModExemption {
            action: RuleModExemptionAction::EmptyLibraryDraw,
        },
        handle_rule_mod,
    );
    // CR 702.179e: Card-specific rule modification allowing speed to exceed 4.
    registry.insert(StaticMode::SpeedCanIncreaseBeyondFour, handle_rule_mod);
    // CR 609.4b: "You may spend mana as though it were mana of any color."
    // Runtime enforcement is in mana_payment.rs via
    // player_board_wide_mana_spend_permission(). The board-wide
    // (`spell_filter: None`) shape is registry-keyed here, once per concession;
    // the spell-filtered (`Some`) shape (Vizier of the Menagerie) carries an
    // unbounded `TargetFilter` value space, so it gets coverage support via
    // `coverage::is_data_carrying_static` instead (mirrors SkipStep / RevealHand).
    for concession in [
        crate::types::ability::ManaSpendPermission::AnyColor,
        crate::types::ability::ManaSpendPermission::AnyTypeOrColor,
    ] {
        registry.insert(
            StaticMode::SpendManaAsAnyColor {
                spell_filter: None,
                activation_source_filter: None,
                input_type: None,
                concession,
            },
            handle_rule_mod,
        );
    }
    // CR 107.4f: PayLifeAsColoredMana — "For each {C} in a cost, you may pay
    // 2 life rather than pay that mana" (K'rrik, Son of Yawgmoth). Data-carrying
    // (ManaColor); registered per concrete instance via
    // `register_data_carrying_static_handler` style — but the static-ability
    // scan in `player_life_payment_colors` reads `static_definitions` directly,
    // so this loop-style registration is the right shape for parser support.
    for color in crate::types::mana::ManaColor::ALL {
        registry.insert(StaticMode::PayLifeAsColoredMana { color }, handle_rule_mod);
    }
    // CR 702.3b: CanAttackWithDefender — allows creatures with defender to attack.
    // Runtime enforcement is in combat.rs::validate_attack().
    registry.insert(StaticMode::CanAttackWithDefender, handle_rule_mod);
    // CR 509.1b + CR 609.4 + CR 702.14c: IgnoreLandwalkForBlocking — global
    // rule-modification static observed inside is_landwalk_unblockable.
    // Registered per discriminant shape (the `None` instance plus the five
    // basic-subtype instances) to mirror the data-carrying static precedent
    // (e.g., ExtraBlockers { count: None } row).
    registry.insert(
        StaticMode::IgnoreLandwalkForBlocking { qualifier: None },
        handle_rule_mod,
    );
    for q in ["Plains", "Island", "Swamp", "Mountain", "Forest"] {
        registry.insert(
            StaticMode::IgnoreLandwalkForBlocking {
                qualifier: Some(q.to_string()),
            },
            handle_rule_mod,
        );
    }
    // CR 602.5a: CanActivateAbilitiesAsThoughHaste — bypasses the summoning-sickness
    // gate on a creature's {T}/{Q} activated abilities (Tyvar, Jubilant Brawler).
    // Runtime enforcement is in restrictions.rs::summoning_sick_for_tap_ability().
    registry.insert(
        StaticMode::CanActivateAbilitiesAsThoughHaste,
        handle_rule_mod,
    );
    // CR 509.1b + CR 609.4 + CR 702.28b: CanBlockShadow — per-source permission to
    // block shadow attackers despite not having shadow (Heartwood Dryad, Wall of
    // Diffusion). Runtime enforcement is in combat.rs via `can_block_shadow_attacker`,
    // consulted by both validate_blockers_for_player and can_block_pair.
    registry.insert(StaticMode::CanBlockShadow, handle_rule_mod);
    // CR 509.1a + CR 609.4: CanBlockWhileTapped — affected creatures can block
    // while tapped (Masako the Humorless). Runtime enforcement is in
    // combat.rs::tapped_status_bars_block.
    registry.insert(StaticMode::CanBlockWhileTapped, handle_rule_mod);
    // CR 510.1a: AssignNoCombatDamage — creature assigns no combat damage.
    // Runtime enforcement is in combat_damage.rs::combat_damage_amount().
    registry.insert(StaticMode::AssignNoCombatDamage, handle_rule_mod);
    // CR 502.3 + CR 113.6: UntapsDuringEachOtherPlayersUntapStep — the
    // controller's permanents untap during each other player's untap step
    // (Seedborn Muse; Teferi's emblem gated to opponents). Runtime enforcement
    // is in turns.rs::untap_permanents, which folds these grants into the
    // single CR 502.3 untap.
    registry.insert(
        StaticMode::UntapsDuringEachOtherPlayersUntapStep,
        handle_rule_mod,
    );
    // CR 504.1 + CR 113.6: DrawsDuringEachOtherPlayersDrawStep — draw during each
    // other player's draw step (Teferi, Who Slows the Sunset emblem, gated to
    // opponents). Runtime enforcement is in turns.rs::execute_draw, which queues
    // the granted draws after the active player's, in turn order (CR 121.2c).
    registry.insert(
        StaticMode::DrawsDuringEachOtherPlayersDrawStep,
        handle_rule_mod,
    );

    // CR 614.1d: Zone-based restriction handlers.
    // Enforcement happens in zones.rs (CantEnterBattlefieldFrom) and casting.rs (CantCastFrom),
    // not through the standard handler flow, but we register CantEnterBattlefieldFrom as
    // rule_mod so that `check_static_ability` queries work.
    registry.insert(StaticMode::CantEnterBattlefieldFrom, handle_rule_mod);
    // Note: CantCastFrom is a data-carrying variant (carries `who` + the prohibited-zone
    // list on `affected`) — parameterized, so no registry entry. Runtime enforcement is in
    // casting.rs::is_blocked_from_casting_from_zone(). Coverage support is via
    // is_data_carrying_static().
    // Note: CantCastDuring is a data-carrying variant — runtime enforcement will be in
    // casting.rs. Coverage support is via is_data_carrying_static().
    // Note: CantActivateDuring is a data-carrying variant — runtime enforcement is in
    // casting.rs::is_blocked_by_cant_activate_during(). Coverage support is via
    // is_data_carrying_static(). Like CantBeActivated, parameterized — no registry entry.
    // Note: PerTurnCastLimit is a data-carrying variant — runtime enforcement is in
    // casting.rs::is_blocked_by_per_turn_cast_limit(). Coverage support is via is_data_carrying_static().

    // Promoted Tier 3 statics -- parser-produced, rule-modification handlers
    // Note: BlockRestriction is data-carrying — runtime enforcement is in
    // combat.rs::can_block_pair via blocker-side static scan. Coverage support
    // is via is_data_carrying_static().
    // CR 402.2: NoMaximumHandSize — player has no maximum hand size.
    registry.insert(StaticMode::NoMaximumHandSize, handle_rule_mod);
    // CR 305.2: MayPlayAdditionalLand — player may play additional lands.
    registry.insert(StaticMode::MayPlayAdditionalLand, handle_rule_mod);
    // CR 502.3: MayChooseNotToUntap — player may choose not to untap a permanent.
    registry.insert(StaticMode::MayChooseNotToUntap, handle_rule_mod);
    // Note: AdditionalLandDrop is a data-carrying variant — runtime checks are in
    // additional_land_drops(). Coverage support is via is_data_carrying_static().
    // CR 114.3: EmblemStatic — fallback for unparseable emblem static text.
    registry.insert(StaticMode::EmblemStatic, handle_rule_mod);
    // CR 701.38d: GrantsExtraVote — "While voting, you may vote an additional time."
    // Runtime enforcement is in game/effects/vote.rs::votes_per_session_for(), which
    // scans active_static_definitions for votes_due(). No continuous-effect
    // plumbing needed; registered here so coverage marks the card as supported.
    registry.insert(StaticMode::GrantsExtraVote, handle_rule_mod);
    // CR 701.55c: GrantsExtraVillainousChoice — "If an opponent would face a
    // villainous choice, they face that choice an additional time." (The
    // Valeyard). Runtime enforcement is in
    // game/effects/choose_one_of.rs::villainous_extra_instances_for(), which
    // scans active_static_definitions when assembling the facing-player list. No
    // continuous-effect plumbing needed; registered here so coverage marks the
    // card as supported.
    registry.insert(StaticMode::GrantsExtraVillainousChoice, handle_rule_mod);

    // No generic `StaticMode::Other(...)` stubs are currently needed.
    //
    // Historical placeholder names (Devoid, Forecast, ETBReplacement,
    // DamageReduction, PreventDamage, DealtDamageInsteadExile,
    // AttackRestriction, MinBlockers, MaxBlockers, CantExistWithout,
    // LeavesPlay, ChangesZoneAll, ReduceCostEach, SetCost, AlternateCost)
    // were removed after audit confirmed zero parser emission and zero
    // runtime consumers. The real engine-level mechanics live in typed
    // variants or other subsystems:
    //   - Devoid / Forecast         → `Keyword` enum (CR 702.114 / 702.56)
    //   - ChangesZoneAll            → `TriggerMode::ChangesZoneAll`
    //   - PreventDamage             → `Effect::PreventDamage`
    //   - DamageReduction / cost-mod variants → typed `StaticMode` variants
    //     (`ModifyCost`, `DefilerCostReduction`, etc.)
    //   - ETBReplacement / LeavesPlay → `ReplacementDefinition`
    //     (ChangeZone / Moved events)
    //
    // If a new card introduces a static pattern that genuinely needs a
    // runtime-recognized-but-no-op placeholder, add it here and document
    // the reason.

    // CR 305.2, CR 306.7, CR 701.3, CR 701.19, CR 701.21, CR 701.24, CR 701.27,
    // CR 702.5, CR 702.6, CR 120.1, CR 120.2: Prohibition-family statics are
    // registered as rule-modifications; runtime enforcement lives in the relevant
    // game modules (sacrifice, attach, transform, regenerate, casting, shuffle,
    // deal_damage) via `object_has_static_other` / `player_has_static_other`.
    let prohibitions = [
        "CantBeSacrificed",
        "CantBeEnchanted",
        "CantBeEquipped",
        "CantBeAttached",
        "CantTransform",
        "CantRegenerate",
        "CantPlayLand",
        "CantShuffle",
        "CantDealDamage",
        "CantBeDealtDamage",
        // CR 306.7: Planeswalker redirection was removed from the rules.
        // The static is still registered for coverage so cards with legacy
        // "can't be redirected" Oracle text (if any survive) don't explode,
        // but no runtime enforcement is wired because there's nothing to block.
        "CantPlaneswalkerRedirect",
    ];
    for mode in &prohibitions {
        registry.insert(StaticMode::Other((*mode).into()), handle_rule_mod);
    }

    registry
}

pub(crate) fn prohibition_scope_matches_player(
    scope: &ProhibitionScope,
    player: PlayerId,
    source_id: ObjectId,
    state: &GameState,
) -> bool {
    let Some(source_obj) = state.objects.get(&source_id) else {
        return false;
    };
    prohibition_scope_matches_player_anchored(
        scope,
        player,
        source_obj,
        source_obj.controller,
        state,
    )
}

/// CR 109.5: [`prohibition_scope_matches_player`] with the static's controller
/// supplied explicitly. "You"/"your" in a static ability refers to that
/// ability's controller, which for a static granted onto another permanent
/// (`AddStaticMode`, anchored via `StaticDefinition::source_controller`) is the
/// granting source's controller, not the carrier's. `source_obj` is the object
/// that carries the static; it still answers the attachment-relative
/// `EnchantedCreatureController` scope.
pub fn prohibition_scope_matches_player_anchored(
    scope: &ProhibitionScope,
    player: PlayerId,
    source_obj: &crate::game::game_object::GameObject,
    static_controller: PlayerId,
    state: &GameState,
) -> bool {
    match scope {
        // CR 102.2 / CR 102.3: "each opponent" is team-aware. In a multiplayer team
        // game (e.g. Two-Headed Giant) a player's opponents are only players NOT on
        // their team, so a naive `player != source_obj.controller` inequality wrongly
        // treats a teammate as an opponent (barring them from casting). Route through
        // the team-aware authority; in a two-player / FFA `IndividualSeats` topology
        // `is_opponent` reduces to `!=`, so 2-player and free-for-all behavior is
        // byte-identical. Mirrors the affected-filter fix in `static_filter_matches`.
        ProhibitionScope::Opponents => {
            crate::game::players::is_opponent(state, static_controller, player)
        }
        ProhibitionScope::AllPlayers => true,
        ProhibitionScope::Controller => player == static_controller,
        // CR 303.4e: For an Aura attached to an object ("enchanted creature's
        // controller"), the prohibition scopes to that object's current
        // controller. For an Aura attached directly to a player (CR 303.4 +
        // CR 702.5d, Curse cycle), the "enchanted player" IS the player and we
        // compare directly. Recall CR 303.4e: an Aura's controller is separate
        // from the enchanted player's controller — `source_obj.controller` would
        // give the wrong answer for the Curse case.
        ProhibitionScope::EnchantedCreatureController => match source_obj.attached_to {
            Some(crate::game::game_object::AttachTarget::Object(target_id)) => state
                .objects
                .get(&target_id)
                .is_some_and(|enchanted| enchanted.controller == player),
            Some(crate::game::game_object::AttachTarget::Player(pid)) => pid == player,
            None => false,
        },
    }
}

/// CR 603.2 + CR 118.12a + CR 605.4a: whether the instruction being carried out
/// belongs to a triggered ability.
///
/// - A triggered mana ability resolves without a stack entry, possibly while
///   another object is resolving, so its own marker answers first.
/// - An installed resolving entry answers by its kind. This keeps a spell or an
///   activated ability from reading as a trigger, and covers a delayed trigger
///   built without a source context (myriad's exile).
/// - An "unless" payment can outlive its entry (`stack::DetachedUnlessReport`).
///   The paused instruction then answers with the source context stamped on the
///   triggered abilities that can ask for one: those read from a trigger
///   definition, and the delayed ones their text creates. A named choice also
///   stamps the later instructions of a spell or activated ability; no printed one
///   then asks for an "unless" payment, so that stamp never answers here.
fn cause_is_triggered_ability(
    state: &GameState,
    trigger_source: Option<&TriggerSourceContext>,
) -> bool {
    use crate::types::game_state::StackEntryKind;
    if state.active_accepted_triggered_mana_node.is_some() {
        return true;
    }
    match &state.resolving_stack_entry {
        Some(entry) => matches!(entry.kind, StackEntryKind::TriggeredAbility { .. }),
        None => trigger_source.is_some(),
    }
}

/// CR 603.2 + CR 609.3 + CR 109.5: Check whether `ability`, a triggered ability,
/// is muzzled from causing `acting_player` to sacrifice or exile `object_id` by an
/// active `CantCauseSacrificeOrExile` static. The cause is the ability's
/// controller, not the seat an instruction is bound to.
///
/// E.g., The Master, Multiplied: "Triggered abilities you control can't cause
/// you to sacrifice or exile creature tokens you control."
pub(crate) fn triggered_cause_sacrifice_or_exile_muzzled(
    state: &GameState,
    ability: &crate::types::ability::ResolvedAbility,
    object_id: crate::types::identifiers::ObjectId,
    acting_player: crate::types::player::PlayerId,
) -> bool {
    triggered_cause_muzzles(
        state,
        ability.cause_controller(),
        ability.trigger_source.as_ref(),
        object_id,
        acting_player,
    )
}

/// CR 603.2 + CR 609.3 + CR 109.5: [`triggered_cause_sacrifice_or_exile_muzzled`]
/// for an instruction that resumes with its cause but without its ability.
pub(crate) fn triggered_cause_muzzles(
    state: &GameState,
    cause_controller: PlayerId,
    trigger_source: Option<&TriggerSourceContext>,
    object_id: ObjectId,
    acting_player: PlayerId,
) -> bool {
    // "cause you to" — only the cause's controller is protected as the actor.
    if acting_player != cause_controller || !cause_is_triggered_ability(state, trigger_source) {
        return false;
    }
    // CR 604.1: O(1) presence gate — no CantCauseSacrificeOrExile static means no muzzle.
    if !static_kind_present(state, StaticModeKind::CantCauseSacrificeOrExile) {
        return false;
    }
    crate::game::perf_counters::record_static_full_scan();
    for (bf_obj, def) in crate::game::functioning_abilities::battlefield_active_statics(state) {
        let StaticMode::CantCauseSacrificeOrExile { ref cause } = def.mode else {
            continue;
        };
        if !prohibition_scope_matches_player(cause, cause_controller, bf_obj.id, state) {
            continue;
        }
        let Some(affected) = def.affected.as_ref() else {
            continue;
        };
        let ctx = crate::game::filter::FilterContext::from_source(state, bf_obj.id);
        if crate::game::filter::matches_target_filter(state, object_id, affected, &ctx) {
            return true;
        }
    }
    false
}

/// CR 701.9a (discard) + CR 701.21a (sacrifice) + CR 609.3 + CR 109.5: True
/// when `acting_player` is protected from being forced to perform `action` by
/// the spell or ability controlled by `cause_controller`, per an active
/// `CantCauseForcedAction` static whose `cause` scope matches
/// `cause_controller` relative to the static's own controller (CR 109.5: the
/// "you"/"your" a static ability protects is its own controller). If muzzled,
/// `action` is treated as an impossible action for `acting_player` and
/// produces no game-state change for them (CR 609.3: an effect that can't do
/// something does only as much as possible) — other players a multi-player
/// instruction also affects are untouched.
///
/// E.g., Sigarda, Host of Herons / Tajuru Preserver: "Spells and abilities
/// your opponents control can't cause you to sacrifice permanents." Tamiyo,
/// Collector of Tales additionally lists `Discards`.
///
/// Unlike `triggered_cause_sacrifice_or_exile_muzzled` (The Master, Multiplied
/// — triggered abilities ONLY, filtered to a specific affected-object
/// subset), this protects the player wholesale against ANY spell or ability
/// (not just triggered abilities), and is not filtered by which
/// permanent/card would be affected — there is no `affected` filter to
/// consult.
pub(crate) fn forced_action_muzzled(
    state: &GameState,
    cause_controller: PlayerId,
    acting_player: PlayerId,
    action: CostCategory,
) -> bool {
    // CR 604.1: O(1) presence gate — no CantCauseForcedAction static means no muzzle.
    if !static_kind_present(state, StaticModeKind::CantCauseForcedAction) {
        return false;
    }
    crate::game::perf_counters::record_static_full_scan();
    for (bf_obj, def) in crate::game::functioning_abilities::battlefield_active_statics(state) {
        let StaticMode::CantCauseForcedAction {
            ref cause,
            ref actions,
        } = def.mode
        else {
            continue;
        };
        // CR 109.5: "you" binds to the static's own controller — only THEY are protected.
        if bf_obj.controller != acting_player {
            continue;
        }
        if !actions.contains(&action) {
            continue;
        }
        if prohibition_scope_matches_player(cause, cause_controller, bf_obj.id, state) {
            return true;
        }
    }
    false
}

/// Handler for the Continuous mode -- layers.rs handles the actual evaluation.
/// CR 604.2: Continuous effects from static abilities apply via the layer system.
fn handle_continuous(
    _state: &GameState,
    _mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::Continuous]
}

/// Handler for rule-modification modes -- returns the mode as a RuleModification effect.
fn handle_rule_mod(
    _state: &GameState,
    mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::RuleModification {
        mode: mode.to_string(),
    }]
}

/// Handler for CantBeBlocked -- creature cannot be blocked.
pub fn handle_cant_be_blocked(
    _state: &GameState,
    _mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::RuleModification {
        mode: "CantBeBlocked".to_string(),
    }]
}

/// Handler for Protection -- prevents damage, blocking, targeting, and enchanting
/// by sources with the specified quality.
/// CR 702.16: Protection is evaluated via keywords at runtime; the handler returns
/// a RuleModification marker for the registry/coverage system.
pub fn handle_protection(
    _state: &GameState,
    _mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::RuleModification {
        mode: "Protection".to_string(),
    }]
}

/// Handler for Indestructible -- prevents destruction by lethal damage and destroy effects.
fn handle_indestructible(
    _state: &GameState,
    _mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::RuleModification {
        mode: "Indestructible".to_string(),
    }]
}

/// Handler for CantBeCountered -- spell cannot be countered.
fn handle_cant_be_countered(
    _state: &GameState,
    _mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::RuleModification {
        mode: "CantBeCountered".to_string(),
    }]
}

/// Handler for CantBeCopied -- spell cannot be copied.
/// CR 707.10: Runtime enforcement in effects/copy_spell.rs via
/// active_static_definitions on the targeted spell's GameObject.
fn handle_cant_be_copied(
    _state: &GameState,
    _mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::RuleModification {
        mode: "CantBeCopied".to_string(),
    }]
}

/// Handler for CantBeDestroyed -- permanent cannot be destroyed.
fn handle_cant_be_destroyed(
    _state: &GameState,
    _mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::RuleModification {
        mode: "CantBeDestroyed".to_string(),
    }]
}

/// Handler for FlashBack -- allows casting from graveyard, exiled after resolution.
fn handle_flashback(
    _state: &GameState,
    _mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::RuleModification {
        mode: "FlashBack".to_string(),
    }]
}

/// CR 702.18a: Shroud — surfaces a RuleModification marker for registry/
/// coverage consumers. Permanent-scope shroud is enforced via
/// `Keyword::Shroud` on the object; player-scope shroud (`StaticMode::Shroud`
/// on a player-affected static) is enforced by [`player_cannot_be_targeted_by`].
fn handle_shroud(
    _state: &GameState,
    _mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::RuleModification {
        mode: "Shroud".to_string(),
    }]
}

/// CR 702.11: Hexproof — surfaces a RuleModification marker so downstream
/// coverage/registry consumers see the grant. Permanent-scope hexproof flows
/// through `Keyword::Hexproof` on the object (`AddKeyword` paths). Player-scope
/// hexproof (`StaticMode::Hexproof` on a player-affected static — Crystal
/// Barricade / Sigarda's player half) is enforced by
/// [`player_cannot_be_targeted_by`] (CR 702.11c).
fn handle_hexproof(
    _state: &GameState,
    _mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::RuleModification {
        mode: "Hexproof".to_string(),
    }]
}

/// Handler for static-granted Vigilance (e.g., "All creatures you control have vigilance").
fn handle_static_vigilance(
    _state: &GameState,
    _mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::RuleModification {
        mode: "Vigilance".to_string(),
    }]
}

/// Handler for static-granted Menace (requires 2+ blockers).
fn handle_static_menace(
    _state: &GameState,
    _mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::RuleModification {
        mode: "Menace".to_string(),
    }]
}

/// Handler for static-granted Reach (can block flying).
fn handle_static_reach(
    _state: &GameState,
    _mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::RuleModification {
        mode: "Reach".to_string(),
    }]
}

/// Handler for static-granted Flying.
fn handle_static_flying(
    _state: &GameState,
    _mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::RuleModification {
        mode: "Flying".to_string(),
    }]
}

/// Handler for static-granted Trample.
fn handle_static_trample(
    _state: &GameState,
    _mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::RuleModification {
        mode: "Trample".to_string(),
    }]
}

/// Handler for static-granted Deathtouch.
fn handle_static_deathtouch(
    _state: &GameState,
    _mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::RuleModification {
        mode: "Deathtouch".to_string(),
    }]
}

/// Handler for static-granted Lifelink.
fn handle_static_lifelink(
    _state: &GameState,
    _mode: &StaticMode,
    _source_id: ObjectId,
) -> Vec<StaticEffect> {
    vec![StaticEffect::RuleModification {
        mode: "Lifelink".to_string(),
    }]
}

/// Check if any active static ability of the given mode applies to the context.
///
/// CR 604.1: Static abilities are always "on" — they don't use the stack.
/// Scans battlefield objects for static_definitions matching the mode,
/// then checks if the static's condition applies.
pub fn check_static_ability(
    state: &GameState,
    mode: StaticMode,
    context: &StaticCheckContext,
) -> bool {
    // Perf: this is the O(N) whole-battlefield sweep that combat/untap legality
    // loops hoist an existence gate in front of (see
    // `functioning_abilities::any_functioning_static_mode`).
    // CR 604.1: static abilities are always on; when the O(1) presence index reports
    // zero statics of this discriminant, no fall-through scan can match — return false.
    if !static_kind_present(state, mode.kind()) {
        return false;
    }
    crate::game::perf_counters::record_static_full_scan();
    // CR 114.4: Abilities of emblems function in the command zone.
    // Check both battlefield objects and command zone emblems. The functioning
    // gate is applied before context-specific condition evaluation below.
    game_functioning_statics(state).any(|(obj, def)| {
        def.mode == mode && static_ability_match_applies(state, &mode, context, obj, def)
    })
}

/// CR 604.1: the carriers of every functioning static of `mode`, resolved by ONE
/// whole-battlefield + command-zone sweep. The CONDITION and the AFFECTED FILTER
/// are deliberately NOT evaluated here — the condition is the only part of
/// applicability an attack target can change (CR 508.1c), and the affected filter
/// is per-QUERY-object — so a caller that must re-ask the same statics under many
/// targets pays this sweep once and then calls [`carrier_static_applies`] per
/// target, which takes no sweep and no counter.
///
/// Same presence gate, same counter, same iteration and same CR gates
/// (CR 702.26b phasing, CR 113.6 zone of function) as [`check_static_ability`],
/// because it is that function's first half, extracted. The presence gate stays
/// AHEAD of `record_static_full_scan`, exactly as in [`check_static_ability`] —
/// revert-failing on
/// `defender_with_no_permission_on_the_board_takes_no_whole_battlefield_scan`.
///
/// DEDUPED. `game_functioning_statics` yields `(obj, def)` PAIRS, so a carrier
/// holding TWO definitions of `mode` appears TWICE in the raw sweep; this
/// function returns each carrier id AT MOST ONCE. The de-duplication is
/// verdict-neutral only because [`carrier_static_applies`] re-asks with
/// `.any(..)` over that object's matching definitions — see its doc.
pub(crate) fn functioning_static_carriers(state: &GameState, mode: &StaticMode) -> Vec<ObjectId> {
    // CR 604.1: static abilities are always on; when the O(1) presence index
    // reports zero statics of this discriminant, no fall-through scan can match.
    // AHEAD of the counter, exactly as in `check_static_ability`.
    if !static_kind_present(state, mode.kind()) {
        return Vec::new();
    }
    crate::game::perf_counters::record_static_full_scan();
    let mut carriers: Vec<ObjectId> = Vec::new();
    for (obj, def) in game_functioning_statics(state) {
        if def.mode == *mode && !carriers.contains(&obj.id) {
            carriers.push(obj.id);
        }
    }
    carriers
}

/// CR 604.1: does ANY functioning static of `mode` carried by `carrier_id` apply
/// to `context`? The whole-battlefield sweep is HOISTED by the caller (which
/// passes a carrier from [`functioning_static_carriers`]), so this re-asks only
/// what `context` changes.
///
/// ANY-SEMANTICS, not first-def-wins (binding). [`check_static_ability`]'s own
/// loop is `.any(|(obj, def)| def.mode == mode && static_ability_match_applies(..))`
/// over PAIRS, so a carrier with two matching definitions grants the mode if
/// EITHER applies. Re-asking with `find`/`first` would silently drop the second
/// grant. Guarded by
/// `remote_carrier_with_two_permission_definitions_grants_through_either`.
///
/// Delegates every gate: `functioning_abilities::object_functioning_statics` for
/// CR 702.26b + CR 113.6, and the untouched [`static_ability_match_applies`] for
/// the affected filter, the polarity deferral, the condition, `attack_defended`
/// (CR 508.1c) and `per_player_condition` (CR 101.2 + CR 109.5). No CR gate is
/// restated here, so none can be dropped here.
pub(crate) fn carrier_static_applies(
    state: &GameState,
    carrier_id: ObjectId,
    mode: &StaticMode,
    context: &StaticCheckContext,
) -> bool {
    let Some(obj) = state.objects.get(&carrier_id) else {
        return false;
    };
    crate::game::functioning_abilities::object_functioning_statics(obj).any(|def| {
        def.mode == *mode && static_ability_match_applies(state, mode, context, obj, def)
    })
}

/// CR 506.2 + CR 508.1c + CR 508.5 + CR 702.3b: the SINGLE deferral rule both
/// condition-evaluation entry points a combat-legality static reaches consult.
///
/// Returns `None` when the static must be evaluated normally, and `Some(verdict)`
/// when it must be DEFERRED to the per-pairing authority
/// (`combat::attacker_can_attack_target`), where `verdict` is what the static's
/// applicability answers at creature level.
///
/// Three inputs, three reasons:
///  * `attack_target.is_some()` => `None`. With an anchor BOUND there is nothing
///    to defer: CR 508.1c checks restrictions against the declaration, so the
///    gate can and must be answered here. Without this guard the per-pairing arm
///    would answer `Permission => true` for EVERY target and a scoped permission
///    would admit the whole defender universe.
///  * the condition does not report `needs_defending_player_anchor` => `None`.
///    That predicate (`StaticCondition::needs_defending_player_anchor`) is the
///    single authority for "cannot be answered at creature level"; this function
///    adds no second notion of it. It walks COMPOUND conditions via `any_leaf`,
///    so an `And`/`Or`/`Not` carrying an anchored leaf defers too. Dropping this
///    guard would defer a permission whose PRESENT but UNANCHORED condition is
///    FALSE — offering a creature that must not be offered (guarded by
///    `unconditional_permission_keeps_its_whole_target_set_beside_an_anchored_one`'s
///    unsatisfied-condition arm).
///  * the mode has no polarity => `None`. FAIL-CLOSED: an unclassified mode
///    behaves exactly as at base.
///
/// A `None` CONDITION never defers: `condition?` short-circuits. That is
/// deliberate (an unconditional permission is answerable at creature level) and
/// is pinned by the unit line `(CanAttackWithDefender, None, None) == None` in
/// `unanchored_defending_player_deferral_is_polarity_typed_and_fails_closed`.
pub(crate) fn unanchored_defending_player_deferral(
    mode: &StaticMode,
    condition: Option<&StaticCondition>,
    attack_target: Option<AttackTarget>,
) -> Option<bool> {
    if attack_target.is_some() {
        return None;
    }
    if !condition?.needs_defending_player_anchor() {
        return None;
    }
    match mode.defending_player_anchor_polarity()? {
        DefendingPlayerAnchorPolarity::Prohibition => Some(false),
        DefendingPlayerAnchorPolarity::Permission => Some(true),
    }
}

/// CR 604.1: the shared per-`(obj, def)` applicability predicate — the single
/// authority both `check_static_ability` (early-return bool driver) and
/// `check_static_ability_sources` (full-scan collector driver) consume. Returns
/// true exactly where the original `check_static_ability` loop reached
/// `return true` for a matching-mode definition. Callers pre-check
/// `def.mode == *mode`.
pub(crate) fn static_ability_match_applies(
    state: &GameState,
    mode: &StaticMode,
    context: &StaticCheckContext,
    obj: &GameObject,
    def: &StaticDefinition,
) -> bool {
    // Check affected filter if present (typed TargetFilter)
    if let Some(ref affected) = def.affected {
        if !static_filter_matches(state, context, affected, obj.id) {
            return false;
        }
    }

    // CR 506.2 + CR 508.1c + CR 508.5 + CR 702.3b: a gate that names the
    // DEFENDING PLAYER cannot be answered without an attack target. An
    // eligibility query (`combat::creature_cant_attack_gated`, the display
    // badges, `combat::creature_can_attack_despite_defender` at creature level)
    // carries none, so defer to the per-pairing authority
    // `combat::attacker_can_attack_target` — which DOES carry one. WHICH WAY the
    // deferral falls is the mode's POLARITY, not a fixed `false`: a restriction
    // defers to "not prohibited" (CR 508.1c) and a permission to "permitted"
    // (CR 702.3b), and both leave the creature OFFERED so the pairing decides.
    //
    // POSITION IS LOAD-BEARING (do not hoist this above the affected-filter
    // check): `Permission => Some(true)` returns out of this function, which
    // would DISCARD the per-object half of applicability and offer a creature
    // this carrier's own `affected` filter excludes. Guarded by
    // `narrow_affected_filter_excludes_a_defender_the_carrier_does_not_name`.
    //
    // Same deferral the CR 508.1c (+ CR 508.1d for the cost form)
    // `attack_defended` block below performs for target-SCOPED prohibitions,
    // generalized to condition-CARRIED ones and typed by polarity.
    if let Some(deferred) =
        unanchored_defending_player_deferral(mode, def.condition.as_ref(), context.attack_target)
    {
        return deferred;
    }

    if !static_condition_matches_context(state, obj.id, obj.controller, def, context) {
        return false;
    }

    // CR 508.1c: Scoped attack prohibitions (Eriette, Propaganda-family flat
    // restrictions) only apply when the declared target matches `attack_defended`.
    // When no target is in context (eligibility queries), skip scoped statics so
    // the creature remains able to attack other players.
    if matches!(mode, StaticMode::CantAttack | StaticMode::CantAttackOrBlock) {
        if let Some(defended) = def.attack_defended.as_ref() {
            if !super::restrictions::attack_target_matches_defended_scope(
                state,
                obj.id,
                context.attack_target.as_ref(),
                defended,
                def.source_controller.unwrap_or(obj.controller),
                obj.owner,
            ) {
                return false;
            }
        }
    }

    // CR 101.2 + CR 109.5: per-affected-player applicability gate. Evaluated
    // against the affected object's controller (the player whose creature/spell
    // is restricted), distinct from the source-relative `condition` gate above.
    // Used by "each opponent who [did X] this turn can't [Y]" prohibitions
    // (Angelic Arbiter's attack clause).
    if let Some(ref cond) = def.per_player_condition {
        let affected_player = context
            .target_id
            .and_then(|id| state.objects.get(&id))
            .map(|o| o.controller)
            .or(context.player_id);
        match affected_player {
            Some(p) => {
                if !crate::game::restrictions::evaluate_condition(state, p, obj.id, cond) {
                    return false;
                }
            }
            // No affected player in context -> cannot evaluate a per-player
            // gate; fail closed (skip this static) so an under-specified query
            // never over-applies the prohibition.
            None => return false,
        }
    }

    true
}

/// CR 604.1: sorted-agnostic carriers of every functioning static of `mode`
/// applying to `context`. Same per-`(obj, def)` predicate as
/// `check_static_ability` (`static_ability_match_applies`); this is the
/// full-scan collector driver, on the display/payload path only. The
/// `static_kind_present` fast-empty gate is preserved.
pub fn check_static_ability_sources(
    state: &GameState,
    mode: StaticMode,
    context: &StaticCheckContext,
) -> Vec<ObjectId> {
    if !static_kind_present(state, mode.kind()) {
        return Vec::new();
    }
    crate::game::perf_counters::record_static_full_scan();
    game_functioning_statics(state)
        .filter(|(obj, def)| {
            def.mode == mode && static_ability_match_applies(state, &mode, context, obj, def)
        })
        .map(|(obj, _)| obj.id)
        .collect()
}

/// CR 611.2b: Return player-scoped transient effects whose full liveness gate
/// holds. `player = None` selects every player, for the global presence probe.
///
/// The liveness reading is [`crate::game::layers::transient_effect_is_live`] —
/// the single authority for the duration / `"for as long as"` condition,
/// host-bound, recipient-incarnation, and granted-turn gates. Reading only the
/// condition pair here (as an earlier local gate did) let host-bound durations
/// through, so the same effect could be live for one reader and dead for
/// another.
fn player_scoped_transient_effects(
    state: &GameState,
    player: Option<PlayerId>,
) -> impl Iterator<Item = &TransientContinuousEffect> {
    state.transient_continuous_effects.iter().filter(move |tce| {
        matches!(tce.affected, TargetFilter::SpecificPlayer { id } if player.is_none_or(|p| id == p))
            && crate::game::layers::transient_effect_is_live(state, tce)
    })
}

/// CR 611.2b: Return player-scoped effects whose liveness gates hold.
fn active_player_transient_effects(
    state: &GameState,
    player: PlayerId,
) -> impl Iterator<Item = &TransientContinuousEffect> {
    player_scoped_transient_effects(state, Some(player))
}

/// One static ability a player holds through a live transient effect.
pub(crate) struct PlayerHeldGrant<'a> {
    pub(crate) effect: &'a TransientContinuousEffect,
    /// Index of the grant in `effect.modifications`.
    pub(crate) ordinal: usize,
    pub(crate) definition: &'a StaticDefinition,
}

/// CR 611.2 + CR 611.2c: the live player-scoped `GrantStaticAbility` grants —
/// the one authority for which transient grants a player has. `player = None`
/// selects every player, for the probes that answer a player-independent
/// question.
pub(crate) fn player_held_grants(
    state: &GameState,
    player: Option<PlayerId>,
) -> impl Iterator<Item = PlayerHeldGrant<'_>> {
    player_scoped_transient_effects(state, player).flat_map(|effect| {
        effect
            .modifications
            .iter()
            .enumerate()
            .filter_map(move |(ordinal, modification)| {
                let ContinuousModification::GrantStaticAbility { definition } = modification else {
                    return None;
                };
                Some(PlayerHeldGrant {
                    effect,
                    ordinal,
                    definition,
                })
            })
    })
}

/// [`player_held_grants`] as each definition with its transient effect's source
/// and controller.
pub(crate) fn player_scoped_transient_grant_definitions(
    state: &GameState,
    player: Option<PlayerId>,
) -> impl Iterator<Item = (ObjectId, PlayerId, &StaticDefinition)> {
    player_held_grants(state, player).map(|grant| {
        (
            grant.effect.source_id,
            grant.effect.controller,
            grant.definition,
        )
    })
}

/// CR 604.1 + CR 611.2a: whether a static of `kind` is in force, either on a
/// functioning object or held by a player through a transient effect. The
/// `static_kind_present` index covers only the former.
pub fn static_kind_in_force(state: &GameState, kind: StaticModeKind) -> bool {
    static_kind_present(state, kind)
        || player_held_grants(state, None).any(|grant| grant.definition.mode.kind() == kind)
}

pub(crate) fn player_transient_static_modes(
    state: &GameState,
    player: PlayerId,
) -> impl Iterator<Item = (ObjectId, &StaticMode)> {
    active_player_transient_effects(state, player).flat_map(|tce| {
        tce.modifications.iter().filter_map(|modification| {
            if let ContinuousModification::AddStaticMode { mode } = modification {
                Some((tce.source_id, mode))
            } else {
                None
            }
        })
    })
}

pub(crate) fn transient_grants_static_mode_to_player(
    state: &GameState,
    player_id: PlayerId,
    mode: &StaticMode,
) -> bool {
    let keyword = mode.as_keyword();
    active_player_transient_effects(state, player_id).any(|tce| {
        tce.modifications.iter().any(|m| match m {
            ContinuousModification::AddStaticMode { mode: granted } => granted == mode,
            ContinuousModification::AddKeyword { keyword: granted } => {
                keyword.as_ref() == Some(granted)
            }
            _ => false,
        })
    })
}

/// CR 109.5: Printed "your library" follows the controller. A grant created
/// at resolution already names a concrete player.
pub(crate) fn concrete_library_owner(
    library: &ControllerRef,
    controller: Option<PlayerId>,
) -> Option<PlayerId> {
    match library {
        ControllerRef::You => controller,
        ControllerRef::SpecificPlayer { id } => Some(*id),
        ControllerRef::Opponent
        | ControllerRef::ScopedPlayer
        | ControllerRef::TargetPlayer
        | ControllerRef::TargetOpponent
        | ControllerRef::ParentTargetController
        | ControllerRef::EventTargetController
        | ControllerRef::ParentTargetOwner
        | ControllerRef::DefendingPlayer { .. }
        | ControllerRef::ChosenPlayer { .. }
        | ControllerRef::DeclaredPlayer { .. }
        | ControllerRef::SourceChosenPlayer
        | ControllerRef::TriggeringPlayer
        | ControllerRef::EnchantedPlayer
        | ControllerRef::ActivePlayer => None,
    }
}

/// CR 701.20e: The libraries whose tops this player may see privately.
pub(crate) fn top_of_library_look_owners(
    state: &GameState,
    player: PlayerId,
) -> impl Iterator<Item = PlayerId> + '_ {
    let context = StaticCheckContext {
        player_id: Some(player),
        ..Default::default()
    };
    let printed = static_kind_present(state, StaticModeKind::MayLookAtTopOfLibrary)
        .then(|| {
            game_functioning_statics(state).filter_map(move |(source, definition)| {
                let StaticMode::MayLookAtTopOfLibrary { library } = &definition.mode else {
                    return None;
                };
                static_ability_match_applies(state, &definition.mode, &context, source, definition)
                    .then(|| concrete_library_owner(library, Some(player)))
                    .flatten()
            })
        })
        .into_iter()
        .flatten();
    let transient = player_transient_static_modes(state, player).filter_map(|(_, mode)| {
        let StaticMode::MayLookAtTopOfLibrary { library } = mode else {
            return None;
        };
        concrete_library_owner(library, None)
    });
    printed.chain(transient)
}

/// CR 611.1 + CR 611.3: Object-scoped counterpart to
/// [`transient_grants_static_mode_to_player`]. Scan
/// `state.transient_continuous_effects` for an effect that grants
/// `AddStaticMode { mode }` and whose typed/filter `affected` matches
/// `object_id` (e.g. a spell granting "creatures your opponents control don't
/// untap during their controllers' next untap steps"). Honors the same
/// `ForAsLongAs` duration and explicit `condition` gates as the player sibling.
///
/// `SpecificObject { id }` affecteds are intentionally NOT matched here: those
/// are an exact-id lookup that callers already cover directly. This query exists
/// to cover the filter-scoped class (`Typed` / `AnyOf` / `SelfRef` resolved
/// against the source, etc.) that an exact-id scan misses. Mirrors the
/// `matches_target_filter` source-context resolution used by
/// `triggered_cause_sacrifice_or_exile_muzzled`.
pub(crate) fn transient_grants_static_mode_to_object(
    state: &GameState,
    object_id: ObjectId,
    mode: &StaticMode,
) -> bool {
    for tce in &state.transient_continuous_effects {
        // Exact-id and player-scoped affecteds are handled by the dedicated
        // SpecificObject / SpecificPlayer paths; this query owns the rest.
        if matches!(
            tce.affected,
            TargetFilter::SpecificObject { .. } | TargetFilter::SpecificPlayer { .. }
        ) {
            continue;
        }
        // CR 611.2b + CR 611.3a: every gate of a resolution-created effect must
        // hold for it to apply; `transient_gate_conditions` is the authority over
        // which those are.
        if !crate::game::layers::transient_gate_conditions(tce)
            .all(|condition| evaluate_condition(state, condition, tce.controller, tce.source_id))
        {
            continue;
        }
        // CR 611.2a: a named window holds only while its unit is in progress.
        if !crate::game::layers::identity_window_holds(state, &tce.duration) {
            continue;
        }
        let grants_mode = tce.modifications.iter().any(|m| {
            matches!(m, ContinuousModification::AddStaticMode { mode: m_mode } if m_mode == mode)
        });
        if !grants_mode {
            continue;
        }
        // CR 109.5: "you" follows the effect's captured controller, not the
        // source object's current controller (the source may have moved
        // zones, e.g. a stolen spell's card to the owner's graveyard).
        let ctx = FilterContext::from_source_with_controller(tce.source_id, tce.controller);
        if matches_target_filter(state, object_id, &tce.affected, &ctx) {
            return true;
        }
    }
    false
}

/// Stored effects supplying an exact object rule. The applicability query
/// evaluates the lifetime and affected population for each candidate.
pub(crate) fn transient_object_rule_effects<'a>(
    state: &'a GameState,
    mode: &'a StaticMode,
) -> impl Iterator<Item = &'a TransientContinuousEffect> {
    state.transient_continuous_effects.iter().filter(move |tce| {
        tce.modifications.iter().any(|modification| {
            matches!(modification, ContinuousModification::AddStaticMode { mode: candidate } if candidate == mode)
        })
    })
}

/// CR 611.2c: a resolved object's rule effect reads the current population.
/// CR 109.5: "you" refers to the ability controller stored on the effect.
pub(crate) fn transient_object_rule_applies(
    state: &GameState,
    object_id: ObjectId,
    mode: &StaticMode,
) -> bool {
    transient_object_rule_effects(state, mode).any(|tce| {
        crate::game::layers::transient_effect_is_live(state, tce)
            && matches_target_filter(
                state,
                object_id,
                &tce.affected,
                &FilterContext::from_source_with_controller(tce.source_id, tce.controller),
            )
    })
}

/// CR 611.2c + CR 101.2: a resolved countering prohibition modifies the rules,
/// so its spell population is read live rather than installed as an ability.
/// CR 109.5: "you" remains the resolving ability's controller after its source leaves.
pub(crate) fn transient_cant_be_countered_prohibits(
    state: &GameState,
    object_id: ObjectId,
) -> bool {
    if !state.stack.iter().any(|entry| {
        entry.id == object_id
            && matches!(
                entry.kind,
                crate::types::game_state::StackEntryKind::Spell { .. }
            )
    }) {
        return false;
    }
    transient_object_rule_applies(state, object_id, &StaticMode::CantBeCountered)
}

/// A live transient effect granting `StaticMode::CantBeTargeted`, with its `who`.
pub(crate) type CantBeTargetedGrant<'a> = (&'a TransientContinuousEffect, &'a ProhibitionScope);

/// The live transient `CantBeTargeted` grants: the target-invariant half of
/// [`transient_cant_be_targeted_prohibits`], collected once per target enumeration.
pub(crate) fn cant_be_targeted_grants(state: &GameState) -> Vec<CantBeTargetedGrant<'_>> {
    state
        .transient_continuous_effects
        .iter()
        .filter_map(|tce| {
            let who = tce.modifications.iter().find_map(|m| match m {
                ContinuousModification::AddStaticMode {
                    mode: StaticMode::CantBeTargeted { who },
                } => Some(who),
                _ => None,
            })?;
            crate::game::layers::transient_effect_is_live(state, tce).then_some((tce, who))
        })
        .collect()
}

/// CR 611.2c + CR 613.11 + CR 109.5: True iff a live resolution-created effect
/// ("creatures you control can't be the targets of spells or abilities your
/// opponents control this turn", "target creature can't be the target of ...")
/// prohibits `source_controller` from targeting `obj`.
///
/// This is the transient arm of the targeting-prohibition authority: the rule is
/// read DIRECTLY off the effect and is never grafted onto the object, so an
/// ability-removal effect ("loses all abilities") cannot clear it. A filter-scoped
/// `affected` is re-evaluated against the live board at every query (CR 611.2c: a
/// rule-changing effect can affect objects that weren't affected when it began),
/// and a recipient-bound effect lapses with its incarnation (CR 400.7, via
/// `transient_effect_is_live`). "Your" in `who` is the effect's controller
/// (CR 109.5), which a resolved spell or ability retains.
pub(crate) fn transient_cant_be_targeted_prohibits(
    state: &GameState,
    grants: &[CantBeTargetedGrant<'_>],
    obj: &crate::game::game_object::GameObject,
    source_controller: PlayerId,
) -> bool {
    grants.iter().any(|&(tce, who)| {
        // CR 109.2: an unzoned card-type description ("creatures you control")
        // means permanents on the battlefield, so a creature spell on the stack
        // is outside the rule's scope. A filter naming its own zone, or a
        // `SpecificObject` pin, is not restricted this way.
        let in_scope = obj.zone == Zone::Battlefield
            || !crate::game::filter::filter_denotes_battlefield_permanent(&tce.affected);
        in_scope
            && matches_target_filter(
                state,
                obj.id,
                &tce.affected,
                &FilterContext::from_source_with_controller(tce.source_id, tce.controller),
            )
            && prohibition_scope_matches_player_anchored(
                who,
                source_controller,
                obj,
                tce.controller,
                state,
            )
    })
}

/// CR 702.26a + CR 101.2 + CR 611.2b: True iff `object_id` currently has an
/// *active* `CantPhaseIn` restriction. The Pandorica grants this as a
/// `SpecificObject` transient continuous effect (`AddStaticMode { CantPhaseIn }`)
/// whose `ForAsLongAs { SourceIsTapped }` duration is re-evaluated on every query
/// (CR 611.2b), so the lock lifts the instant the source untaps or leaves the
/// battlefield (CR 110.5d). Mirrors the `cant_untap_ids` raw-id scan in
/// `turns.rs`, but evaluates the duration/condition gate that the untap scan
/// leaves to the per-permanent `check_static_ability` pass.
///
/// Three classes are covered: (1) the `SpecificObject`-pinned transient grant
/// (the Pandorica path, which `transient_grants_static_mode_to_object`
/// deliberately skips); (2) any filter-scoped transient grant; and (3) a printed
/// static (parity with the `CantUntap` intrinsic path, future-proofing).
pub(crate) fn object_has_active_cant_phase_in(state: &GameState, object_id: ObjectId) -> bool {
    // CR 611.2b + CR 611.3a: every gate of a resolution-created effect must
    // hold for it to apply; `transient_gate_conditions` is the authority over
    // which those are.
    let condition_holds = |tce: &crate::types::game_state::TransientContinuousEffect| {
        crate::game::layers::transient_gate_conditions(tce)
            .all(|condition| evaluate_condition(state, condition, tce.controller, tce.source_id))
    };

    // (1) SpecificObject-pinned transient grant — the Pandorica lock.
    let pinned = state.transient_continuous_effects.iter().any(|tce| {
        matches!(tce.affected, TargetFilter::SpecificObject { id } if id == object_id)
            && tce.modifications.iter().any(|m| {
                matches!(
                    m,
                    ContinuousModification::AddStaticMode {
                        mode: StaticMode::CantPhaseIn,
                    }
                )
            })
            && condition_holds(tce)
    });
    if pinned {
        return true;
    }

    // (2) Filter-scoped transient grant (already condition-gated internally).
    if transient_grants_static_mode_to_object(state, object_id, &StaticMode::CantPhaseIn) {
        return true;
    }

    // (3) Printed static (parity with the CantUntap intrinsic path).
    check_static_ability(
        state,
        StaticMode::CantPhaseIn,
        &StaticCheckContext {
            target_id: Some(object_id),
            ..Default::default()
        },
    )
}

/// CR 609.4b + CR 118.14: The unfiltered ("any spell/cost") "spend mana as any
/// color/type" concession `player_id` has, if any. Scans battlefield and command
/// zone for `StaticMode::SpendManaAsAnyColor { spell_filter: None,
/// activation_source_filter: None }` whose affected filter matches the given
/// player; with both an any-color and an any-type static active, the broader
/// one applies.
///
/// This is the board-wide path (Chromatic Orrery) — used for cost
/// payments that have no spell object in context (effects, activations without
/// an activation-source filter) and as the base case of the spell-scoped and
/// activation-source-scoped checks. Spell-filtered statics (Vizier of the
/// Menagerie) and activation-source-filtered statics (Agatha's Soul Cauldron)
/// are NOT consulted here; see
/// [`player_mana_spend_permission_for_spell_object`] and
/// [`player_mana_spend_permission_for_activation_source`].
pub fn player_board_wide_mana_spend_permission(
    state: &GameState,
    player_id: PlayerId,
) -> Option<ManaSpendPermission> {
    [
        ManaSpendPermission::AnyTypeOrColor,
        ManaSpendPermission::AnyColor,
    ]
    .into_iter()
    .find(|&concession| {
        check_static_ability(
            state,
            StaticMode::SpendManaAsAnyColor {
                spell_filter: None,
                activation_source_filter: None,
                input_type: None,
                concession,
            },
            &StaticCheckContext {
                player_id: Some(player_id),
                ..Default::default()
            },
        )
    })
}

/// CR 609.4b: The concession `player_id` has to pay the mana cost of an
/// activated ability whose source is `source_id`: the board-wide one
/// ([`player_board_wide_mana_spend_permission`]) united with every
/// activation-source-filtered
/// `StaticMode::SpendManaAsAnyColor { activation_source_filter: Some(filter) }`
/// controlled by `player_id` whose filter `source_id` matches (Agatha's Soul
/// Cauldron: "you may spend mana as though it were mana of any
/// color to activate abilities of creatures you control").
///
/// The filtered concession is re-derived against the activating permanent at
/// spend time (CR 609.4b) and never applies to spell casts or effect payments.
pub fn player_mana_spend_permission_for_activation_source(
    state: &GameState,
    player_id: PlayerId,
    source_id: ObjectId,
) -> Option<crate::types::mana::ManaSpendPolicy> {
    use crate::types::mana::ManaSpendPolicy;
    let mut granted =
        player_board_wide_mana_spend_permission(state, player_id).map(ManaSpendPolicy::from);
    for (obj, def) in game_active_statics(state) {
        let StaticMode::SpendManaAsAnyColor {
            spell_filter: None,
            activation_source_filter: Some(ref filter),
            input_type,
            concession,
        } = def.mode
        else {
            continue;
        };
        if obj.controller != player_id {
            continue;
        }
        let ctx = FilterContext::from_source_with_controller(obj.id, player_id);
        if matches_target_filter(state, source_id, filter, &ctx) {
            let policy = ManaSpendPolicy::from_concession(concession, input_type);
            granted = Some(granted.map_or(policy, |g| g.union(policy)));
        }
    }
    granted
}

/// CR 609.4b + CR 118.14: The concession `player_id` has to cast the spell
/// object `spell_id`: the board-wide one
/// ([`player_board_wide_mana_spend_permission`]) united with every
/// spell-filtered `StaticMode::SpendManaAsAnyColor { spell_filter: Some(filter) }`
/// controlled by `player_id` whose filter `spell_id` matches (Vizier of the
/// Menagerie: "you can spend mana of any type to cast creature spells" — any
/// type, so it also pays `{C}`).
///
/// The filtered concession is re-derived against the spell object at spend time
/// (CR 609.4b: it affects only how a cost is paid, never the cost itself), so it
/// applies only to spells the controller casts that match the spell class and
/// never to non-spell payments.
pub fn player_mana_spend_permission_for_spell_object(
    state: &GameState,
    player_id: PlayerId,
    spell_id: ObjectId,
) -> Option<ManaSpendPermission> {
    let mut granted = player_board_wide_mana_spend_permission(state, player_id);
    // CR 604.1 + CR 113.6b: scan battlefield permanents plus command-zone
    // emblems (`game_active_statics`), matching the zone coverage of the
    // unfiltered base case above (`player_board_wide_mana_spend_permission` →
    // `game_functioning_statics`); `active_static_definitions` already applies
    // the phased-out / condition gate. The filtered static is "you may" —
    // scoped to the source's controller.
    for (obj, def) in game_active_statics(state) {
        let StaticMode::SpendManaAsAnyColor {
            spell_filter: Some(ref filter),
            activation_source_filter: None,
            input_type: None,
            concession,
        } = def.mode
        else {
            continue;
        };
        if obj.controller != player_id {
            continue;
        }
        if super::casting::spell_matches_cost_filter(state, player_id, spell_id, filter, obj.id) {
            granted = Some(granted.map_or(concession, |g| g.union(concession)));
        }
    }
    granted
}

/// CR 107.4f + CR 118.1: Colors for which `player` may pay 2 life rather than
/// 1 colored mana, aggregated across all active `PayLifeAsColoredMana` sources
/// (K'rrik-class statics). Single authority for the K'rrik payment grant.
///
/// Scans active battlefield/command-zone statics for `PayLifeAsColoredMana`
/// whose `affected` filter resolves to the given player (player-scope; mirrors
/// the `player_board_wide_mana_spend_permission` scan), and unions each granted
/// `ManaColor` into the returned bitmask.
pub fn player_life_payment_colors(
    state: &GameState,
    player_id: PlayerId,
) -> crate::types::mana::LifePaymentColors {
    use crate::types::mana::LifePaymentColors;
    let context = StaticCheckContext {
        player_id: Some(player_id),
        ..Default::default()
    };
    let mut colors = LifePaymentColors::EMPTY;
    // CR 604.1: O(1) presence gate — no PayLifeAsColoredMana static means no grant.
    if !static_kind_present(state, StaticModeKind::PayLifeAsColoredMana) {
        return colors;
    }
    crate::game::perf_counters::record_static_full_scan();
    // CR 604.1 + CR 702.26b: `battlefield_active_statics` owns the
    // phased-out / command-zone / condition gate.
    for (obj, def) in battlefield_active_statics(state) {
        let StaticMode::PayLifeAsColoredMana { color } = def.mode else {
            continue;
        };
        if let Some(ref affected) = def.affected {
            if !static_filter_matches(state, &context, affected, obj.id) {
                continue;
            }
        }
        colors.insert(color);
    }
    colors
}

/// CR 118.1: Assemble the per-payment permission bundle for `player` —
/// the single authority for constructing a `CostPermissionContext` at every
/// cost-payment entry point (spell cast, activation, alt-cost effect).
///
/// `mana_spend_permission` is the typed concession for the specific cost
/// being paid (cast vs effect vs activation may compute this differently);
/// callers pass it in so this helper stays cost-site-agnostic.
pub fn build_cost_permission_context(
    state: &GameState,
    player_id: PlayerId,
    mana_spend_permission: Option<crate::types::mana::ManaSpendPolicy>,
) -> crate::types::mana::CostPermissionContext {
    build_cost_permission_context_for_payment(state, player_id, mana_spend_permission, None)
}

/// Resolve life substitution permissions for the exact kind of mana payment.
pub(super) fn build_cost_permission_context_for_payment(
    state: &GameState,
    player_id: PlayerId,
    mana_spend_permission: Option<crate::types::mana::ManaSpendPolicy>,
    ctx: Option<&crate::types::mana::PaymentContext<'_>>,
) -> crate::types::mana::CostPermissionContext {
    crate::types::mana::CostPermissionContext {
        mana_spend_permission,
        max_life: super::life_costs::max_phyrexian_life_payments_for_payment(state, player_id, ctx),
        life_colors: player_life_payment_colors(state, player_id),
    }
}

/// CR 104.2b: Check if a player has active `CantWinTheGame` protection.
///
/// When `true`, effect-based win attempts (CR 104.2b, e.g., "target player wins
/// the game") targeting this player must be no-ops. Per CR 104.2a, the
/// last-player-standing path is not subject to this check and is enforced
/// directly in `elimination::check_game_over`.
///
/// Checks both battlefield permanents and spell-applied transient effects
/// (e.g., a sorcery that grants all players CantWinTheGame this turn).
///
/// CR 810.8a: "If an effect says that a player can't win the game, that
/// player's team can't win the game" (the Platinum Angel / Angel's Grace
/// example: neither player on the opposing team can win while the clause
/// affects one of them). So in 2HG this is true for `player_id` if EITHER
/// `player_id` itself or their teammate has the grant — mirrors the
/// `player_has_cant_gain_life` / `player_has_cant_lose_life` teammate fold
/// below (CR 810.9g/810.9h siblings) and `sba::player_has_cant_lose`'s
/// identical CR 810.8a fold on the can't-lose side.
pub fn player_has_cant_win(state: &GameState, player_id: PlayerId) -> bool {
    cant_win_active_for(state, player_id)
        || (super::topology::has_shared_life(state, player_id)
            && super::players::teammates(state, player_id)
                .into_iter()
                .any(|teammate| cant_win_active_for(state, teammate)))
}

/// Single-player check underlying `player_has_cant_win`: does `player_id`
/// itself (battlefield permanent, command-zone emblem, or spell-applied
/// transient effect) have an active `CantWinTheGame` grant? Does NOT fold in
/// teammates — callers needing the CR 810.8a team-wide answer must go through
/// `player_has_cant_win`.
fn cant_win_active_for(state: &GameState, player_id: PlayerId) -> bool {
    check_static_ability(
        state,
        StaticMode::CantWinTheGame,
        &StaticCheckContext {
            player_id: Some(player_id),
            ..Default::default()
        },
    ) || transient_grants_static_mode_to_player(state, player_id, &StaticMode::CantWinTheGame)
}

/// Single-player check shared by `player_has_cant_gain_life` and
/// `player_has_cant_lose_life`: does `player_id` itself (battlefield permanent
/// or spell-applied transient effect) have an active static of `mode`?
fn life_lock_active_for(state: &GameState, player_id: PlayerId, mode: StaticMode) -> bool {
    check_static_ability(
        state,
        mode.clone(),
        &StaticCheckContext {
            player_id: Some(player_id),
            ..Default::default()
        },
    ) || transient_grants_static_mode_to_player(state, player_id, &mode)
}

/// CR 119.7 + CR 810.9g: Check if a player has active `CantGainLife`
/// protection.
///
/// When `true`, effects that would cause the player to gain life have no effect
/// (CR 119.7: "a replacement effect that would replace a life gain event
/// affecting that player won't do anything"). Callers must short-circuit BEFORE
/// invoking the replacement pipeline.
///
/// Checks both battlefield permanents and spell-applied transient effects. CR
/// 810.9g: "If an effect says that a player can't gain life, no player on
/// that player's team can gain life" — in team-based formats the lock also
/// propagates from either teammate.
pub fn player_has_cant_gain_life(state: &GameState, player_id: PlayerId) -> bool {
    life_lock_active_for(state, player_id, StaticMode::CantGainLife)
        || (super::topology::has_shared_life(state, player_id)
            && super::players::teammates(state, player_id)
                .into_iter()
                .any(|teammate| life_lock_active_for(state, teammate, StaticMode::CantGainLife)))
}

/// CR 119.8 + CR 810.9h: Check if a player has active `CantLoseLife`
/// protection.
///
/// When `true`, effects that would cause the player to lose life (including
/// damage-to-life-loss conversion per CR 120.3) have no effect.
///
/// Checks both battlefield permanents and spell-applied transient effects. CR
/// 810.9h: "If an effect says that a player can't lose life, no player on
/// that player's team can lose life or pay any amount of life other than 0"
/// — in team-based formats the lock also propagates from either teammate.
pub fn player_has_cant_lose_life(state: &GameState, player_id: PlayerId) -> bool {
    life_lock_active_for(state, player_id, StaticMode::CantLoseLife)
        || (super::topology::has_shared_life(state, player_id)
            && super::players::teammates(state, player_id)
                .into_iter()
                .any(|teammate| life_lock_active_for(state, teammate, StaticMode::CantLoseLife)))
}

/// CR 106.4 + CR 119.3 + CR 604.1: Whether losing unspent mana causes this
/// player to lose the same amount of life. This is an existence query so
/// multiple active Yurlok-class statics do not multiply the result.
pub fn player_unspent_mana_loss_causes_life_loss(state: &GameState, player_id: PlayerId) -> bool {
    check_static_ability(
        state,
        StaticMode::UnspentManaLossCausesLifeLoss,
        &StaticCheckContext {
            player_id: Some(player_id),
            ..Default::default()
        },
    )
}

/// CR 705.3 + CR 109.5: Whether `player_id`'s first set of coin flips each turn
/// comes up heads and is won (Edgar, King of Figaro). This is an existence
/// query, so multiple active instances fix the same set once. The per-turn
/// window itself is `GameState::players_who_flipped_coins_this_turn`, read by
/// the single flip seam in `effects::flip_coin`.
pub fn player_wins_first_coin_flip_set_each_turn(state: &GameState, player_id: PlayerId) -> bool {
    check_static_ability(
        state,
        StaticMode::WinFirstCoinFlipSetEachTurn,
        &StaticCheckContext {
            player_id: Some(player_id),
            ..Default::default()
        },
    )
}

/// CR 702.11b + CR 702.11e: Check if `player_id` may target creatures as though
/// they didn't have hexproof, including "hexproof from [quality]" variants
/// (CR 702.11e: an "as though it didn't have hexproof" effect also defeats
/// hexproof-from-quality). This is the player-scoped grant (Detection Tower
/// class — "you may target ... as though it
/// didn't have hexproof"), keyed on a battlefield `IgnoreHexproof` static with
/// NO object `affected` filter, plus the per-player transient grant.
///
/// Object-scoped `IgnoreHexproof` statics (Nowhere to Run, `affected = Some`)
/// are deliberately excluded here — they are not player grants and must not
/// widen the bypass to every target `player_id` chooses. Those are evaluated
/// per-target by [`target_ignores_hexproof`].
pub fn player_ignores_hexproof(state: &GameState, player_id: PlayerId) -> bool {
    // CR 702.11b + CR 702.11e existence gate: with no functioning `IgnoreHexproof`
    // static on the board, no player-scoped hexproof-bypass grant is possible, so skip the
    // O(battlefield) scan entirely (the O(1) presence index is precise post-flush; before
    // the first flush it is conservatively all-present and this falls through to the exact
    // scan below). Verdict-identical to the un-gated `.any()` for all inputs.
    let player_scoped_grant = static_kind_present(state, StaticModeKind::IgnoreHexproof) && {
        crate::game::perf_counters::record_static_full_scan();
        game_functioning_statics(state).any(|(obj, def)| {
            matches!(def.mode, StaticMode::IgnoreHexproof)
                && def.affected.is_none()
                && static_condition_matches_context(
                    state,
                    obj.id,
                    obj.controller,
                    def,
                    &StaticCheckContext {
                        player_id: Some(player_id),
                        ..Default::default()
                    },
                )
        })
    };
    player_scoped_grant
        || transient_grants_static_mode_to_player(state, player_id, &StaticMode::IgnoreHexproof)
}

/// CR 702.11b + CR 702.11e + CR 609.4: Whether a FUNCTIONING `IgnoreHexproof`
/// static whose `condition` currently holds and which is scoped by an object
/// `affected` filter makes `target_id` targetable, by a spell or ability
/// `source_controller` controls, as though it had no hexproof (CR 702.11e
/// extends the bypass to hexproof-from-quality).
///
/// The static's `bypass_beneficiary` decides which players the bypass serves:
///   - `None` (Nowhere to Run — "... can be the targets of spells and abilities
///     as though they didn't have hexproof", no "you control" qualifier): the
///     bypass applies to ANY targeting player. Hexproof (CR 702.11b) only ever
///     blocks the affected creature's opponents, so removing it opens the
///     matched permanents to every player.
///   - `Some(ControllerRef::You)` (Glaring Spotlight — "... spells and abilities
///     YOU CONTROL as though they didn't have hexproof"): the bypass serves only
///     the static controller's spells and abilities, so `source_controller` must
///     be that controller (CR 109.5). Any other player stays blocked by hexproof.
///
/// CR 604.1 + CR 613.1: mirrors [`player_ignores_hexproof`] — uses
/// `game_functioning_statics` (so a source whose abilities are suppressed, or a
/// phased-out / non-functioning source, grants nothing) and gates each static
/// through `static_condition_matches_context` with `target_id: Some(target_id)`
/// so an "as long as ..." condition is honored, and a condition that references
/// the would-be target (the recipient) is evaluated against that target rather
/// than skipped. Object-scoped (`affected = Some`) only; the player-scoped
/// Detection Tower form (`affected = None`) is handled by
/// [`player_ignores_hexproof`].
pub fn target_ignores_hexproof(
    state: &GameState,
    target_id: ObjectId,
    source_controller: PlayerId,
) -> bool {
    // CR 702.11b + CR 702.11e existence gate: with no functioning `IgnoreHexproof`
    // static on the board, no object-scoped hexproof-bypass grant is possible — skip the O(battlefield)
    // scan. Precise post-flush; conservatively all-present before the first flush, where it
    // falls through to the exact scan below. Verdict-identical to the un-gated `.any()`.
    if !static_kind_present(state, StaticModeKind::IgnoreHexproof) {
        return false;
    }
    crate::game::perf_counters::record_static_full_scan();
    game_functioning_statics(state).any(|(source_obj, def)| {
        matches!(def.mode, StaticMode::IgnoreHexproof)
            && def.affected.as_ref().is_some_and(|filter| {
                matches_target_filter(
                    state,
                    target_id,
                    filter,
                    &FilterContext::from_source(state, source_obj.id),
                )
            })
            // CR 609.4 + CR 109.5: honor the "you control" beneficiary qualifier.
            && ignore_hexproof_beneficiary_allows(
                state,
                def.bypass_beneficiary.as_ref(),
                source_obj.controller,
                source_controller,
            )
            && static_condition_matches_context(
                state,
                source_obj.id,
                source_obj.controller,
                def,
                &StaticCheckContext {
                    target_id: Some(target_id),
                    ..Default::default()
                },
            )
    })
}

/// CR 609.4 + CR 109.5: Whether an object-scoped `IgnoreHexproof` static with the
/// given `bypass_beneficiary` grants its bypass to a spell or ability controlled
/// by `source_controller`, given the static's controller is `static_controller`.
///
/// `None` = unrestricted (Nowhere to Run) → every player benefits. A
/// `ControllerRef` is resolved relative to the static controller (CR 109.5):
/// `You` = the static controller only; `Opponent` = that controller's opponents.
/// No printed hexproof-bypass targets any other beneficiary scope, so every other
/// `ControllerRef` fails closed — it never widens the bypass beyond what the card
/// grants.
fn ignore_hexproof_beneficiary_allows(
    state: &GameState,
    beneficiary: Option<&ControllerRef>,
    static_controller: PlayerId,
    source_controller: PlayerId,
) -> bool {
    match beneficiary {
        None => true,
        Some(ControllerRef::You) => source_controller == static_controller,
        Some(ControllerRef::Opponent) => {
            crate::game::players::is_opponent(state, static_controller, source_controller)
        }
        Some(_) => false,
    }
}

/// CR 118.3 + CR 119.4b + CR 601.2h + CR 602.2b: Check whether a static
/// ability prohibits `player_id` from paying life as a cost.
///
/// This is cost-scoped and deliberately separate from `CantLoseLife`, which
/// also prevents damage/life-loss events. Paying 0 life remains legal under
/// CR 119.4b and is handled by callers before consulting this predicate.
pub fn player_cant_pay_life_as_cost(state: &GameState, player_id: PlayerId) -> bool {
    // CR 604.1: O(1) presence gate — no CantPayCost static means no prohibition.
    if !static_kind_present(state, StaticModeKind::CantPayCost) {
        return false;
    }
    crate::game::perf_counters::record_static_full_scan();
    battlefield_active_statics(state).any(|(source_obj, def)| {
        matches!(
            &def.mode,
            StaticMode::CantPayCost {
                who,
                cost: CostPaymentProhibition::PayLife,
            } if prohibition_scope_matches_player(who, player_id, source_obj.id, state)
        )
    })
}

/// CR 118.3 + CR 601.2h + CR 602.2b: Check whether a static ability prohibits
/// `player_id` from sacrificing `object_id` as a cost.
///
/// The object filter is evaluated per candidate permanent so broad costs like
/// "sacrifice a permanent" can still be paid with legal objects outside the
/// prohibited filter (for Yasharn, lands remain legal). This is the general
/// bar (CR 701.21a) composed with the cost-only one; callers that already
/// consulted the general bar through `object_cant_be_sacrificed_by` use
/// `player_cant_pay_sacrifice_cost` directly to avoid the second scan.
pub fn player_cant_sacrifice_as_cost(
    state: &GameState,
    player_id: PlayerId,
    object_id: ObjectId,
) -> bool {
    // CR 701.21a: a general "can't sacrifice <filter>" static (Quark) also bars
    // paying a sacrifice cost with that permanent (CR 118.3).
    player_cant_sacrifice(state, player_id, object_id)
        || player_cant_pay_sacrifice_cost(state, player_id, object_id)
}

/// CR 118.3 + CR 601.2h + CR 602.2b: Check whether a `CantPayCost` static
/// ability prohibits `player_id` from sacrificing `object_id` as a cost.
///
/// Cost-scoped only: the general "can't sacrifice" bar (CR 701.21a) lives in
/// `player_cant_sacrifice` and is NOT re-scanned here, so a caller that already
/// evaluated it composes this predicate alone.
///
/// The object filter is evaluated per candidate permanent so broad costs like
/// "sacrifice a permanent" can still be paid with legal objects outside the
/// prohibited filter (for Yasharn, lands remain legal).
pub(crate) fn player_cant_pay_sacrifice_cost(
    state: &GameState,
    player_id: PlayerId,
    object_id: ObjectId,
) -> bool {
    // CR 604.1: O(1) presence gate — no CantPayCost static means no prohibition.
    if !static_kind_present(state, StaticModeKind::CantPayCost) {
        return false;
    }
    crate::game::perf_counters::record_static_full_scan();
    battlefield_active_statics(state).any(|(source_obj, def)| {
        let StaticMode::CantPayCost {
            who,
            cost: CostPaymentProhibition::Sacrifice { filter },
        } = &def.mode
        else {
            return false;
        };
        if !prohibition_scope_matches_player(who, player_id, source_obj.id, state) {
            return false;
        }
        matches_target_filter(
            state,
            object_id,
            filter,
            &FilterContext::from_source(state, source_obj.id),
        )
    })
}

/// CR 701.21a + CR 101.2: Whether a `CantSacrifice` static forbids `player_id`
/// from sacrificing `object_id`, in any context (cost or effect). Quark,
/// Humble Proprietor: "You can't sacrifice Treasure tokens."
///
/// The filter is evaluated per candidate permanent, so a broad "sacrifice a
/// permanent" instruction can still be satisfied with a legal permanent.
pub fn player_cant_sacrifice(state: &GameState, player_id: PlayerId, object_id: ObjectId) -> bool {
    // CR 604.1: O(1) presence gate — no CantSacrifice static means no prohibition.
    if !static_kind_present(state, StaticModeKind::CantSacrifice) {
        return false;
    }
    crate::game::perf_counters::record_static_full_scan();
    battlefield_active_statics(state).any(|(source_obj, def)| {
        let StaticMode::CantSacrifice { who, filter } = &def.mode else {
            return false;
        };
        prohibition_scope_matches_player(who, player_id, source_obj.id, state)
            && matches_target_filter(
                state,
                object_id,
                filter,
                &FilterContext::from_source(state, source_obj.id),
            )
    })
}

/// CR 702.16j: Check if a player has active "protection from everything".
///
/// Scans `state.transient_continuous_effects` for effects whose `affected`
/// filter pins this specific player and whose modifications include an
/// `AddKeyword { Protection(ProtectionTarget::Everything) }`. Respects the
/// optional `condition` on each transient.
///
/// This is an internal sub-query of `player_protection_from` — the new single
/// authority for player-scoped protection enforcement. This function scans only
/// the `transient_continuous_effects` table for the `Everything` arm; the
/// battlefield-static `PlayerProtection` arm is handled by `player_protection_from`.
///
/// Note: protection-from-everything uses the transient-effect table rather than
/// the battlefield-object `static_definitions` scan used by `CantGainLife`
/// etc. because a protected player can have zero permanents on the
/// battlefield (e.g., right after Teferi's Protection phases them all out).
pub fn player_has_protection_from_everything(state: &GameState, player_id: PlayerId) -> bool {
    use crate::types::ability::ContinuousModification;
    use crate::types::keywords::{Keyword, ProtectionTarget};
    for tce in &state.transient_continuous_effects {
        let TargetFilter::SpecificPlayer { id: affected_id } = tce.affected else {
            continue;
        };
        if affected_id != player_id {
            continue;
        }
        // CR 611.2b: ForAsLongAs durations re-evaluate their condition each cycle.
        // CR 611.2b + CR 611.3a: every gate of a resolution-created effect must
        // hold for it to apply; `transient_gate_conditions` is the authority over
        // which those are.
        if !crate::game::layers::transient_gate_conditions(tce)
            .all(|condition| evaluate_condition(state, condition, tce.controller, tce.source_id))
        {
            continue;
        }
        let grants_everything = tce.modifications.iter().any(|m| {
            matches!(
                m,
                ContinuousModification::AddKeyword {
                    keyword: Keyword::Protection(ProtectionTarget::Everything),
                }
            )
        });
        if grants_everything {
            return true;
        }
    }
    false
}

/// CR 702.16b + CR 702.16e + CR 702.16k: Player-bound transient protection.
///
/// Scans `state.transient_continuous_effects` for effects whose `affected` pins
/// this player and whose modifications grant `Protection(quality)` — either as
/// `AddKeyword { keyword: Protection(quality) }` (the resolution-created form:
/// Seht's Tiger, Faith's Shield, Eon Frolicker) or as
/// `AddStaticMode { mode: PlayerProtection(quality) }` (the static-shaped form
/// installed by the same binding path). The quality is matched against
/// `source` by the same characteristic matcher as permanent protection.
/// Honours the transient gates (CR 611.2b + CR 611.3a) exactly as
/// [`player_has_protection_from_everything`] does.
fn transient_player_protection_from(
    state: &GameState,
    player_id: PlayerId,
    source: crate::game::keywords::ProtectionSourceRef<'_>,
    stack_ability_controller: Option<PlayerId>,
) -> bool {
    for tce in &state.transient_continuous_effects {
        let TargetFilter::SpecificPlayer { id: affected_id } = tce.affected else {
            continue;
        };
        if affected_id != player_id {
            continue;
        }
        if !crate::game::layers::transient_gate_conditions(tce)
            .all(|condition| evaluate_condition(state, condition, tce.controller, tce.source_id))
        {
            continue;
        }
        for modification in &tce.modifications {
            let quality = match modification {
                ContinuousModification::AddKeyword {
                    keyword: Keyword::Protection(quality),
                } => quality,
                ContinuousModification::AddStaticMode {
                    mode: StaticMode::PlayerProtection(quality),
                } => quality,
                _ => continue,
            };
            if crate::game::keywords::protection_quality_matches(
                state,
                quality,
                crate::game::keywords::ProtectionBearer::Player {
                    state,
                    id: player_id,
                },
                source,
                None,
                stack_ability_controller,
            ) {
                return true;
            }
        }
    }
    false
}

/// CR 702.11c + CR 702.11d: Whether `player_id` currently has "hexproof from
/// [quality]" against `source`.
///
/// Scans player-bound transient effects for `AddKeyword { HexproofFrom(filter) }`
/// (Veil of Summer) and matches the filter against the source through
/// `keywords::source_matches_hexproof_filter`, the same filter authority the
/// object targeting path uses. There is no `StaticMode` spelling of
/// hexproof-from, so there is no static arm to mirror.
pub fn player_has_hexproof_from(
    state: &GameState,
    player_id: PlayerId,
    source: &crate::game::game_object::GameObject,
) -> bool {
    player_has_hexproof_from_source(
        state,
        player_id,
        crate::game::keywords::ProtectionSourceRef::Live(source),
    )
}

fn player_has_hexproof_from_source(
    state: &GameState,
    player_id: PlayerId,
    source: crate::game::keywords::ProtectionSourceRef<'_>,
) -> bool {
    if matches!(source, crate::game::keywords::ProtectionSourceRef::NameOnly) {
        return false;
    }
    for tce in &state.transient_continuous_effects {
        let TargetFilter::SpecificPlayer { id: affected_id } = tce.affected else {
            continue;
        };
        if affected_id != player_id {
            continue;
        }
        if !crate::game::layers::transient_gate_conditions(tce)
            .all(|condition| evaluate_condition(state, condition, tce.controller, tce.source_id))
        {
            continue;
        }
        let grants_hexproof_from = tce.modifications.iter().any(|m| match m {
            ContinuousModification::AddKeyword {
                keyword: Keyword::HexproofFrom(filter),
            } => crate::game::keywords::source_ref_matches_hexproof_filter(filter, source),
            _ => false,
        });
        if grants_hexproof_from {
            return true;
        }
    }
    false
}

/// CR 702.11c: Whether `player_id` currently has hexproof as a player.
///
/// True when a functioning `StaticMode::Hexproof` static's `affected` filter
/// matches the player (Battlefield/command-zone grantors — Sigarda's player
/// half, "You have hexproof.") or when a transient continuous effect grants
/// `AddStaticMode { Hexproof }` or `AddKeyword { Hexproof }` to that player
/// specifically. Does **not** inspect permanent-scope `Keyword::Hexproof` (that
/// is the object target path in `targeting::can_target`).
pub fn player_has_hexproof(state: &GameState, player_id: PlayerId) -> bool {
    check_static_ability(
        state,
        StaticMode::Hexproof,
        &StaticCheckContext {
            player_id: Some(player_id),
            ..Default::default()
        },
    ) || transient_grants_static_mode_to_player(state, player_id, &StaticMode::Hexproof)
}

/// CR 702.18a: Whether `player_id` currently has shroud as a player.
///
/// Symmetric to [`player_has_hexproof`] for `StaticMode::Shroud` / transient
/// `AddStaticMode { Shroud }` or `AddKeyword { Shroud }` grants. Permanent-scope shroud stays on the
/// object keyword path.
pub fn player_has_shroud(state: &GameState, player_id: PlayerId) -> bool {
    check_static_ability(
        state,
        StaticMode::Shroud,
        &StaticCheckContext {
            player_id: Some(player_id),
            ..Default::default()
        },
    ) || transient_grants_static_mode_to_player(state, player_id, &StaticMode::Shroud)
}

/// CR 702.11c + CR 702.18a + CR 702.16b: Single authority for whether a player
/// may be chosen as a target of the spell/ability identified by `source_id`.
///
/// `source_controller` is the authoritative controller of the spell or ability
/// performing the targeting (CR 601.2a / CR 115.1), which may differ from
/// `state.objects[source_id].controller` when control has changed or the source
/// object record is not the targeting actor. Invoked by every player-candidate
/// enumeration in `targeting` (typed player filters, `Any`/`add_players`, and
/// specific-player pins). Composes:
/// - Shroud — blocks **every** source (CR 702.18a), including the player's own;
/// - Hexproof — blocks only **opponents'** sources (CR 702.11c);
/// - Protection — quality match against the source (CR 702.16b / CR 702.16j).
///
/// Detection Tower–class `IgnoreHexproof` does **not** bypass player hexproof:
/// CR 702.11e speaks to choosing a *creature* as though it lacked hexproof.
pub fn player_cannot_be_targeted_by(
    state: &GameState,
    player_id: PlayerId,
    source_id: ObjectId,
    source_controller: PlayerId,
) -> bool {
    player_cannot_be_targeted_by_with_source_name(
        state,
        player_id,
        source_id,
        source_controller,
        None,
    )
}

/// CR 702.16b + CR 608.2h: Player targeting legality taking an optional source name
/// projection into account for `ProtectionTarget::ChosenCardName` (e.g. when a token
/// or Clone has departed the battlefield).
pub fn player_cannot_be_targeted_by_with_source_name(
    state: &GameState,
    player_id: PlayerId,
    source_id: ObjectId,
    source_controller: PlayerId,
    source_name: Option<&str>,
) -> bool {
    use crate::game::keywords::ProtectionSourceRef;

    let source = state
        .targeting_source_object(source_id)
        .map_or(ProtectionSourceRef::NameOnly, ProtectionSourceRef::Live);
    player_cannot_be_targeted_from(
        state,
        player_id,
        source_controller,
        source,
        source_name,
        None,
    )
}

pub(crate) fn player_cannot_be_targeted_from(
    state: &GameState,
    player_id: PlayerId,
    source_controller: PlayerId,
    source: crate::game::keywords::ProtectionSourceRef<'_>,
    source_name: Option<&str>,
    stack_ability_controller: Option<PlayerId>,
) -> bool {
    // CR 702.18a: shroud on a player — can't be the target of spells or abilities
    // from any player.
    if player_has_shroud(state, player_id) {
        return true;
    }
    // CR 702.11c: hexproof on a player — can't be the target of spells or
    // abilities opponents control. CR 102.2 / CR 102.3: "opponent" is team-aware
    // (2HG teammates are not opponents), so reuse `players::is_opponent` rather
    // than a bare `ctrl != player_id` inequality that would treat teammates as
    // opponents.
    if player_has_hexproof(state, player_id)
        && crate::game::players::is_opponent(state, player_id, source_controller)
    {
        return true;
    }
    // CR 702.11c + CR 702.11d: "hexproof from [quality]" on a player keeps that
    // player from being the target of opponents' sources with the matching
    // quality (Veil of Summer). The opponent gate uses the authoritative
    // `source_controller`, mirroring the plain-hexproof arm above; CR 702.11e's
    // IgnoreHexproof carve-out is creature-scoped and does not apply here.
    if crate::game::players::is_opponent(state, player_id, source_controller)
        && player_has_hexproof_from_source(state, player_id, source)
    {
        return true;
    }
    // CR 702.16b + CR 702.16j: protection from the source.
    player_protection_from_source(
        state,
        player_id,
        source,
        source_name,
        stack_ability_controller,
    )
}

/// CR 702.16: Single authority for player-scoped protection enforcement.
///
/// Returns `true` if `player_id` has protection from `source` (identified by
/// `source` ObjectId). Consulted by targeting (via [`player_cannot_be_targeted_by`],
/// CR 702.16b) and damage prevention (CR 702.16e + CR 615.1).
///
/// Short-circuits on `player_has_protection_from_everything` (the transient-
/// effect `Everything` authority, CR 702.16j), then scans battlefield/command-
/// zone `PlayerProtection` statics — e.g. Serra's Emissary's "You ... have
/// protection from the chosen card type." `source` is `None` for queries with
/// no concrete source object; only the `Everything` short-circuit can fire then.
pub fn player_protection_from(
    state: &GameState,
    player_id: PlayerId,
    source: Option<ObjectId>,
) -> bool {
    player_protection_from_with_source_name(state, player_id, source, None)
}

/// CR 702.16 + CR 608.2h: [`player_protection_from`] with an explicit source name
/// override for `ProtectionTarget::ChosenCardName`.
pub fn player_protection_from_with_source_name(
    state: &GameState,
    player_id: PlayerId,
    source: Option<ObjectId>,
    source_name: Option<&str>,
) -> bool {
    player_protection_from_object_with_source_name(
        state,
        player_id,
        source.and_then(|id| state.targeting_source_object(id)),
        source_name,
    )
}

/// CR 702.16 + CR 614.12: [`player_protection_from`] against an explicitly
/// supplied source object.
///
/// Every source-side read in this authority is a characteristic read (card type
/// for CR 702.16 + CR 205.2, controller for CR 702.16k), so a source that is not
/// yet the object stored under its id — a meld or liminal ENTRANT, whose id still
/// holds the pre-entry component — must be read from its projection instead of
/// from `state.objects`. `None` means "no concrete source object", for which only
/// the CR 702.16j `Everything` short-circuit can fire.
pub fn player_protection_from_object(
    state: &GameState,
    player_id: PlayerId,
    source: Option<&crate::game::game_object::GameObject>,
) -> bool {
    player_protection_from_object_with_source_name(state, player_id, source, None)
}

/// CR 702.16 + CR 614.12 + CR 608.2h: [`player_protection_from_object`] with an explicit
/// source name override for `ProtectionTarget::ChosenCardName`.
pub fn player_protection_from_object_with_source_name(
    state: &GameState,
    player_id: PlayerId,
    source: Option<&crate::game::game_object::GameObject>,
    source_name: Option<&str>,
) -> bool {
    use crate::game::keywords::ProtectionSourceRef;

    player_protection_from_source(
        state,
        player_id,
        source.map_or(ProtectionSourceRef::NameOnly, ProtectionSourceRef::Live),
        source_name,
        None,
    )
}

fn player_protection_from_source(
    state: &GameState,
    player_id: PlayerId,
    source: crate::game::keywords::ProtectionSourceRef<'_>,
    source_name: Option<&str>,
    stack_ability_controller: Option<PlayerId>,
) -> bool {
    use crate::game::keywords::{
        protection_quality_matches, source_ref_matches_card_type, ProtectionBearer,
        ProtectionSourceRef,
    };
    use crate::types::keywords::ProtectionTarget;

    // CR 702.16j: protection from everything covers every source.
    if player_has_protection_from_everything(state, player_id) {
        return true;
    }
    let source_name = match source {
        ProtectionSourceRef::Lki(lki) => Some(lki.name.as_str()),
        _ => source_name,
    };
    if matches!(source, ProtectionSourceRef::NameOnly)
        && source_name.is_none()
        && stack_ability_controller.is_none()
    {
        return false;
    }
    // CR 702.16b + CR 702.16e + CR 702.16c: a resolution-created "you gain
    // protection from [quality]" (Seht's Tiger, Faith's Shield) or "protection
    // from that player" (Eon Frolicker) is a player-bound transient effect, not
    // a battlefield static; read it before the static scan so targeting, damage
    // prevention and Aura legality all see it through this one authority.
    if transient_player_protection_from(state, player_id, source, stack_ability_controller) {
        return true;
    }
    let context = StaticCheckContext {
        player_id: Some(player_id),
        ..Default::default()
    };
    // CR 702.16: O(1) presence gate on the battlefield/command-zone PlayerProtection
    // authority ONLY. The `Everything` transient-effect authority is handled by the
    // short-circuit above (a separate authority the index does not fold), so wrap the
    // loop rather than early-returning.
    if static_kind_present(state, StaticModeKind::PlayerProtection) {
        crate::game::perf_counters::record_static_full_scan();
        // CR 114.4: Abilities of emblems function in the command zone.
        for (src_obj, def) in game_functioning_statics(state) {
            let StaticMode::PlayerProtection(ref target) = def.mode else {
                continue;
            };
            if let Some(ref affected) = def.affected {
                if !static_filter_matches(state, &context, affected, src_obj.id) {
                    continue;
                }
            }
            if !static_condition_matches_context(
                state,
                src_obj.id,
                src_obj.controller,
                def,
                &context,
            ) {
                continue;
            }
            let protects = match target {
                // CR 702.16j: handled by the short-circuit above.
                ProtectionTarget::Everything => false,
                // CR 702.16 + CR 205.2: protection from the card type
                // chosen as the granting permanent (e.g. Serra's Emissary) entered.
                ProtectionTarget::ChosenCardType => src_obj
                    .chosen_card_type()
                    .and_then(|ct| ct.protection_quality_str())
                    .is_some_and(|quality| source_ref_matches_card_type(source, quality)),
                // CR 702.16a + CR 702.16e + CR 608.2h + CR 201.2: protection from the card name
                // chosen as the granting permanent (e.g. Runed Halo) entered. Evaluates against
                // the effective source name (LKI name for departed sources, live object name
                // for live sources).
                ProtectionTarget::ChosenCardName => {
                    src_obj.chosen_card_name().is_some_and(|chosen| {
                        crate::game::filter::source_has_chosen_name(
                            source.live(),
                            source_name,
                            chosen,
                        )
                    })
                }
                // CR 702.16 + CR 702.16k: every concrete quality ("protection
                // from Salamanders" — Gor Muldrak; "protection from each of your
                // opponents" — Absolute Virtue) is matched by the same
                // characteristic authority the object path uses, with this
                // player as the protected bearer.
                ProtectionTarget::Color(_)
                | ProtectionTarget::CardType(_)
                | ProtectionTarget::Quality(_)
                | ProtectionTarget::Multicolored
                | ProtectionTarget::ChosenColor
                | ProtectionTarget::ChosenPlayer
                | ProtectionTarget::Filter(_)
                | ProtectionTarget::FromPlayer(_)
                | ProtectionTarget::RingBearers
                | ProtectionTarget::EachColor(_) => protection_quality_matches(
                    state,
                    target,
                    ProtectionBearer::Player {
                        state,
                        id: player_id,
                    },
                    source,
                    source_name,
                    stack_ability_controller,
                ),
            };
            if protects {
                return true;
            }
        }
    }
    false
}

/// CR 702.16 + CR 615.13 (Matt R8-F1): the resolved quality of the FIRST
/// player-scope protection ability sheltering `player_id` from `source`.
/// First-match-wins like the object path: the damage gate claims each event
/// for this ability, and the batch tally keys by this quality plus the
/// recipient, so disjoint abilities publish separate applications. CR 702.16i:
/// "protection from each of your opponents" resolves to the CONCRETE opponent,
/// so simultaneous hits from two opponents are two applications.
pub fn preventing_player_protection_quality(
    state: &GameState,
    player_id: PlayerId,
    source: Option<ObjectId>,
    source_incarnation: Option<u64>,
    source_name: Option<&str>,
) -> Option<crate::types::keywords::MatchedProtectionQuality> {
    all_preventing_player_protection_qualities(
        state,
        player_id,
        source,
        source_incarnation,
        source_name,
    )
    .into_iter()
    .next()
}

/// CR 616.1 (Matt R10-F1): EVERY resolved quality sheltering `player_id`
/// from `source`, in scan order, deduplicated. Same-quality grants from the
/// SAME opponent collapse to one entry (unobservable distinction — both key
/// the same tally entry); CR 702.16i resolves different opponents to distinct
/// `Player` keys, so their simultaneous hits stay separate applications.
/// The single-match fns delegate to this enumeration's head.
pub fn all_preventing_player_protection_qualities(
    state: &GameState,
    player_id: PlayerId,
    source: Option<ObjectId>,
    source_incarnation: Option<u64>,
    source_name: Option<&str>,
) -> Vec<crate::types::keywords::MatchedProtectionQuality> {
    all_matching_player_protections(state, player_id, source, source_incarnation, source_name)
}

/// CR 108.4a + CR 109.4 + CR 702.16k: the controller a source stands behind.
/// A card outside the battlefield and stack has no controller (CR 109.4), so
/// anything asking for it uses the owner (CR 108.4a); CR 702.16k
/// independently gives "protection from [a player]" reach over every object
/// that player owns and no other player controls, which an owner read
/// satisfies for a discarded channel card. For a channeled card the activator
/// is its owner, so the owner equals the ability's controller here; other
/// routes (a stolen card discarded as a cost) are out of scope.
///
/// CR 400.7 + CR 608.2h: applies only to the fail-closed name-only read — a
/// pinned incarnation with no live match and no exit last-known information,
/// and no latched name. `zones::apply_zone_exit_cleanup`'s `capture_exit_lki`
/// records an exit snapshot for every departure from Battlefield, Exile, and
/// Graveyard, and for a Stack departure unless the incarnation already has
/// one, so `NameOnly` with a live storage object of a different incarnation
/// means no exit snapshot exists for the pinned incarnation: it left a zone
/// `capture_exit_lki` does not record (the witnessed case is a Channel card
/// discarded from hand), so its controller cannot be read. The storage object
/// under the same
/// `ObjectId` is the same card, whose owner never changes, so a pinned hand
/// incarnation reanimated by Shallow Grave in response to its Channel ability
/// still answers with its owner.
fn hidden_zone_source_owner(
    state: &GameState,
    source: Option<ObjectId>,
    source_ref: crate::game::keywords::ProtectionSourceRef<'_>,
    source_name: Option<&str>,
) -> Option<PlayerId> {
    if !matches!(
        source_ref,
        crate::game::keywords::ProtectionSourceRef::NameOnly
    ) || source_name.is_some()
    {
        return None;
    }
    let object = state.objects.get(&source?)?;
    Some(object.owner)
}

/// Collecting authority behind the single-match fns: every resolved
/// quality, `Everything` first, then granting statics in scan order,
/// deduplicated. CR 702.16i: a player-level opponent protection emits the
/// concrete opposing controller, never a shared scope, so the batch tally can
/// distinguish two opponents.
fn all_matching_player_protections(
    state: &GameState,
    player_id: PlayerId,
    source: Option<ObjectId>,
    source_incarnation: Option<u64>,
    source_name: Option<&str>,
) -> Vec<crate::types::keywords::MatchedProtectionQuality> {
    use crate::game::keywords::matching_card_type_quality;
    use crate::game::keywords::ProtectionSourceRef;
    use crate::types::ability::ControllerRef;
    use crate::types::keywords::{
        Keyword, MatchedProtectionQuality, ProtectionPlayerScope, ProtectionTarget,
    };

    let mut out = Vec::new();
    // CR 702.16j: protection from everything covers every source.
    if player_has_protection_from_everything(state, player_id) {
        out.push(MatchedProtectionQuality::Everything);
    }
    // CR 702.16 + CR 608.2h + CR 400.7: match against the source's
    // original incarnation — the live object only while it is still that
    // incarnation, else its exit last-known information (a ceased token
    // still has a name, colors, types, and controller), else the event's
    // latched name alone.
    // A departed source must never silently lose name protection (Runed Halo
    // over a dead Clone keeps stopping that name).
    let source_ref = crate::game::keywords::protection_source(state, source, source_incarnation);
    // CR 108.4a + CR 109.4 + CR 702.16k: resolved once for both the transient
    // and static arms below, so a hidden-zone source answers the same
    // controller on every path.
    let hidden_zone_owner = hidden_zone_source_owner(state, source, source_ref, source_name);
    // CR 702.16b + CR 702.16e: resolution-created "you gain protection from
    // [quality]" (Seht's Tiger, Faith's Shield) and "protection from that
    // player" (Eon Frolicker) are player-bound transient grants, not
    // battlefield statics. Resolve each through the shared protection
    // authority for the protected player, so damage routing and targeting
    // cannot disagree.
    for tce in &state.transient_continuous_effects {
        let TargetFilter::SpecificPlayer { id: affected_id } = tce.affected else {
            continue;
        };
        if affected_id != player_id {
            continue;
        }
        if !crate::game::layers::transient_gate_conditions(tce)
            .all(|condition| evaluate_condition(state, condition, tce.controller, tce.source_id))
        {
            continue;
        }
        for modification in &tce.modifications {
            let quality = match modification {
                ContinuousModification::AddKeyword {
                    keyword: Keyword::Protection(quality),
                } => quality,
                ContinuousModification::AddStaticMode {
                    mode: StaticMode::PlayerProtection(quality),
                } => quality,
                _ => continue,
            };
            if let Some(resolved) =
                crate::game::keywords::matching_protection_quality_with_controller(
                    state,
                    quality,
                    crate::game::keywords::ProtectionBearer::Player {
                        state,
                        id: player_id,
                    },
                    Some(source_ref),
                    source_name,
                    hidden_zone_owner.or_else(|| source_ref.controller()),
                )
                .map(crate::game::keywords::ProtectionMatch::prevention_key)
            {
                if !out.contains(&resolved) {
                    out.push(resolved);
                }
            }
        }
    }
    let context = StaticCheckContext {
        player_id: Some(player_id),
        ..Default::default()
    };
    // CR 702.16: O(1) presence gate on the battlefield/command-zone PlayerProtection
    // authority ONLY. The `Everything` transient-effect authority is handled by the
    // short-circuit above (a separate authority the index does not fold), so wrap the
    // loop rather than early-returning.
    if static_kind_present(state, StaticModeKind::PlayerProtection) {
        crate::game::perf_counters::record_static_full_scan();
        // CR 114.4: Abilities of emblems function in the command zone.
        for (src_obj, def) in game_functioning_statics(state) {
            let StaticMode::PlayerProtection(ref target) = def.mode else {
                continue;
            };
            if let Some(ref affected) = def.affected {
                if !static_filter_matches(state, &context, affected, src_obj.id) {
                    continue;
                }
            }
            if !static_condition_matches_context(
                state,
                src_obj.id,
                src_obj.controller,
                def,
                &context,
            ) {
                continue;
            }
            let matched = match target {
                // CR 702.16j: handled by the short-circuit above.
                ProtectionTarget::Everything => None,
                // CR 702.16 + CR 205.2: protection from the card type
                // chosen as the granting permanent (e.g. Serra's Emissary) entered.
                ProtectionTarget::ChosenCardType => src_obj
                    .chosen_card_type()
                    .and_then(|ct| ct.protection_quality_str())
                    .and_then(|quality| {
                        matching_card_type_quality(
                            source_ref.core_types(),
                            source_ref.subtypes(),
                            quality,
                        )
                    }),
                // CR 702.16a + CR 702.16e + CR 608.2h + CR 201.2: protection from the card name
                // chosen as the granting permanent (e.g. Runed Halo) entered.
                ProtectionTarget::ChosenCardName => src_obj
                    .chosen_card_name()
                    .filter(|chosen| {
                        crate::game::filter::source_has_chosen_name(
                            source_ref.live(),
                            source_name,
                            chosen,
                        )
                    })
                    .map(|chosen| {
                        MatchedProtectionQuality::ChosenName(crate::game::keywords::fnv1a_64(
                            chosen.as_bytes(),
                        ))
                    }),
                // CR 702.16k: "Protection from [a player]" at the player level — the
                // protected player has protection from each object the specified
                // player(s) control. CR 702.16i + CR 102.3: "each of your
                // opponents" excludes teammates.
                ProtectionTarget::FromPlayer(scope) => {
                    // CR 608.2h: live controller, else last-known. CR 108.4a +
                    // CR 109.4 + CR 702.16k: a hidden-zone source has no
                    // controller and its owner answers; otherwise unknown
                    // fails closed.
                    let controller = match source_ref {
                        ProtectionSourceRef::Live(object) => Some(object.controller),
                        ProtectionSourceRef::Lki(lki) => Some(lki.controller),
                        ProtectionSourceRef::NameOnly => hidden_zone_owner,
                    };
                    controller.and_then(|controller| match scope {
                        // CR 702.16i: "protection from each of your opponents"
                        // resolves to the concrete opponent per application, so
                        // two opponents' simultaneous hits stay distinct.
                        ControllerRef::Opponent => {
                            crate::game::players::is_opponent(state, player_id, controller)
                                .then_some(MatchedProtectionQuality::Player(controller))
                        }
                        ControllerRef::You => (controller == player_id).then_some(
                            MatchedProtectionQuality::FromPlayer(ProtectionPlayerScope::You),
                        ),
                        // Target/chosen player refs have no static context here —
                        // fail closed (the parser never emits them for protection).
                        _ => None,
                    })
                }
                // Truly inert at the player level — no card grants these qualities to
                // a player; object-level grants of these qualities flow through the
                // `AddKeyword(Protection)` continuous path, not `PlayerProtection`.
                ProtectionTarget::ChosenColor
                | ProtectionTarget::ChosenPlayer
                | ProtectionTarget::Color(_)
                | ProtectionTarget::Multicolored
                | ProtectionTarget::Quality(_)
                | ProtectionTarget::CardType(_)
                | ProtectionTarget::Filter(_) => None,
                // CR 702.16i: no card grants a color-set protection to a player;
                // inert like the arms above (no quality to resolve). Object-level
                // sets expand through `keywords::resolve_granted_protection`.
                ProtectionTarget::EachColor(_) => None,
                // CR 701.54b: the designation reads the same way for a player
                // bearer as for an object (`keywords::matching_protection_quality`).
                ProtectionTarget::RingBearers => {
                    crate::game::keywords::matching_protection_quality(
                        state,
                        target,
                        crate::game::keywords::ProtectionBearer::Player {
                            state,
                            id: player_id,
                        },
                        source_ref,
                        source_name,
                    )
                }
            };
            if let Some(quality) = matched {
                if !out.contains(&quality) {
                    out.push(quality);
                }
            }
        }
    }
    out
}

/// Allocation-free equivalent of `check_static_ability` for
/// `StaticMode::Other(String)` variants. Scans battlefield + command zone
/// for a static whose mode is `Other(s)` with `s == name`, whose `affected`
/// filter matches the given context, and whose `condition` (if any) is true.
///
/// Also scans `state.transient_continuous_effects` for player-scoped
/// transients whose modifications include `AddStaticMode { mode: Other(name) }`
/// — this is the spell/activated-ability-applied form of the same prohibition
/// (Pardic Miner's "Target player can't play lands this turn" registers a
/// `SpecificPlayer { id }`-bound TCE; the static form scanned above lives on
/// a battlefield permanent's `static_definitions`). Mirrors the dual scan
/// pattern in `player_has_protection_from_everything` (CR 702.16j) — both
/// scopes must be consulted because the source object of a sacrifice-cost
/// activated ability has left the battlefield by resolution and so cannot
/// be found by `game_functioning_statics`.
///
/// Used for the prohibition-family statics (`CantBeSacrificed`, etc.) where
/// constructing `StaticMode::Other(name.to_string())` on every call would
/// allocate in potentially hot paths (damage resolution, sacrifice loops).
fn check_static_other_by_name(state: &GameState, name: &str, context: &StaticCheckContext) -> bool {
    // CR 604.1: O(1) presence gate on the battlefield/command-zone `Other` static
    // authority ONLY. The `transient_grants_other_static_to_context` fall-through below
    // is a separate authority the index does not fold, so wrap the loop rather than
    // early-returning.
    if static_kind_present(state, StaticModeKind::Other) {
        crate::game::perf_counters::record_static_full_scan();
        // CR 114.4: Abilities of emblems function in the command zone.
        // Functioning gate is applied before context-specific condition evaluation.
        for (source_obj, def) in game_functioning_statics(state) {
            match &def.mode {
                StaticMode::Other(s) if s == name => {}
                _ => continue,
            }
            if let Some(ref affected) = def.affected {
                if !static_filter_matches(state, context, affected, source_obj.id) {
                    continue;
                }
            }
            if !static_condition_matches_context(
                state,
                source_obj.id,
                source_obj.controller,
                def,
                context,
            ) {
                continue;
            }
            // CR 101.2 + CR 109.5 + CR 115.10: per-affected-player applicability
            // gate — the same read `check_static_ability` performs for typed
            // prohibition modes. An `Other` static carrying a per-player
            // relative-count predicate (Ward of Bones: "each opponent who controls
            // more lands than you can't play lands" → `CantPlayLand` +
            // `per_player_condition`) applies to the queried player ONLY when that
            // predicate holds for them. Evaluated against the affected player
            // (target-owner, else the queried `player_id`) with `ScopedPlayer`
            // bound to them and "you" to the source's controller. Fail closed when
            // no affected player is in context so an under-specified query never
            // over-applies the prohibition.
            if let Some(ref cond) = def.per_player_condition {
                let affected_player = context
                    .target_id
                    .and_then(|id| state.objects.get(&id))
                    .map(|o| o.controller)
                    .or(context.player_id);
                match affected_player {
                    Some(p) => {
                        if !crate::game::restrictions::evaluate_condition(
                            state,
                            p,
                            source_obj.id,
                            cond,
                        ) {
                            continue;
                        }
                    }
                    None => continue,
                }
            }
            return true;
        }
    }
    transient_grants_other_static_to_context(state, name, context)
}

/// CR 611.1 + CR 611.2c: Scan `state.transient_continuous_effects` for an effect
/// whose `affected` filter pins the context's player or object and whose
/// modifications grant `StaticMode::Other(name)` via `AddStaticMode`.
///
/// This is the spell/ability-applied counterpart to the
/// `game_functioning_statics` scan in `check_static_other_by_name`. A
/// transient continuous effect created by an activated ability (Pardic Miner)
/// or instant survives the source object's zone change (CR 400.7), so it must
/// be queried from the state-level TCE table rather than the per-object
/// `static_definitions`. Mirrors the dual-scan pattern in
/// `player_has_protection_from_everything` (CR 702.16j).
fn transient_grants_other_static_to_context(
    state: &GameState,
    name: &str,
    context: &StaticCheckContext,
) -> bool {
    for tce in &state.transient_continuous_effects {
        // CR 611.2c: The set of objects/players a transient continuous effect
        // affects is determined at registration; here we just confirm the bound
        // filter pins the context. The typical shape is a `SpecificObject` /
        // `SpecificPlayer` registration (player-scoped registration via
        // `register_transient_effect` fans `TargetFilter::Player` broadcasts
        // out into one per-player `SpecificPlayer` TCE), but the broadcast
        // `Player` variant is also matched defensively here so any call site
        // that registers a raw all-players TCE without fan-out (e.g. future
        // "Players can't play lands this turn" instants) is still observable
        // to player-scoped runtime queries.
        let pins_context = match (&tce.affected, context.target_id, context.player_id) {
            (TargetFilter::SpecificObject { id }, Some(target), _) => *id == target,
            (TargetFilter::SpecificPlayer { id }, _, Some(player)) => *id == player,
            (TargetFilter::Player, _, Some(_)) => true,
            _ => continue,
        };
        if !pins_context {
            continue;
        }
        // CR 611.2b: ForAsLongAs durations re-evaluate their condition each cycle.
        // CR 611.2b + CR 611.3a: every gate of a resolution-created effect must
        // hold for it to apply; `transient_gate_conditions` is the authority over
        // which those are.
        if !crate::game::layers::transient_gate_conditions(tce)
            .all(|condition| evaluate_condition(state, condition, tce.controller, tce.source_id))
        {
            continue;
        }
        let grants_named_other = tce.modifications.iter().any(|m| {
            matches!(
                m,
                ContinuousModification::AddStaticMode {
                    mode: StaticMode::Other(s),
                } if s == name
            )
        });
        if grants_named_other {
            return true;
        }
    }
    false
}

pub(crate) fn static_condition_matches_context(
    state: &GameState,
    source_id: ObjectId,
    controller: PlayerId,
    def: &crate::types::ability::StaticDefinition,
    context: &StaticCheckContext,
) -> bool {
    def.condition.as_ref().is_none_or(|condition| {
        // CR 611.3a: the affected object is the recipient anchor.
        // CR 508.1c: the attack target under validation is the declaration-time
        // defending-player anchor — carried here so a condition needing it can
        // answer BEFORE CR 508.1k records the attacker in `state.combat`.
        let anchors = match context.target_id {
            Some(recipient) => ConditionContext::recipient(recipient),
            None => ConditionContext::NONE,
        }
        .with_declared_attack(context.attack_target);
        evaluate_condition_with_context(state, condition, controller, source_id, anchors)
    })
}

/// CR 702.122d: Returns true when the creature has an active "can't crew Vehicles" static.
pub fn object_has_cant_crew(state: &GameState, object_id: ObjectId) -> bool {
    state.objects.get(&object_id).is_some_and(|obj| {
        super::functioning_abilities::active_static_definitions(state, obj)
            .any(|def| def.mode == StaticMode::CantCrew)
    })
}

/// CR 702.122a / 702.171a / 702.184c: The power a creature contributes toward a
/// crew / saddle / station cost, after applying any active `CrewContribution`
/// static whose action list contains `action`. "Using its toughness rather than
/// its power" substitutes the creature's toughness for its base power; "as
/// though its power were N greater" adds N. Multiple deltas accumulate. The
/// result is clamped to 0, matching the plain `power.unwrap_or(0).max(0)` it
/// replaces.
///
/// This is the i32 reading for crew/saddle thresholds, the crew prompt and AI;
/// Station reads the exact value (`object_crew_power_contribution_exact`).
pub fn object_crew_power_contribution(
    state: &GameState,
    object_id: ObjectId,
    action: CrewAction,
) -> i32 {
    u32_to_i32_saturating(object_crew_power_contribution_exact(
        state, object_id, action,
    ))
}

/// CR 702.184a + CR 702.184c: the exact number a creature contributes to a
/// crew, saddle or station action — its power, or the characteristic a
/// static ability names, plus every delta — floored at 0.
///
/// For Station the floor matches the rules: the value is the number of charge
/// counters an effect puts, and CR 107.1b says "If a calculation that would
/// determine the result of an effect yields a negative number, zero is used
/// instead." For Crew and Saddle the floor is existing engine behaviour that
/// departs from the rules: CR 702.122a and CR 702.171a compare the total power
/// of the tapped creatures, and CR 107.1b says "If a calculation or comparison
/// needs to use a negative value, it does so," so a negative-power creature
/// lowers that signed total.
pub(crate) fn object_crew_power_contribution_exact(
    state: &GameState,
    object_id: ObjectId,
    action: CrewAction,
) -> u32 {
    let Some(obj) = state.objects.get(&object_id) else {
        return 0;
    };
    let mut base = i64::from(obj.power(Reader::Keyword).unwrap_or(0));
    let mut delta = 0i64;
    for def in super::functioning_abilities::active_static_definitions(state, obj) {
        if let StaticMode::CrewContribution { kind, actions } = &def.mode {
            if !actions.contains(&action) {
                continue;
            }
            match kind {
                CrewContributionKind::ToughnessInsteadOfPower => {
                    base = i64::from(obj.toughness(Reader::Keyword).unwrap_or(0));
                }
                CrewContributionKind::PowerDelta { delta: d } => {
                    delta = delta.saturating_add(i64::from(*d));
                }
            }
        }
    }
    i64_to_u32_saturating(base.saturating_add(delta))
}

/// Check if a static ability named `name` applies to a specific object
/// (target-scoped query). Used for object-targeted prohibitions like
/// `CantBeSacrificed`, `CantBeEnchanted`, `CantTransform`, etc.
pub fn object_has_static_other(state: &GameState, object_id: ObjectId, name: &str) -> bool {
    check_static_other_by_name(
        state,
        name,
        &StaticCheckContext {
            target_id: Some(object_id),
            ..Default::default()
        },
    )
}

/// CR 109.5 + CR 701.21a: actor-aware object sacrifice prohibition — the
/// single legality authority for "can't be sacrificed" shared by selection
/// (`find_eligible_sacrifice_targets`), cost guards, and execution
/// (`sacrifice_permanent`). Permanents that are named together for one payment are
/// asked about before the first of them leaves and then moved without asking again
/// (`sacrifice_payment_member`, `consult_sacrifice_payment_member`). A spell asks again
/// for each of its payments, and a mana ability or a cost that asks for one permanent
/// per prompt (Ward, Hecatomb, Sphinx's Herald) for each permanent.
///
/// A resolution-created "you can't sacrifice those <objects>" (Call for Aid)
/// binds its "you" to the installing caster (CR 109.5): the installed TCE
/// carries the resolved caster as its `bound_actor`, and the layer-6 graft
/// copies it onto the grafted def's `source_controller` anchor — only that
/// player is barred, and a later controller may sacrifice the same object.
/// Object characteristics ("~ can't be sacrificed" printed, "this permanent
/// can't be sacrificed" granted — Stilt-Man) carry no binding and bar every
/// actor.
///
/// The TCE scan below answers only for a restriction the resolved spell states.
/// That lasts as long as the spell says, whatever abilities the object loses
/// (CR 611.2a), and it bars payment before the layer pass installs its graft.
/// An ability the object "gains" (CR 113.10) ends when a later effect removes
/// it (CR 613.1f + CR 613.7), so a stored grant never answers by itself: while
/// the layers are not applied yet, it makes the functioning-defs scan read a
/// copy that has them applied. Both scans consult the SAME stored binding, so
/// exactly the actor-bound graft is exempted for other actors while an
/// independent object-wide grant on the same object keeps barring them.
///
/// A player-scoped `CantSacrifice` static (Quark, Humble Proprietor: "You can't
/// sacrifice Treasure tokens.") bars its scoped actors for the permanents its
/// filter matches; it is checked first, through `player_cant_sacrifice`.
pub(crate) fn object_cant_be_sacrificed_by(
    state: &GameState,
    actor: PlayerId,
    object_id: ObjectId,
) -> bool {
    // CR 701.21a + CR 101.2: a player-scoped "can't sacrifice <filter>" static
    // (Quark, Humble Proprietor) bars its scoped actors from sacrificing the
    // matching permanents. It joins the object bars below so selection pools,
    // cost guards and execution (`sacrifice_permanent`) all see one answer.
    if player_cant_sacrifice(state, actor, object_id) {
        return true;
    }
    let mode = StaticMode::Other("CantBeSacrificed".to_string());
    let pins_object = |tce: &crate::types::game_state::TransientContinuousEffect| -> bool {
        matches!(
            &tce.affected,
            TargetFilter::SpecificObject { id: pinned, .. } if *pinned == object_id
        )
    };
    // The live restriction can already bar payment before the layer pass
    // installs the recipient's functioning definition.
    let tce_bars = |tce: &crate::types::game_state::TransientContinuousEffect| -> bool {
        if !pins_object(tce) {
            return false;
        }
        // CR 611.2b + CR 611.3a: every gate of a resolution-created effect
        // must hold for it to apply — same authority
        // (`transient_gate_conditions`) as `transient_grants_other_static_to_context`.
        if !crate::game::layers::transient_gate_conditions(tce)
            .all(|condition| evaluate_condition(state, condition, tce.controller, tce.source_id))
        {
            return false;
        }
        tce.modifications.iter().any(|modification| {
            matches!(
                modification,
                ContinuousModification::AddStaticMode { mode: granted }
                    if *granted == mode && tce.bound_actor.is_none_or(|bound| bound == actor)
            )
        })
    };
    // Live-TCE scan: an installer-bound TCE bars only its bound actor; an
    // unbound (object-wide) TCE bars every actor. CR 701.21a already
    // restricts every sacrifice to the object's controller, so
    // installer-scoping here never frees a legal sacrifice — it only frees
    // players the prohibition never named.
    for tce in state.transient_continuous_effects.iter() {
        if tce_bars(tce) {
            return true;
        }
    }
    // CR 113.10 + CR 613.1f: a granted ability bars the sacrifice only while
    // the object has it, and until the layers are applied `state` may show
    // neither the ability (Stilt-Man) nor its removal (Dress Down after Jon
    // Irenicus). So an object with such a stored grant is read on a copy with
    // the layers applied. This runs once per candidate permanent, so every
    // other call reads `state` itself.
    let mut scratch;
    let state = if state.layers_dirty.is_dirty()
        && state.transient_continuous_effects.iter().any(|tce| {
            pins_object(tce)
                && tce.modifications.iter().any(|modification| {
                    matches!(
                        modification,
                        ContinuousModification::GrantStaticAbility { definition }
                            if definition.mode == mode
                    )
                })
        }) {
        scratch = state.clone();
        crate::game::layers::flush_layers(&mut scratch);
        &scratch
    } else {
        state
    };
    // Functioning-defs scan: each graft carries its own exact provenance
    // (`source_controller`, stamped by the layer-6 arm from the backing
    // TCE), so the exemption applies graft-by-graft — an installer-bound
    // graft frees other actors while an independent object-wide grant on
    // the same object keeps barring them. A printed def (present in the
    // graft-free `base_static_definitions` baseline) always binds. This must
    // NOT be `object_has_static_other` or `check_static_ability`: both read
    // the live slot actor-blind, which would re-bar players the binding
    // just cleared.
    let context = StaticCheckContext {
        target_id: Some(object_id),
        ..Default::default()
    };
    let mut functioning = crate::game::functioning_abilities::game_functioning_statics(state);
    functioning.any(|(obj, def)| {
        def.mode == mode
            && static_ability_match_applies(state, &mode, &context, obj, def)
            && (obj.base_static_definitions.contains(def)
                || def.source_controller.is_none_or(|bound| bound == actor))
    })
}

/// Check if a static ability named `name` applies to a specific player
/// (player-scoped query). Used for player-targeted prohibitions like
/// `CantPlayLand`, `CantShuffle`.
pub fn player_has_static_other(state: &GameState, player_id: PlayerId, name: &str) -> bool {
    check_static_other_by_name(
        state,
        name,
        &StaticCheckContext {
            player_id: Some(player_id),
            ..Default::default()
        },
    )
}

/// Check if a static ability's affected filter matches the check context.
pub(crate) fn static_filter_matches(
    state: &GameState,
    context: &StaticCheckContext,
    filter: &TargetFilter,
    source_id: ObjectId,
) -> bool {
    if let Some(target_id) = context.target_id {
        return matches_target_filter(
            state,
            target_id,
            filter,
            &FilterContext::from_source(state, source_id),
        );
    }

    if let Some(player_id) = context.player_id {
        // For player-targeted checks, we still use the string-based player filter.
        // TargetFilter::Player variant just returns false for object matching,
        // so we need to check if this is a player-affecting filter.
        let source_controller = state.objects.get(&source_id).map(|o| o.controller);
        match filter {
            TargetFilter::Any => return true,
            TargetFilter::Player => {
                // All players match
                return true;
            }
            // CR 303.4e + CR 702.5d: Player Auras scope player-targeted static
            // checks (e.g. Grievous Wound's "enchanted player can't gain life")
            // to the attached player only.
            TargetFilter::AttachedTo => {
                return state.objects.get(&source_id).is_some_and(|source| {
                    match source.attached_to {
                        Some(crate::game::game_object::AttachTarget::Player(pid)) => {
                            pid == player_id
                        }
                        Some(crate::game::game_object::AttachTarget::Object(target_id)) => state
                            .objects
                            .get(&target_id)
                            .is_some_and(|enchanted| enchanted.controller == player_id),
                        None => false,
                    }
                });
            }
            TargetFilter::Controller => return source_controller == Some(player_id),
            TargetFilter::Typed(TypedFilter { controller, .. }) => {
                if let Some(ctrl) = controller {
                    return match ctrl {
                        crate::types::ability::ControllerRef::You => {
                            source_controller == Some(player_id)
                        }
                        // CR 102.2 / CR 102.3: "each opponent" is team-aware. In a
                        // multiplayer team game (e.g. Two-Headed Giant) a player's
                        // opponents are only players NOT on their team, so a naive
                        // `source_controller != player_id` inequality wrongly treats a
                        // teammate as an opponent. Route through the team-aware
                        // authority; in a two-player game `is_opponent` reduces to `!=`.
                        crate::types::ability::ControllerRef::Opponent => source_controller
                            .is_some_and(|sc| {
                                crate::game::players::is_opponent(state, sc, player_id)
                            }),
                        // CR 109.4: Static abilities have no ability-target context
                        // in which to resolve a target player. Fail closed — the
                        // parser never emits this variant for static filters.
                        crate::types::ability::ControllerRef::ScopedPlayer => false,
                        // CR 109.4: TargetOpponent fails closed identically here.
                        crate::types::ability::ControllerRef::TargetPlayer
                        | crate::types::ability::ControllerRef::TargetOpponent
                        | crate::types::ability::ControllerRef::DeclaredPlayer { .. } => false,
                        crate::types::ability::ControllerRef::ParentTargetController => false,
                        // Engine constraint: a static ability has no trigger
                        // event window, so the damage recipient's controller is
                        // unresolvable here. Fail closed, as above.
                        crate::types::ability::ControllerRef::EventTargetController => false,
                        crate::types::ability::ControllerRef::ParentTargetOwner => false,
                        crate::types::ability::ControllerRef::DefendingPlayer { .. } => false,
                        // CR 613.1: chosen-player scope has no static context here.
                        crate::types::ability::ControllerRef::SourceChosenPlayer => false,
                        // CR 109.4: Chosen-player scope has no static context.
                        crate::types::ability::ControllerRef::ChosenPlayer { .. } => false,
                        // CR 603.2 + CR 109.4: Triggering-player scope has no
                        // static context. Fail closed.
                        crate::types::ability::ControllerRef::TriggeringPlayer => false,
                        // CR 303.4b: Enchanted-player scope has no static context. Fail closed.
                        crate::types::ability::ControllerRef::EnchantedPlayer => false,
                        // CR 102.1: the active player, resolvable directly from
                        // `state.active_player`.
                        crate::types::ability::ControllerRef::ActivePlayer => {
                            state.active_player == player_id
                        }
                        // CR 109.4 + CR 611.2: a snapshotted id, resolvable
                        // directly (mirrors the ActivePlayer arm above).
                        crate::types::ability::ControllerRef::SpecificPlayer { id } => {
                            *id == player_id
                        }
                    };
                }
                return true;
            }
            // CR 119.7 + CR 109.1: an object-scoped restriction is never a
            // player restriction. A transient `CantGainLife` grant bound to a
            // specific object — e.g. Screaming Nemesis redirecting its damage to
            // a CREATURE, which pins the rider's `ParentTarget` to
            // `SpecificObject { id }` — must NOT satisfy a player-scoped query
            // ("can this player gain life?"). Fail CLOSED for object-pin filters
            // so the redirect-to-creature case locks no player, while the
            // redirect-to-player case (bound `SpecificPlayer`) is handled by the
            // transient player-scope scan. Without this arm the catch-all below
            // fails open and locks every player whenever any creature carries a
            // granted `CantGainLife`.
            TargetFilter::SpecificObject { .. } | TargetFilter::SelfRef => return false,
            // CR 607.2d / CR 607.2m (by analogy): a player-scoped static restricted
            // to "players who last chose <anchor>" (Two Streams Facility's
            // land-drop grant) admits ONLY the players whose durable per-player
            // choice records that label. This explicit arm MUST precede the
            // fail-open `_ => return true` below — otherwise the grant would leak
            // to every player regardless of their anchor.
            TargetFilter::PlayerWhoChoseLabel { label } => {
                return crate::game::players::player_last_chose_label(state, player_id, label)
            }
            _ => return true,
        }
    }

    // No specific target -- matches by default
    true
}

/// CR 305.2 + CR 505.6b: Count the number of additional land drops granted to
/// a player by static abilities on the battlefield.
/// Scans for both `MayPlayAdditionalLand` (+1) and `AdditionalLandDrop { count }`
/// (typed count determined at parse time).
pub fn additional_land_drops(state: &GameState, player: PlayerId) -> u8 {
    let context = StaticCheckContext {
        player_id: Some(player),
        ..Default::default()
    };

    let mut total: u8 = 0;

    // CR 702.26b + CR 604.1 + CR 311.2 / CR 312.2: `game_active_statics` chains
    // command-zone sources through `active_static_definitions`, whose command
    // gate admits an active plane's opt-in land-drop static (Two Streams
    // Facility) alongside battlefield permanents — while still owning the
    // phased-out (Azusa) and per-static condition gates, so a phased-out or
    // condition-failing land-drop grant still stops correctly.
    for (obj, def) in game_active_statics(state) {
        // CR 305.2: Determine the additional land count from the variant.
        let count = match def.mode {
            StaticMode::MayPlayAdditionalLand => 1,
            StaticMode::AdditionalLandDrop { count } => count,
            _ => continue,
        };

        // Check if this static applies to the given player
        if let Some(ref affected) = def.affected {
            if !static_filter_matches(state, &context, affected, obj.id) {
                continue;
            }
        }

        total = total.saturating_add(count);
    }

    // CR 305.2 + CR 611.2c: A turn-scoped grant (Escape to the Wilds: "you may
    // play an additional land this turn") is a transient continuous effect, not
    // a battlefield static, so it is invisible to `battlefield_active_statics`.
    // Sum it from the TCE table here.
    total = total.saturating_add(transient_additional_land_drops(state, player));

    total
}

/// CR 305.2a + CR 305.2b + CR 805.4c: whether `player` has played every land
/// their allowance permits this turn. Shared team turns count each player's own
/// plays. Otherwise only the active player plays lands, on the single counter.
pub(crate) fn land_allowance_reached(state: &GameState, player: PlayerId) -> bool {
    let limit = state
        .max_lands_per_turn
        .saturating_add(additional_land_drops(state, player));
    let played = if state.format_config.topology().has_shared_team_turns() {
        state
            .players
            .iter()
            .find(|p| p.id == player)
            .map_or(0, |p| p.lands_played_this_turn)
    } else {
        state.lands_played_this_turn
    };
    played >= limit
}

/// CR 305.2 + CR 611.2c: Sum the additional land drops a player is granted by
/// transient continuous effects (e.g. Escape to the Wilds' "play an additional
/// land this turn"). The typed-summing twin of
/// `transient_grants_other_static_to_context`: it mirrors that helper's
/// player-pin and duration/condition gates but accumulates the land-drop count
/// from each `AddStaticMode` modification rather than testing a named bool.
fn transient_additional_land_drops(state: &GameState, player: PlayerId) -> u8 {
    let mut total: u8 = 0;
    for tce in &state.transient_continuous_effects {
        // CR 611.2c: player-scoped registration fans `TargetFilter::Player`
        // broadcasts into per-player `SpecificPlayer` TCEs; the bare `Player`
        // variant is matched defensively for any raw all-players registration.
        let pins_player = match &tce.affected {
            TargetFilter::SpecificPlayer { id } => *id == player,
            TargetFilter::Player => true,
            _ => continue,
        };
        if !pins_player {
            continue;
        }
        // CR 611.2b: ForAsLongAs durations re-evaluate their condition each cycle.
        // CR 611.2b + CR 611.3a: every gate of a resolution-created effect must
        // hold for it to apply; `transient_gate_conditions` is the authority over
        // which those are.
        if !crate::game::layers::transient_gate_conditions(tce)
            .all(|condition| evaluate_condition(state, condition, tce.controller, tce.source_id))
        {
            continue;
        }
        for m in &tce.modifications {
            if let ContinuousModification::AddStaticMode { mode } = m {
                total = total.saturating_add(match mode {
                    StaticMode::MayPlayAdditionalLand => 1,
                    StaticMode::AdditionalLandDrop { count } => *count,
                    _ => 0,
                });
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::parser::oracle_static::parse_static_line;
    use crate::types::ability::StaticCondition;
    use crate::types::ability::{ControllerRef, StaticDefinition, TargetFilter, TypedFilter};
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::CardId;
    use crate::types::statics::StaticMode;
    use crate::types::zones::Zone;

    fn setup() -> GameState {
        GameState::new_two_player(42)
    }

    /// CR 704.5j / CR 704.5i / CR 704.5a / CR 704.5b: the static registry must
    /// register every concrete `RuleModExemption` action under the shared
    /// rule-modification handler, each reporting its display name.
    #[test]
    fn rule_mod_exemption_registry_registers_every_action() {
        let registry = build_static_registry();
        let state = setup();
        for (action, name) in [
            (RuleModExemptionAction::LegendRule, "LegendRuleDoesntApply"),
            (
                RuleModExemptionAction::ZeroLoyalty,
                "ZeroLoyaltyGraveyardExemption",
            ),
            (RuleModExemptionAction::ZeroLife, "ZeroLifeLossExemption"),
            (
                RuleModExemptionAction::EmptyLibraryDraw,
                "EmptyLibraryDrawLossExemption",
            ),
        ] {
            let mode = StaticMode::RuleModExemption { action };
            let handler = registry
                .get(&mode)
                .unwrap_or_else(|| panic!("missing registry entry for {name}"));
            assert_eq!(
                handler(&state, &mode, ObjectId(1)),
                vec![StaticEffect::RuleModification {
                    mode: name.to_string(),
                }]
            );
        }
    }

    /// CR 704.5j / CR 704.5i: committed fixtures stored the legacy bare-string
    /// mode names; both the top-level `StaticDefinition.mode` (Mirror Gallery)
    /// and the nested `GenericEffect` definition and `AddStaticMode`
    /// modification (Hall of Echoes) must load as the unified action.
    #[test]
    fn committed_fixture_loads_legacy_rule_mod_exemption_names() {
        use crate::types::ability::{ContinuousModification, Effect};

        let db = crate::test_support::shared_card_db();
        let legend_mode = StaticMode::RuleModExemption {
            action: RuleModExemptionAction::LegendRule,
        };

        let gallery = db
            .get_face_by_name("Mirror Gallery")
            .expect("Mirror Gallery is in the committed integration fixture");
        let gallery_def = gallery
            .static_abilities
            .iter()
            .find(|def| def.mode == legend_mode)
            .expect("Mirror Gallery's legacy mode must load as unified LegendRule");
        assert!(gallery_def.affected.is_none());

        let hall = db
            .get_face_by_name("Hall of Echoes")
            .expect("Hall of Echoes is in the committed integration fixture");
        let mut saw_nested_definition = false;
        let mut saw_add_static_mode = false;
        for ability in &hall.abilities {
            let Some(sub) = ability.sub_ability.as_deref() else {
                continue;
            };
            let Effect::GenericEffect {
                static_abilities, ..
            } = sub.effect.as_ref()
            else {
                continue;
            };
            for def in static_abilities {
                if def.mode == legend_mode {
                    saw_nested_definition = true;
                }
                for modification in &def.modifications {
                    if matches!(
                        modification,
                        ContinuousModification::AddStaticMode { mode } if *mode == legend_mode
                    ) {
                        saw_add_static_mode = true;
                    }
                }
            }
        }
        assert!(
            saw_nested_definition,
            "Hall of Echoes nested static definition must load as unified LegendRule"
        );
        assert!(
            saw_add_static_mode,
            "Hall of Echoes AddStaticMode modification must load as unified LegendRule"
        );
    }

    // ===== ROW B — the polarity-typed deferral rule, BEHAVIOURAL half =====

    /// CR 508.1c + CR 702.3b: the ONE deferral rule is POLARITY-TYPED and
    /// FAIL-CLOSED.
    ///
    /// Seven unit lines on the rule itself — no board, no `||`, nothing that can
    /// mask a mutation — plus one board-level reading that proves the
    /// classification path is LIVE rather than inert: on ONE board, a `CantBlock`
    /// static carrying the anchored condition answers exactly as it did before
    /// this change (`false` — unclassified, so no deferral, and the
    /// unanchored condition refuses), while a `CanAttackWithDefender` static with
    /// the SAME condition on the SAME board FLIPS to `true` (classified
    /// `Permission`, so it defers).
    #[test]
    fn unanchored_defending_player_deferral_is_polarity_typed_and_fails_closed() {
        use crate::game::combat::AttackTarget;
        use crate::types::ability::AttackedYouScope;
        use crate::types::counter::CounterMatch;

        let anchored = StaticCondition::AnyPlayerAttackedYouLastTurn {
            scope: AttackedYouScope::AttackedPlayer,
        };
        // The shipped Demon Wall shape — PRESENT but UNANCHORED. The same
        // condition the present-but-unanchored walls in `combat.rs`'s row 4 carry,
        // so the unit and board halves of the `needs_defending_player_anchor` guard
        // test the same shape.
        let unanchored = StaticCondition::HasCounters {
            counters: CounterMatch::Any,
            minimum: 1,
            maximum: None,
        };
        let compound_anchored = StaticCondition::And {
            conditions: vec![anchored.clone(), unanchored.clone()],
        };

        // 1 — CR 508.1c: a restriction defers to "not prohibited".
        assert_eq!(
            unanchored_defending_player_deferral(&StaticMode::CantAttack, Some(&anchored), None),
            Some(false),
            "CantAttack is a Prohibition: the deferred verdict is `does not apply`"
        );
        // 2 — CR 702.3b: a permission defers to "permitted".
        assert_eq!(
            unanchored_defending_player_deferral(
                &StaticMode::CanAttackWithDefender,
                Some(&anchored),
                None
            ),
            Some(true),
            "CanAttackWithDefender is a Permission: the deferred verdict is `applies`"
        );
        // 3 — FAIL-CLOSED: an UNCLASSIFIED mode never defers. This unit line is the
        // ONLY instrument for that rule; no board can see it, because every board
        // carries classified modes.
        assert_eq!(
            unanchored_defending_player_deferral(&StaticMode::CantBlock, Some(&anchored), None),
            None,
            "an unclassified mode must behave exactly as at base"
        );
        // 4 — with an anchor BOUND there is nothing to defer (CR 508.1c checks
        // restrictions against the DECLARATION).
        assert_eq!(
            unanchored_defending_player_deferral(
                &StaticMode::CanAttackWithDefender,
                Some(&anchored),
                Some(AttackTarget::Player(PlayerId(1)))
            ),
            None,
            "a bound attack target must be answered here, not deferred"
        );
        // 5 — a condition that needs NO anchor is answerable at creature level.
        assert_eq!(
            unanchored_defending_player_deferral(
                &StaticMode::CanAttackWithDefender,
                Some(&unanchored),
                None
            ),
            None,
            "a PRESENT but UNANCHORED condition must be evaluated, never deferred"
        );
        // 6 — no condition at all never defers (`condition?` short-circuits).
        assert_eq!(
            unanchored_defending_player_deferral(&StaticMode::CanAttackWithDefender, None, None),
            None,
            "an unconditional permission is answerable at creature level"
        );
        // 7 — the rule delegates to `needs_defending_player_anchor` over the whole
        // condition TREE, not just the top-level leaf.
        assert_eq!(
            unanchored_defending_player_deferral(
                &StaticMode::CanAttackWithDefender,
                Some(&compound_anchored),
                None
            ),
            Some(true),
            "an And/Or/Not carrying an anchored leaf must defer too"
        );

        // --- BOARD-LEVEL READING: the classification path is LIVE. ---
        let mut state = setup();
        let creature = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Defender Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        // BINDING FIXTURE RULE: push into BOTH definition lists before the first
        // flush, so the layers reseed cannot wipe them.
        for def in [
            StaticDefinition::new(StaticMode::CantBlock)
                .affected(TargetFilter::SelfRef)
                .condition(anchored.clone()),
            StaticDefinition::new(StaticMode::CanAttackWithDefender)
                .affected(TargetFilter::SelfRef)
                .condition(anchored.clone()),
        ] {
            let obj = state.objects.get_mut(&creature).unwrap();
            obj.static_definitions.push(def.clone());
            std::sync::Arc::make_mut(&mut obj.base_static_definitions).push(def);
        }
        crate::game::layers::evaluate_layers(&mut state);
        // Fixture self-check: a silently-empty board passes a negative for
        // entirely the wrong reason.
        let survived: Vec<StaticMode> = state.objects[&creature]
            .static_definitions
            .iter_all()
            .map(|d| d.mode.clone())
            .collect();
        assert!(
            survived.contains(&StaticMode::CantBlock)
                && survived.contains(&StaticMode::CanAttackWithDefender),
            "fixture: both statics must survive the layers flush; got {survived:?}"
        );

        let ctx = StaticCheckContext {
            target_id: Some(creature),
            ..Default::default()
        };
        assert!(
            !check_static_ability(&state, StaticMode::CantBlock, &ctx),
            "UNCHANGED FROM PHASE_BASE_SHA (032c71408): an unclassified mode does \
             not defer, so its anchored condition is evaluated unanchored and refuses"
        );
        assert!(
            check_static_ability(&state, StaticMode::CanAttackWithDefender, &ctx),
            "FLIPPED FROM PHASE_BASE_SHA (032c71408, where this was false): a \
             classified Permission defers at creature level — the paired positive \
             control proving the classification path is live, not inert"
        );
    }

    #[test]
    fn test_registry_has_all_modes() {
        let registry = build_static_registry();
        // 1 Continuous + core rule-mod variants + 11 promoted prohibition
        // entries (CR 305.2, CR 306.7, CR 701.3, CR 701.19, CR 701.21,
        // CR 701.24, CR 701.27, CR 702.5, CR 702.6, CR 120.1, CR 120.2).
        // Phantom `StaticMode::Other(...)` stubs with no parser emission
        // were removed; if you're adding a new static mode, bump this lower
        // bound so the test reflects it.
        assert!(
            registry.len() >= 25,
            "Expected 25+ modes, got {}",
            registry.len()
        );
    }

    #[test]
    fn test_check_cant_attack() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Pacifism Source".to_string(),
            Zone::Battlefield,
        );
        let target = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Target Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&target)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Add CantAttack static targeting opponent's creatures
        let affected =
            TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::Opponent));
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantAttack).affected(affected));

        let ctx = StaticCheckContext {
            target_id: Some(target),
            ..Default::default()
        };
        assert!(check_static_ability(&state, StaticMode::CantAttack, &ctx));
    }

    /// Controller-relative defended scopes may use a snapshotted installing
    /// player, while owner-relative scopes remain anchored to the carrier's
    /// owner and intrinsic definitions still fall back to its current controller.
    #[test]
    fn defended_attack_scope_preserves_owner_and_intrinsic_anchors() {
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        let carrier = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Restricted Creature".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&carrier).unwrap().controller = PlayerId(2);
        let owner_walker = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Owner Walker".to_string(),
            Zone::Battlefield,
        );
        let installer_walker = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Installer Walker".to_string(),
            Zone::Battlefield,
        );
        for walker in [owner_walker, installer_walker] {
            state
                .objects
                .get_mut(&walker)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Planeswalker);
        }
        let obj = state.objects.get(&carrier).unwrap();

        let owner_scoped = StaticDefinition::new(StaticMode::CantAttack)
            .affected(TargetFilter::SelfRef)
            .attack_defended(Some(
                crate::types::triggers::AttackTargetFilter::OwnerOrPlaneswalker,
            ))
            .source_controller(PlayerId(0));
        let owner_context = StaticCheckContext {
            target_id: Some(carrier),
            attack_target: Some(AttackTarget::Player(PlayerId(1))),
            ..Default::default()
        };
        assert!(static_ability_match_applies(
            &state,
            &StaticMode::CantAttack,
            &owner_context,
            obj,
            &owner_scoped,
        ));
        let installer_context = StaticCheckContext {
            attack_target: Some(AttackTarget::Player(PlayerId(0))),
            ..owner_context.clone()
        };
        assert!(!static_ability_match_applies(
            &state,
            &StaticMode::CantAttack,
            &installer_context,
            obj,
            &owner_scoped,
        ));
        let owner_walker_context = StaticCheckContext {
            attack_target: Some(AttackTarget::Planeswalker(owner_walker)),
            ..owner_context.clone()
        };
        assert!(static_ability_match_applies(
            &state,
            &StaticMode::CantAttack,
            &owner_walker_context,
            obj,
            &owner_scoped,
        ));
        let installer_walker_context = StaticCheckContext {
            attack_target: Some(AttackTarget::Planeswalker(installer_walker)),
            ..owner_context.clone()
        };
        assert!(!static_ability_match_applies(
            &state,
            &StaticMode::CantAttack,
            &installer_walker_context,
            obj,
            &owner_scoped,
        ));

        let intrinsic = StaticDefinition::new(StaticMode::CantAttack)
            .affected(TargetFilter::SelfRef)
            .attack_defended(Some(
                crate::types::triggers::AttackTargetFilter::PlayerOrPlaneswalker,
            ));
        let controller_context = StaticCheckContext {
            attack_target: Some(AttackTarget::Player(PlayerId(2))),
            ..owner_context.clone()
        };
        assert!(static_ability_match_applies(
            &state,
            &StaticMode::CantAttack,
            &controller_context,
            obj,
            &intrinsic,
        ));
        assert!(!static_ability_match_applies(
            &state,
            &StaticMode::CantAttack,
            &installer_context,
            obj,
            &intrinsic,
        ));
    }

    /// Unit 2, site #1: `check_static_ability` gates its O(N) whole-battlefield
    /// scan behind the O(1) `StaticModePresence` index. On a large board with zero
    /// functioning statics of the queried mode (index precise after a layers flush),
    /// the call must run ZERO recorded full scans and return `false`. Reverting the
    /// `if !static_kind_present(..) { return false }` gate makes the
    /// `record_static_full_scan()` on the fall-through path fire, flipping the
    /// counter assertion. The anchor half proves the counter is wired: with a
    /// matching static present, the scan runs exactly once.
    #[test]
    fn check_static_ability_gate_zero_scans() {
        let mut state = setup();
        // Large vanilla board, no CantAttack static anywhere. Capture the first
        // creature (controlled by P0) as the query target.
        let mut target = None;
        for i in 0..600u64 {
            let id = create_object(
                &mut state,
                CardId(1000 + i),
                PlayerId(0),
                format!("Bear {i}"),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
            if target.is_none() {
                target = Some(id);
            }
        }
        let target = target.unwrap();
        // Flush makes the presence index PRECISE (CantAttack absent => gate short-circuits).
        crate::game::layers::evaluate_layers(&mut state);

        let ctx = StaticCheckContext {
            target_id: Some(target),
            ..Default::default()
        };
        crate::game::perf_counters::reset();
        let blocked = check_static_ability(&state, StaticMode::CantAttack, &ctx);
        let scans = crate::game::perf_counters::snapshot().static_full_scans;

        assert!(
            !blocked,
            "no CantAttack static means the check returns false"
        );
        assert_eq!(
            scans, 0,
            "the O(1) presence gate must skip the whole-battlefield scan (revert-failing)"
        );

        // Non-vacuous anchor: install a matching static (source controlled by P1,
        // affecting opponents' creatures => matches the P0 target), reflush, and
        // confirm the fall-through scan runs exactly once and the check now matches.
        let source = create_object(
            &mut state,
            CardId(9999),
            PlayerId(1),
            "Pacifism Source".to_string(),
            Zone::Battlefield,
        );
        let affected =
            TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::Opponent));
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantAttack).affected(affected));
        crate::game::layers::evaluate_layers(&mut state);

        crate::game::perf_counters::reset();
        let blocked = check_static_ability(&state, StaticMode::CantAttack, &ctx);
        let scans = crate::game::perf_counters::snapshot().static_full_scans;
        assert!(
            blocked,
            "the installed CantAttack static must match the P0 target on fall-through"
        );
        assert_eq!(
            scans, 1,
            "present index falls through to exactly one recorded scan"
        );
    }

    #[test]
    fn test_check_no_matching_static() {
        let state = setup();
        let ctx = StaticCheckContext {
            target_id: Some(ObjectId(99)),
            ..Default::default()
        };
        assert!(!check_static_ability(&state, StaticMode::CantAttack, &ctx));
    }

    #[test]
    fn test_cant_be_blocked_returns_rule_modification() {
        let state = setup();
        let effects = handle_cant_be_blocked(&state, &StaticMode::CantBeBlocked, ObjectId(1));
        assert_eq!(effects.len(), 1);
        match &effects[0] {
            StaticEffect::RuleModification { mode } => {
                assert_eq!(mode, "CantBeBlocked");
            }
            _ => panic!("Expected RuleModification effect"),
        }
    }

    #[test]
    fn test_protection_returns_rule_modification() {
        let state = setup();
        let effects = handle_protection(&state, &StaticMode::Protection, ObjectId(1));
        assert_eq!(effects.len(), 1);
        match &effects[0] {
            StaticEffect::RuleModification { mode } => {
                assert_eq!(mode, "Protection");
            }
            _ => panic!("Expected RuleModification effect"),
        }
    }

    #[test]
    fn test_continuous_mode_returns_effects() {
        let state = setup();
        let effects = handle_continuous(&state, &StaticMode::Continuous, ObjectId(1));
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0], StaticEffect::Continuous);
    }

    #[test]
    fn test_indestructible_returns_rule_modification() {
        let state = setup();
        let effects = handle_indestructible(&state, &StaticMode::Indestructible, ObjectId(1));
        assert_eq!(effects.len(), 1);
        assert_eq!(
            effects[0],
            StaticEffect::RuleModification {
                mode: "Indestructible".to_string()
            }
        );
    }

    #[test]
    fn test_cant_be_countered_returns_rule_modification() {
        let state = setup();
        let effects = handle_cant_be_countered(&state, &StaticMode::CantBeCountered, ObjectId(1));
        assert_eq!(effects.len(), 1);
        assert_eq!(
            effects[0],
            StaticEffect::RuleModification {
                mode: "CantBeCountered".to_string()
            }
        );
    }

    #[test]
    fn test_flashback_returns_rule_modification() {
        let state = setup();
        let effects = handle_flashback(&state, &StaticMode::FlashBack, ObjectId(1));
        assert_eq!(effects.len(), 1);
        assert_eq!(
            effects[0],
            StaticEffect::RuleModification {
                mode: "FlashBack".to_string()
            }
        );
    }

    #[test]
    fn test_cant_be_destroyed_returns_rule_modification() {
        let state = setup();
        let effects = handle_cant_be_destroyed(&state, &StaticMode::CantBeDestroyed, ObjectId(1));
        assert_eq!(effects.len(), 1);
        assert_eq!(
            effects[0],
            StaticEffect::RuleModification {
                mode: "CantBeDestroyed".to_string()
            }
        );
    }

    #[test]
    fn test_static_keyword_handlers_return_correct_modes() {
        let state = setup();

        type StaticHandlerTestCase<'a> = (
            fn(&GameState, &StaticMode, ObjectId) -> Vec<StaticEffect>,
            StaticMode,
            &'a str,
        );
        let test_cases: &[StaticHandlerTestCase<'_>] = &[
            (handle_static_vigilance, StaticMode::Vigilance, "Vigilance"),
            (handle_static_menace, StaticMode::Menace, "Menace"),
            (handle_static_reach, StaticMode::Reach, "Reach"),
            (handle_static_flying, StaticMode::Flying, "Flying"),
            (handle_static_trample, StaticMode::Trample, "Trample"),
            (
                handle_static_deathtouch,
                StaticMode::Deathtouch,
                "Deathtouch",
            ),
            (handle_static_lifelink, StaticMode::Lifelink, "Lifelink"),
            (handle_shroud, StaticMode::Shroud, "Shroud"),
        ];

        for (handler, mode, expected) in test_cases {
            let effects = handler(&state, mode, ObjectId(1));
            assert_eq!(
                effects[0],
                StaticEffect::RuleModification {
                    mode: expected.to_string()
                },
                "Handler for {} returned wrong mode",
                expected,
            );
        }
    }

    #[test]
    fn test_promoted_statics_no_longer_stubs() {
        let registry = build_static_registry();
        // Promoted statics should NOT return empty Vec (which stub does)
        let state = setup();

        // Typed variant (CantBeCountered uses a proper enum variant, not Other)
        let cant_be_countered_handler = registry
            .get(&StaticMode::CantBeCountered)
            .expect("CantBeCountered should be in registry");
        let effects = cant_be_countered_handler(&state, &StaticMode::CantBeCountered, ObjectId(1));
        assert!(
            !effects.is_empty(),
            "CantBeCountered should return non-empty effects"
        );

        let promoted_modes = [
            StaticMode::Indestructible,
            StaticMode::CantBeDestroyed,
            StaticMode::FlashBack,
            StaticMode::Vigilance,
            StaticMode::Menace,
            StaticMode::Reach,
            StaticMode::Flying,
            StaticMode::Trample,
            StaticMode::Deathtouch,
            StaticMode::Lifelink,
            StaticMode::Shroud,
            // Tier 3 promoted statics
            StaticMode::NoMaximumHandSize,
            StaticMode::MayPlayAdditionalLand,
            StaticMode::MayChooseNotToUntap,
            // Note: AdditionalLandDrop is data-carrying, not in registry
            StaticMode::EmblemStatic,
        ];
        for mode_key in &promoted_modes {
            let handler = registry
                .get(mode_key)
                .unwrap_or_else(|| panic!("{} should be in registry", mode_key));
            let effects = handler(&state, mode_key, ObjectId(1));
            assert!(
                !effects.is_empty(),
                "{} should return non-empty effects (no longer a stub)",
                mode_key
            );
        }
    }

    #[test]
    fn test_no_maximum_hand_size_check() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Reliquary Tower".to_string(),
            Zone::Battlefield,
        );

        // CR 402.2: Add NoMaximumHandSize static with "You" affected filter
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::NoMaximumHandSize).affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            );

        // Controller (Player 0) should have no max hand size
        let ctx_p0 = StaticCheckContext {
            player_id: Some(PlayerId(0)),
            ..Default::default()
        };
        assert!(check_static_ability(
            &state,
            StaticMode::NoMaximumHandSize,
            &ctx_p0
        ));

        // Opponent (Player 1) should still have max hand size
        let ctx_p1 = StaticCheckContext {
            player_id: Some(PlayerId(1)),
            ..Default::default()
        };
        assert!(!check_static_ability(
            &state,
            StaticMode::NoMaximumHandSize,
            &ctx_p1
        ));
    }

    #[test]
    fn test_no_maximum_hand_size_emblem_in_command_zone() {
        // CR 114.4: Abilities of emblems function in the command zone.
        let mut state = setup();
        let emblem_id = crate::game::zones::create_object(
            &mut state,
            CardId(0),
            PlayerId(0),
            "Emblem".to_string(),
            Zone::Command,
        );
        let obj = state.objects.get_mut(&emblem_id).unwrap();
        obj.is_emblem = true;
        obj.static_definitions
            .push(StaticDefinition::new(StaticMode::NoMaximumHandSize));

        // Controller (Player 0) should have no max hand size from emblem
        let ctx_p0 = StaticCheckContext {
            player_id: Some(PlayerId(0)),
            ..Default::default()
        };
        assert!(check_static_ability(
            &state,
            StaticMode::NoMaximumHandSize,
            &ctx_p0
        ));
    }

    #[test]
    fn test_additional_land_drops_none() {
        let state = setup();
        assert_eq!(additional_land_drops(&state, PlayerId(0)), 0);
    }

    #[test]
    fn test_additional_land_drops_exploration() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Exploration".to_string(),
            Zone::Battlefield,
        );

        // CR 305.2: "You may play an additional land on each of your turns"
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::MayPlayAdditionalLand)
                    .affected(TargetFilter::Typed(
                        TypedFilter::default().controller(ControllerRef::You),
                    ))
                    .description("You may play an additional land on each of your turns.".into()),
            );

        assert_eq!(additional_land_drops(&state, PlayerId(0)), 1);
        // Opponent doesn't get the extra drop
        assert_eq!(additional_land_drops(&state, PlayerId(1)), 0);
    }

    #[test]
    fn test_additional_land_drops_two_additional() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Azusa".to_string(),
            Zone::Battlefield,
        );

        // CR 305.2: "You may play two additional lands on each of your turns"
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::AdditionalLandDrop { count: 2 })
                    .affected(TargetFilter::Typed(
                        TypedFilter::default().controller(ControllerRef::You),
                    ))
                    .description("You may play two additional lands on each of your turns.".into()),
            );

        assert_eq!(additional_land_drops(&state, PlayerId(0)), 2);
        assert_eq!(additional_land_drops(&state, PlayerId(1)), 0);
    }

    #[test]
    fn test_additional_land_drops_stacks() {
        let mut state = setup();

        // Two Explorations on the battlefield
        for i in 0..2 {
            let source = create_object(
                &mut state,
                CardId(i + 1),
                PlayerId(0),
                format!("Exploration {}", i),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&source)
                .unwrap()
                .static_definitions
                .push(
                    StaticDefinition::new(StaticMode::MayPlayAdditionalLand)
                        .affected(TargetFilter::Typed(
                            TypedFilter::default().controller(ControllerRef::You),
                        ))
                        .description(
                            "You may play an additional land on each of your turns.".into(),
                        ),
                );
        }

        // CR 305.2: Two Explorations = +2 additional land drops
        assert_eq!(additional_land_drops(&state, PlayerId(0)), 2);
    }

    #[test]
    fn test_additional_land_drops_saturates_any_number() {
        let mut state = setup();

        let fastbond = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Fastbond".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&fastbond)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::AdditionalLandDrop { count: u8::MAX })
                    .affected(TargetFilter::Typed(
                        TypedFilter::default().controller(ControllerRef::You),
                    ))
                    .description("You may play any number of lands on each of your turns.".into()),
            );

        let exploration = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Exploration".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&exploration)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::MayPlayAdditionalLand)
                    .affected(TargetFilter::Typed(
                        TypedFilter::default().controller(ControllerRef::You),
                    ))
                    .description("You may play an additional land on each of your turns.".into()),
            );

        assert_eq!(additional_land_drops(&state, PlayerId(0)), u8::MAX);
        assert_eq!(additional_land_drops(&state, PlayerId(1)), 0);
    }

    #[test]
    fn test_parsed_controller_scoped_additional_land_drops_do_not_affect_opponent() {
        let mut state = setup();

        let fastbond = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Fastbond".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&fastbond)
            .unwrap()
            .static_definitions
            .push(
                parse_static_line("You may play any number of lands on each of your turns.")
                    .expect("Fastbond land permission must parse"),
            );

        let azusa = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Azusa, Lost but Seeking".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&azusa)
            .unwrap()
            .static_definitions
            .push(
                parse_static_line("You may play two additional lands on each of your turns.")
                    .expect("Azusa land permission must parse"),
            );

        assert_eq!(additional_land_drops(&state, PlayerId(0)), u8::MAX);
        assert_eq!(additional_land_drops(&state, PlayerId(1)), 0);
    }

    /// Issue #2879 + CR 305.2 + CR 611.2c: a turn-scoped transient grant (Escape
    /// to the Wilds: "you may play an additional land this turn") must be summed
    /// into `additional_land_drops` for the affected player only.
    #[test]
    fn transient_additional_land_drops_counted() {
        use crate::types::ability::{ContinuousModification, Duration};

        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Escape to the Wilds".to_string(),
            Zone::Battlefield,
        );

        // Baseline: no extra land drops.
        assert_eq!(additional_land_drops(&state, PlayerId(0)), 0);

        state.add_transient_continuous_effect(
            source,
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: PlayerId(0) },
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::MayPlayAdditionalLand,
            }],
            None,
        );

        assert_eq!(
            additional_land_drops(&state, PlayerId(0)),
            1,
            "PlayerId(0) must get the transient extra land drop"
        );
        assert_eq!(
            additional_land_drops(&state, PlayerId(1)),
            0,
            "PlayerId(1) must not get it — per-player scoping"
        );
    }

    /// Issue #2879 (count >= 2 branch): a transient `AdditionalLandDrop { count }`
    /// sums its full count into `additional_land_drops`.
    #[test]
    fn transient_additional_land_drops_counts_multiple() {
        use crate::types::ability::{ContinuousModification, Duration};

        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Multi-land Grant".to_string(),
            Zone::Battlefield,
        );

        state.add_transient_continuous_effect(
            source,
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: PlayerId(0) },
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::AdditionalLandDrop { count: 2 },
            }],
            None,
        );

        assert_eq!(
            additional_land_drops(&state, PlayerId(0)),
            2,
            "AdditionalLandDrop count 2 must sum to 2"
        );
        assert_eq!(additional_land_drops(&state, PlayerId(1)), 0);
    }

    #[test]
    fn test_additional_land_drops_all_players() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Rites of Flourishing".to_string(),
            Zone::Battlefield,
        );

        // "Each player may play an additional land" — affects all players
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::MayPlayAdditionalLand)
                    .affected(TargetFilter::Player)
                    .description(
                        "Each player may play an additional land on each of their turns.".into(),
                    ),
            );

        assert_eq!(additional_land_drops(&state, PlayerId(0)), 1);
        assert_eq!(additional_land_drops(&state, PlayerId(1)), 1);
    }

    #[test]
    fn test_cant_untap_with_condition_met_blocks() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Alirios".to_string(),
            Zone::Battlefield,
        );

        // Add a Reflection creature so the IsPresent condition is met
        let reflection = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Reflection".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&reflection)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // CantUntap with condition "as long as you control a creature"
        let condition = StaticCondition::IsPresent {
            filter: Some(TargetFilter::Typed(
                crate::types::ability::TypedFilter::creature().controller(ControllerRef::You),
            )),
        };
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::CantUntap)
                    .affected(TargetFilter::SelfRef)
                    .condition(condition),
            );

        let ctx = StaticCheckContext {
            target_id: Some(source),
            ..Default::default()
        };
        // Condition is met (we control a creature) — CantUntap should apply
        assert!(check_static_ability(&state, StaticMode::CantUntap, &ctx));
    }

    #[test]
    fn test_cant_untap_with_condition_not_met_allows() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Alirios".to_string(),
            Zone::Battlefield,
        );

        // CantUntap with condition "as long as you control a creature" — but no creature exists
        let condition = StaticCondition::IsPresent {
            filter: Some(TargetFilter::Typed(
                crate::types::ability::TypedFilter::creature().controller(ControllerRef::You),
            )),
        };
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::CantUntap)
                    .affected(TargetFilter::SelfRef)
                    .condition(condition),
            );

        let ctx = StaticCheckContext {
            target_id: Some(source),
            ..Default::default()
        };
        // Condition not met (no creature controlled) — CantUntap should NOT apply
        assert!(!check_static_ability(&state, StaticMode::CantUntap, &ctx));
    }

    #[test]
    fn test_object_has_static_other_cant_be_sacrificed() {
        // End-to-end: a battlefield object carrying a self-ref
        // `StaticMode::Other("CantBeSacrificed")` static is observed by the
        // runtime guard `object_has_static_other(id, "CantBeSacrificed")`.
        // This proves the parser wiring emitted by oracle_static.rs is seen
        // by the sacrifice-path guard in `game::sacrifice`.
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Hithlain Rope".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::Other("CantBeSacrificed".to_string()))
                    .affected(TargetFilter::SelfRef),
            );

        assert!(object_has_static_other(&state, source, "CantBeSacrificed"));
        // Sanity: unrelated prohibition name must NOT fire.
        assert!(!object_has_static_other(&state, source, "CantTransform"));
    }

    /// CR 702.16j: When a transient continuous effect grants a specific player
    /// `AddKeyword(Protection(Everything))`, the query returns true for that
    /// player and false for every other player — scoping is per-player.
    #[test]
    fn player_protection_query_per_player_scoping() {
        use crate::types::ability::{ContinuousModification, Duration};
        use crate::types::keywords::{Keyword, ProtectionTarget};

        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Teferi's Protection Source".to_string(),
            Zone::Battlefield,
        );

        // Baseline: neither player has protection.
        assert!(!player_has_protection_from_everything(&state, PlayerId(0)));
        assert!(!player_has_protection_from_everything(&state, PlayerId(1)));

        // Register a transient effect granting protection to PlayerId(0).
        state.add_transient_continuous_effect(
            source,
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: PlayerId(0) },
            vec![ContinuousModification::AddKeyword {
                keyword: Keyword::Protection(ProtectionTarget::Everything),
            }],
            None,
        );

        assert!(
            player_has_protection_from_everything(&state, PlayerId(0)),
            "PlayerId(0) must be protected"
        );
        assert!(
            !player_has_protection_from_everything(&state, PlayerId(1)),
            "PlayerId(1) must not be protected — per-player scoping"
        );
    }

    /// CR 611.1 + CR 611.2c: A raw player-broadcast transient that grants a
    /// named player-scoped static is visible to each player query. Most current
    /// registration paths fan broadcasts out to `SpecificPlayer`, but the query
    /// accepts `TargetFilter::Player` so all-player one-shot restrictions remain
    /// observable if registered directly.
    #[test]
    fn player_static_other_query_matches_broadcast_transient() {
        use crate::types::ability::{ContinuousModification, Duration};

        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Broadcast Source".to_string(),
            Zone::Battlefield,
        );

        state.add_transient_continuous_effect(
            source,
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::Player,
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::Other("CantPlayLand".to_string()),
            }],
            None,
        );

        assert!(player_has_static_other(&state, PlayerId(0), "CantPlayLand"));
        assert!(player_has_static_other(&state, PlayerId(1), "CantPlayLand"));
        assert!(!player_has_static_other(&state, PlayerId(0), "CantShuffle"));
    }

    /// CR 702.16j: Only `Protection(Everything)` triggers the query. Other
    /// protection qualities (color, card type) on a player do NOT satisfy
    /// `player_has_protection_from_everything` — they would have their own
    /// dedicated queries (deferred from this batch).
    #[test]
    fn player_protection_query_rejects_non_everything_qualities() {
        use crate::types::ability::{ContinuousModification, Duration};
        use crate::types::keywords::{Keyword, ProtectionTarget};
        use crate::types::mana::ManaColor;

        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Not Teferi".to_string(),
            Zone::Battlefield,
        );

        state.add_transient_continuous_effect(
            source,
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: PlayerId(0) },
            vec![ContinuousModification::AddKeyword {
                keyword: Keyword::Protection(ProtectionTarget::Color(ManaColor::Red)),
            }],
            None,
        );

        // Color protection is not "everything" — query returns false.
        assert!(!player_has_protection_from_everything(&state, PlayerId(0)));
    }

    /// CR 704.5: When the transient effect is expired/removed, the player is
    /// no longer protected.
    #[test]
    fn player_protection_query_false_after_effect_removed() {
        use crate::types::ability::{ContinuousModification, Duration};
        use crate::types::keywords::{Keyword, ProtectionTarget};

        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Teferi's Protection Source".to_string(),
            Zone::Battlefield,
        );

        state.add_transient_continuous_effect(
            source,
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: PlayerId(0) },
            vec![ContinuousModification::AddKeyword {
                keyword: Keyword::Protection(ProtectionTarget::Everything),
            }],
            None,
        );
        assert!(player_has_protection_from_everything(&state, PlayerId(0)));

        // Remove the transient — mirrors the cleanup path in layers.rs.
        state.transient_continuous_effects.clear();
        assert!(!player_has_protection_from_everything(&state, PlayerId(0)));
    }

    /// CR 702.16k + CR 702.16i: A `PlayerProtection(FromPlayer(Opponent))` static
    /// (Absolute Virtue's "You have protection from each of your opponents.")
    /// makes its controller protected from every opponent-controlled source and
    /// NOT from its own sources. Exercises the runtime `FromPlayer` arm — the
    /// building block, not the card name.
    #[test]
    fn player_protection_from_opponent_grants_against_opponent_sources() {
        let mut state = setup();

        // Synthetic: this bare object carries only the static below, not a real card.
        let grantor = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Synthetic Opponent-Protection Grantor".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&grantor)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::PlayerProtection(
                    crate::types::keywords::ProtectionTarget::FromPlayer(ControllerRef::Opponent),
                ))
                .affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            );

        let opponent_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent's Bolt Source".to_string(),
            Zone::Battlefield,
        );
        let own_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "My Own Source".to_string(),
            Zone::Battlefield,
        );

        assert!(
            player_protection_from(&state, PlayerId(0), Some(opponent_source)),
            "controller must have protection from an opponent-controlled source"
        );
        assert!(
            !player_protection_from(&state, PlayerId(0), Some(own_source)),
            "controller must NOT have protection from its own source"
        );
        assert!(
            !player_protection_from(&state, PlayerId(1), Some(own_source)),
            "the opponent gains no protection — affected is the controller only"
        );
    }

    /// CR 702.16i: "protection from each of your opponents" keys the prevention
    /// application by the CONCRETE opponent. Two opponents resolve to distinct
    /// keys, two sources of one opponent share a key, and a 2HG teammate
    /// resolves to nothing.
    #[test]
    fn opponent_player_protection_keys_each_opponent_separately() {
        use crate::types::keywords::MatchedProtectionQuality;

        let mut state = GameState::new(
            crate::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        // Synthetic: this bare object carries only the static below, not a real card.
        let grantor = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Synthetic Opponent-Protection Grantor".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&grantor)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::PlayerProtection(
                    crate::types::keywords::ProtectionTarget::FromPlayer(ControllerRef::Opponent),
                ))
                .affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            );

        let p2_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(2),
            "Opponent Two".to_string(),
            Zone::Battlefield,
        );
        let p2_second_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(2),
            "Opponent Two's Second".to_string(),
            Zone::Battlefield,
        );
        let p3_source = create_object(
            &mut state,
            CardId(4),
            PlayerId(3),
            "Opponent Three".to_string(),
            Zone::Battlefield,
        );
        let teammate_source = create_object(
            &mut state,
            CardId(5),
            PlayerId(1),
            "Teammate".to_string(),
            Zone::Battlefield,
        );

        let qualities = |source: ObjectId| {
            all_preventing_player_protection_qualities(
                &state,
                PlayerId(0),
                Some(source),
                None,
                None,
            )
        };
        assert_eq!(
            qualities(p2_source),
            vec![MatchedProtectionQuality::Player(PlayerId(2))]
        );
        assert_eq!(
            qualities(p3_source),
            vec![MatchedProtectionQuality::Player(PlayerId(3))],
            "a second opponent is a distinct application key"
        );
        assert_eq!(
            qualities(p2_second_source),
            qualities(p2_source),
            "two sources of one opponent share the application key"
        );
        assert!(
            qualities(teammate_source).is_empty(),
            "a 2HG teammate is not an opponent"
        );
    }

    /// CR 108.4a + CR 109.4 + CR 702.16k: a channeled card discarded from hand
    /// has no controller, so its owner supplies the "protection from [a player]"
    /// match. The announced incarnation no longer matches the live storage
    /// object and no exit last-known information survives — the fail-closed
    /// `NameOnly` shape — whether that object still sits in the graveyard or
    /// has since been reanimated.
    #[test]
    fn hidden_zone_source_owner_answers_player_protection() {
        use crate::types::keywords::{MatchedProtectionQuality, ProtectionTarget};

        let mut state = setup();
        let grantor = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Synthetic Opponent-Protection Grantor".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&grantor)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::PlayerProtection(ProtectionTarget::FromPlayer(
                    ControllerRef::Opponent,
                )))
                .affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            );
        // Synthetic missing-incarnation fixture: no printed card combines this
        // hand-discard shape with the later return under another controller.
        // Nearest printed route: Ghost-Lit Raider, "Channel — {3}{R}, Discard
        // this card: It deals 4 damage to target creature." Its public activation
        // is covered by redirected_channel_damage_from_a_discarded_card_is_prevented.
        let discarded = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Synthetic Discarded Channel Card".to_string(),
            Zone::Graveyard,
        );
        let announced = state.objects[&discarded].incarnation;
        let qualities = |state: &GameState, source_name: Option<&str>| {
            all_preventing_player_protection_qualities(
                state,
                PlayerId(0),
                Some(discarded),
                Some(announced + 1),
                source_name,
            )
        };

        assert_eq!(
            qualities(&state, None),
            vec![MatchedProtectionQuality::Player(PlayerId(1))],
            "CR 108.4a + CR 702.16k: the discarded card's owner is its source player"
        );
        assert!(
            qualities(&state, Some("Synthetic Discarded Channel Card")).is_empty(),
            "a latched source name is not the fail-closed shape; no owner fallback"
        );

        // CR 400.7 + CR 108.4a: a return under another controller does not change
        // the original card's owner. The pinned missing hand incarnation has no
        // exit record; this tests the static FromPlayer NameOnly owner fallback,
        // not the transient continuous-effect controller branch.
        let returned = state.objects.get_mut(&discarded).unwrap();
        returned.zone = Zone::Battlefield;
        returned.controller = PlayerId(0);
        assert_eq!(returned.owner, PlayerId(1));
        assert_eq!(returned.controller, PlayerId(0));
        assert_ne!(returned.owner, returned.controller);
        assert_eq!(
            qualities(&state, None),
            vec![MatchedProtectionQuality::Player(PlayerId(1))],
            "CR 400.7 + CR 108.4a: the pinned source is the original card, owned by P1"
        );
    }

    /// CR 400.7 + CR 608.2h: a stolen permanent that died answers through the
    /// exit last-known information's controller, never the owner. The `Lki`
    /// arm is the authority for a departed source; the hidden-zone owner
    /// fallback must not reach it.
    #[test]
    fn dead_stolen_permanent_answers_from_lki_controller_not_owner() {
        use crate::types::keywords::{
            MatchedProtectionQuality, ProtectionPlayerScope, ProtectionTarget,
        };

        let mut state = setup();
        let grantor = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Synthetic Opponent-Protection Grantor".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&grantor)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::PlayerProtection(ProtectionTarget::FromPlayer(
                    ControllerRef::You,
                )))
                .affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            );
        // Owned by P1, but stolen and controlled by P0 while it was on the
        // battlefield.
        let stolen = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Synthetic Stolen Permanent".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&stolen).unwrap().controller = PlayerId(0);
        let dead_incarnation = state.objects[&stolen].incarnation;
        crate::game::zones::move_to_zone(&mut state, stolen, Zone::Graveyard, &mut Vec::new());

        let qualities = all_preventing_player_protection_qualities(
            &state,
            PlayerId(0),
            Some(stolen),
            Some(dead_incarnation),
            None,
        );
        assert_eq!(
            qualities,
            vec![MatchedProtectionQuality::FromPlayer(
                ProtectionPlayerScope::You
            )],
            "CR 608.2h: the dead permanent's LKI controller (P0) answers; its owner (P1) does not"
        );
    }

    /// CR 702.16 + CR 702.16b: A `PlayerProtection(Color(_))` static (the
    /// printed "You have protection from [quality]" class) is read through the
    /// shared player matcher: the protected player is protected from sources of
    /// that color and not from other sources.
    #[test]
    fn player_protection_static_color_delegates_to_the_shared_matcher() {
        let mut state = setup();
        let grantor = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Protection Grantor".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&grantor)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::PlayerProtection(
                    crate::types::keywords::ProtectionTarget::Color(
                        crate::types::mana::ManaColor::Red,
                    ),
                ))
                .affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            );

        let red_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Red Source".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&red_source).unwrap().color =
            vec![crate::types::mana::ManaColor::Red];
        let blue_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Blue Source".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&blue_source).unwrap().color =
            vec![crate::types::mana::ManaColor::Blue];

        assert!(
            player_protection_from(&state, PlayerId(0), Some(red_source)),
            "CR 702.16b: protection from red covers a red source"
        );
        assert!(
            !player_protection_from(&state, PlayerId(0), Some(blue_source)),
            "a blue source is outside protection from red"
        );
    }

    /// CR 702.16a + CR 702.16e + CR 201.2: A `PlayerProtection(ChosenCardName)`
    /// static (Runed Halo's "You have protection from the chosen card name.")
    /// makes its controller protected from every source whose name matches the
    /// chosen card name, and NOT from sources with different names.
    #[test]
    fn player_protection_from_chosen_card_name_grants_against_matching_name_sources() {
        use crate::types::ability::ChosenAttribute;

        let mut state = setup();

        let halo = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Runed Halo".to_string(),
            Zone::Battlefield,
        );
        let halo_obj = state.objects.get_mut(&halo).unwrap();
        halo_obj
            .chosen_attributes
            .push(ChosenAttribute::CardName("Grizzly Bears".to_string()));
        halo_obj.static_definitions.push(
            StaticDefinition::new(StaticMode::PlayerProtection(
                crate::types::keywords::ProtectionTarget::ChosenCardName,
            ))
            .affected(TargetFilter::Typed(
                TypedFilter::default().controller(ControllerRef::You),
            )),
        );

        let bear_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        let giant_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Hill Giant".to_string(),
            Zone::Battlefield,
        );

        assert!(
            player_protection_from(&state, PlayerId(0), Some(bear_source)),
            "controller must have protection from source with chosen card name"
        );
        assert!(
            !player_protection_from(&state, PlayerId(0), Some(giant_source)),
            "controller must NOT have protection from source with different card name"
        );
        assert!(
            !player_protection_from(&state, PlayerId(1), Some(bear_source)),
            "opponent must NOT have protection from source"
        );
    }

    /// CR 702.11c: A functioning player-scope `StaticMode::Hexproof` makes its
    /// controller illegal as an opponent's target, but not as their own.
    #[test]
    fn player_cannot_be_targeted_by_respects_player_hexproof() {
        let mut state = setup();
        let grantor = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "You Have Hexproof".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&grantor).unwrap().static_definitions =
            vec![
                StaticDefinition::new(StaticMode::Hexproof).affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            ]
            .into();
        crate::game::layers::flush_layers(&mut state);

        let opponent_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Source".to_string(),
            Zone::Battlefield,
        );
        let own_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Own Source".to_string(),
            Zone::Battlefield,
        );

        assert!(
            player_has_hexproof(&state, PlayerId(0)),
            "controller must report player hexproof"
        );
        assert!(
            !player_has_hexproof(&state, PlayerId(1)),
            "opponent is not hexproof"
        );
        assert!(
            player_cannot_be_targeted_by(&state, PlayerId(0), opponent_source, PlayerId(1)),
            "opponent may not target the hexproof player"
        );
        assert!(
            !player_cannot_be_targeted_by(&state, PlayerId(0), own_source, PlayerId(0)),
            "hexproof player may still be targeted by their own spells"
        );
    }

    /// CR 702.11c + CR 601.2a: Player hexproof must key off the spell/ability
    /// controller passed by targeting, not `state.objects[source_id].controller`.
    #[test]
    fn player_cannot_be_targeted_by_uses_authoritative_source_controller() {
        let mut state = setup();
        let grantor = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "You Have Hexproof".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&grantor).unwrap().static_definitions =
            vec![
                StaticDefinition::new(StaticMode::Hexproof).affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            ]
            .into();
        crate::game::layers::flush_layers(&mut state);

        // Object record says P1 controls the source permanent, but the ability
        // controller passed into targeting is P0 (authoritative).
        let source = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Misrecorded Controller".to_string(),
            Zone::Battlefield,
        );

        assert!(
            !player_cannot_be_targeted_by(&state, PlayerId(0), source, PlayerId(0)),
            "hexproof must not block when authoritative source_controller is the hexproof player"
        );
        assert!(
            player_cannot_be_targeted_by(&state, PlayerId(0), source, PlayerId(1)),
            "hexproof must block when authoritative source_controller is an opponent"
        );
    }

    /// CR 702.11c + CR 102.2 / CR 102.3: In 2HG, a teammate is not an opponent,
    /// so player hexproof must not block a teammate source while still blocking
    /// the opposing team.
    #[test]
    fn player_cannot_be_targeted_by_hexproof_allows_2hg_teammate() {
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        // 2HG seats: P0+P1 one team, P2+P3 the other. Grant hexproof to P0.
        let grantor = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "You Have Hexproof".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&grantor).unwrap().static_definitions =
            vec![
                StaticDefinition::new(StaticMode::Hexproof).affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            ]
            .into();
        crate::game::layers::flush_layers(&mut state);

        let teammate_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Teammate Source".to_string(),
            Zone::Battlefield,
        );
        let opposing_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(2),
            "Opposing Team Source".to_string(),
            Zone::Battlefield,
        );

        assert!(
            player_has_hexproof(&state, PlayerId(0)),
            "P0 must still report player hexproof in 2HG"
        );
        assert!(
            !player_cannot_be_targeted_by(&state, PlayerId(0), teammate_source, PlayerId(1)),
            "2HG teammate must still be able to target the hexproof player"
        );
        assert!(
            player_cannot_be_targeted_by(&state, PlayerId(0), opposing_source, PlayerId(2)),
            "opposing-team source must still be blocked by player hexproof"
        );
    }

    /// CR 702.18a: Player shroud blocks targeting from every controller.
    #[test]
    fn player_cannot_be_targeted_by_respects_player_shroud() {
        let mut state = setup();
        let grantor = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "You Have Shroud".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&grantor).unwrap().static_definitions =
            vec![
                StaticDefinition::new(StaticMode::Shroud).affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            ]
            .into();
        crate::game::layers::flush_layers(&mut state);

        let opponent_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Source".to_string(),
            Zone::Battlefield,
        );
        let own_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Own Source".to_string(),
            Zone::Battlefield,
        );

        assert!(player_has_shroud(&state, PlayerId(0)));
        assert!(player_cannot_be_targeted_by(
            &state,
            PlayerId(0),
            opponent_source,
            PlayerId(1),
        ));
        assert!(
            player_cannot_be_targeted_by(&state, PlayerId(0), own_source, PlayerId(0)),
            "shroud blocks the player's own targeting too"
        );
    }

    #[test]
    fn triggered_sacrifice_or_exile_muzzle_blocks_creature_tokens() {
        use crate::types::ability::{Effect, FilterProp, ResolvedAbility, TypedFilter};
        use crate::types::game_state::{StackEntry, StackEntryKind};
        use crate::types::identifiers::ObjectId;
        use crate::types::player::PlayerId;
        use crate::types::statics::ProhibitionScope;

        let mut state = setup();
        let master = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "The Master, Multiplied".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&master)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::CantCauseSacrificeOrExile {
                    cause: ProhibitionScope::Controller,
                })
                .affected(TargetFilter::Typed(
                    TypedFilter::creature()
                        .properties(vec![FilterProp::Token])
                        .controller(ControllerRef::You),
                )),
            );

        let token = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Myriad Copy".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&token).unwrap();
            obj.is_token = true;
            obj.card_types.core_types.push(CoreType::Creature);
        }

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Battlefield),
                destination: Zone::Exile,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![crate::types::ability::TargetRef::Object(token)],
            ObjectId(99),
            PlayerId(0),
        );

        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(1000),
            controller: PlayerId(0),
            source_id: ObjectId(99),
            kind: StackEntryKind::TriggeredAbility {
                source_id: ObjectId(99),
                ability: Box::new(ability.clone()),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });

        assert!(triggered_cause_sacrifice_or_exile_muzzled(
            &state,
            &ability,
            token,
            PlayerId(0),
        ));

        crate::game::stack::finish_resolving_stack_entry(
            &mut state,
            crate::game::lifecycle::DelayedTerminalDisposition::Resolved,
        );
        assert!(!triggered_cause_sacrifice_or_exile_muzzled(
            &state,
            &ability,
            token,
            PlayerId(0),
        ));
    }

    /// CR 603.2 + CR 605.4a + CR 109.5: what counts as "a triggered ability you
    /// control" while the cause's stack entry is installed, and once it is gone.
    #[test]
    fn triggered_muzzle_reads_the_cause_not_a_stale_stamp_or_a_bound_seat() {
        use crate::types::ability::{Effect, FilterProp, ResolvedAbility};
        use crate::types::game_state::{CastingVariant, StackEntry, StackEntryKind};
        use crate::types::resolved_commands::{RulesExecutionNodeRef, SettlementNodeOrdinal};

        #[derive(Debug, Clone, Copy)]
        enum Entry {
            Trigger,
            Spell,
            Activated,
            Gone,
        }
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Cause {
            Yours,
            YoursAsAcceptedTriggeredMana,
            OpponentsBoundToYou,
        }
        const YOU: PlayerId = PlayerId(0);
        const OPPONENT: PlayerId = PlayerId(1);
        let source = ObjectId(99);

        for (entry, stamped, cause, muzzled) in [
            (Entry::Trigger, false, Cause::Yours, true),
            (Entry::Gone, true, Cause::Yours, true),
            (Entry::Gone, false, Cause::Yours, false),
            (Entry::Spell, true, Cause::Yours, false),
            (Entry::Activated, true, Cause::Yours, false),
            (
                Entry::Spell,
                true,
                Cause::YoursAsAcceptedTriggeredMana,
                true,
            ),
            (Entry::Trigger, true, Cause::OpponentsBoundToYou, false),
        ] {
            let mut state = setup();
            let master = create_object(
                &mut state,
                CardId(1),
                YOU,
                "The Master, Multiplied".to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&master)
                .unwrap()
                .static_definitions
                .push(
                    StaticDefinition::new(StaticMode::CantCauseSacrificeOrExile {
                        cause: ProhibitionScope::Controller,
                    })
                    .affected(TargetFilter::Typed(
                        TypedFilter::creature()
                            .properties(vec![FilterProp::Token])
                            .controller(ControllerRef::You),
                    )),
                );
            let token = create_object(
                &mut state,
                CardId(2),
                YOU,
                "Soldier".to_string(),
                Zone::Battlefield,
            );
            let object = state.objects.get_mut(&token).unwrap();
            object.is_token = true;
            object.card_types.core_types.push(CoreType::Creature);

            let controller = if cause == Cause::OpponentsBoundToYou {
                OPPONENT
            } else {
                YOU
            };
            let mut ability = ResolvedAbility::new(
                Effect::Exploit {
                    target: TargetFilter::Any,
                },
                vec![],
                source,
                controller,
            );
            if stamped {
                ability.set_test_trigger_source_recursive(0, CardId(3));
            }
            let kind = match entry {
                Entry::Trigger => Some(StackEntryKind::TriggeredAbility {
                    source_id: source,
                    ability: Box::new(ability.clone()),
                    condition: None,
                    trigger_event: None,
                    description: None,
                    source_name: String::new(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                }),
                Entry::Spell => Some(StackEntryKind::Spell {
                    card_id: CardId(3),
                    ability: Some(Box::new(ability.clone())),
                    casting_variant: CastingVariant::Normal,
                    actual_mana_spent: 0,
                }),
                Entry::Activated => Some(StackEntryKind::ActivatedAbility {
                    source_id: source,
                    ability: Box::new(ability.clone()),
                }),
                Entry::Gone => None,
            };
            state.resolving_stack_entry = kind.map(|kind| StackEntry {
                id: ObjectId(1000),
                controller,
                source_id: source,
                kind,
            });
            if cause == Cause::YoursAsAcceptedTriggeredMana {
                state.active_accepted_triggered_mana_node = Some(
                    RulesExecutionNodeRef::TriggeredMana(SettlementNodeOrdinal(1)),
                );
            }
            if cause == Cause::OpponentsBoundToYou {
                ability.bind_resolution_actor_recursive(YOU);
                assert_eq!(ability.controller, YOU);
            }

            assert_eq!(
                triggered_cause_sacrifice_or_exile_muzzled(&state, &ability, token, YOU),
                muzzled,
                "{entry:?}, stamped: {stamped}, {cause:?}"
            );
        }
    }

    /// CR 113.10 + CR 613.1f + CR 613.7: a creature that gained "can't be sacrificed" loses it to a
    /// later effect that removes its abilities, whether or not the layers were applied since.
    /// CR 611.2a: a restriction a spell states lasts as long as the spell says, whatever abilities
    /// the creature loses.
    #[test]
    fn sacrifice_ban_ends_with_the_ability_that_states_it() {
        use crate::game::layers::flush_layers;
        use crate::types::ability::Duration;
        use crate::types::game_state::TransientContinuousEffectBindings;
        use crate::types::identifiers::ObjectId;

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum AbilityRemoval {
            Never,
            BeforeTheBan,
            AfterTheBan,
        }

        let player = PlayerId(0);
        let ban_mode = || StaticMode::Other("CantBeSacrificed".to_string());
        let bans = [
            // Jon Irenicus, Shattered One: "it gains 'This creature can't be sacrificed.'"
            (
                "quoted ability",
                ContinuousModification::GrantStaticAbility {
                    definition: Box::new(
                        StaticDefinition::new(ban_mode()).affected(TargetFilter::SelfRef),
                    ),
                },
                Duration::Permanent,
                None,
            ),
            // Call for Aid: "You can't sacrifice those creatures this turn." "You" is its caster.
            (
                "restriction",
                ContinuousModification::AddStaticMode { mode: ban_mode() },
                Duration::UntilEndOfTurn,
                Some(player),
            ),
        ];

        // The rows, over the whole table, in which the player may sacrifice the creature.
        let mut free = Vec::new();
        for (kind, ban, ban_duration, bound_actor) in &bans {
            for removal in [
                AbilityRemoval::Never,
                AbilityRemoval::BeforeTheBan,
                AbilityRemoval::AfterTheBan,
            ] {
                for layers_applied in [false, true] {
                    let mut state = setup();
                    let creature = create_object(
                        &mut state,
                        CardId(1),
                        player,
                        "Grizzly Bears".to_string(),
                        Zone::Battlefield,
                    );
                    flush_layers(&mut state);
                    // The entry a resolving spell or ability stores its effects through
                    // (`effects::effect::install_transient`).
                    let mut store = |modification, duration, bound_actor| {
                        let stored = state.add_transient_continuous_effect_inner(
                            ObjectId(999),
                            player,
                            duration,
                            TargetFilter::SpecificObject { id: creature },
                            vec![modification],
                            None,
                            None,
                            TransientContinuousEffectBindings::default(),
                            bound_actor,
                            None,
                        );
                        assert!(stored.is_some(), "the effect is stored");
                    };
                    // Turn to Frog: "Until end of turn, target creature loses all abilities and
                    // becomes a blue Frog with base power and toughness 1/1."
                    let frog = ContinuousModification::RemoveAllAbilities;
                    if removal == AbilityRemoval::BeforeTheBan {
                        store(frog.clone(), Duration::UntilEndOfTurn, None);
                    }
                    store(ban.clone(), ban_duration.clone(), *bound_actor);
                    if removal == AbilityRemoval::AfterTheBan {
                        store(frog, Duration::UntilEndOfTurn, None);
                    }
                    if layers_applied {
                        flush_layers(&mut state);
                    }
                    assert_eq!(
                        state.layers_dirty.is_dirty(),
                        !layers_applied,
                        "{kind}, {removal:?}: the row tests the layer state it names"
                    );

                    if !object_cant_be_sacrificed_by(&state, player, creature) {
                        free.push((*kind, removal, layers_applied));
                    }
                }
            }
        }
        assert_eq!(
            free,
            vec![
                ("quoted ability", AbilityRemoval::AfterTheBan, false),
                ("quoted ability", AbilityRemoval::AfterTheBan, true),
            ],
            "only a later ability removal ends the ban, and only when the ban is an ability"
        );
    }

    /// CR 702.184a + CR 702.184c: Stoic Star-Captain ("Each creature you
    /// control crews Vehicles and stations permanents as though its power were
    /// 2 greater.") on a creature with power `i32::MAX`: the exact station
    /// contribution is i32::MAX + 2, and the i32 reading saturates. Station
    /// ruling: "If the tapped creature has negative power, no charge counters
    /// are put onto or removed from the permanent with station."
    #[test]
    fn station_contribution_exact_past_i32_and_floored_at_zero() {
        let mut state = setup();
        let creature_with_power = |state: &mut GameState, player: PlayerId, power: i32| {
            let id = create_object(
                state,
                CardId(1),
                player,
                "Stoic Star-Captain".to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj.set_power(Some(power));
            obj.set_toughness(Some(3));
            obj.set_copiable_base_power(Some(power));
            obj.set_copiable_base_toughness(Some(3));
            id
        };
        let captain = creature_with_power(&mut state, PlayerId(0), i32::MAX);
        let modifier = parse_static_line(
            "Each creature you control crews Vehicles and stations permanents as though its power were 2 greater.",
        )
        .expect("Stoic Star-Captain's static must parse");
        {
            // Push into both definition lists before the layers flush, so the
            // reseed keeps the static.
            let obj = state.objects.get_mut(&captain).unwrap();
            obj.static_definitions.push(modifier.clone());
            std::sync::Arc::make_mut(&mut obj.base_static_definitions).push(modifier);
        }
        // P1's creature is not "a creature you control" for P0's Captain, so
        // it has no delta.
        let negative = creature_with_power(&mut state, PlayerId(1), -3);
        crate::game::layers::evaluate_layers(&mut state);
        assert_eq!(
            state.objects[&captain].power(Reader::Outside),
            Some(i32::MAX),
            "reach guard: the layers keep the base power"
        );

        assert_eq!(
            object_crew_power_contribution_exact(&state, captain, CrewAction::Station),
            2_147_483_649
        );
        assert_eq!(
            object_crew_power_contribution(&state, captain, CrewAction::Station),
            i32::MAX
        );

        assert_eq!(state.objects[&negative].power(Reader::Outside), Some(-3));
        assert_eq!(
            object_crew_power_contribution_exact(&state, negative, CrewAction::Station),
            0
        );
        assert_eq!(
            object_crew_power_contribution(&state, negative, CrewAction::Station),
            0
        );
    }
}

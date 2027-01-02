use std::str::FromStr;

use crate::game::casting_costs::cost_has_x;
use crate::game::combat::AttackTarget;
use crate::game::game_object::GameObject;
use crate::game::zone_pipeline::{self, ZoneMoveRequest};
use crate::types::ability::{
    AbilityCost, AbilityDefinition, CastVariantPaid, Effect, NinjutsuVariant, RuntimeHandler,
    TargetFilter,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{CastingVariant, GameState, WaitingFor};
use crate::types::identifiers::{CardId, ObjectId};
use crate::types::keywords::{
    BestowCost, BlitzCost, EmbalmCost, EmergeCost, EternalizeCost, EvokeCost, FlashbackCost,
    GiftKind, Keyword, KeywordGrantPolicy, KeywordKind, MatchedProtectionQuality,
    ProtectionColorSet, ProtectionColorlessness, ProtectionPlayerScope, ProtectionTarget,
    SuspendCount,
};
use crate::types::mana::{ManaColor, ManaCost};
use crate::types::phase::Phase;
use crate::types::player::PlayerId;
use crate::types::statics::{CostModifyMode, StaticMode};
use crate::types::text_grammar::parse_subtype_borrowed;
use crate::types::zones::Zone;

use super::engine::{EngineError, PriorityAnnouncementFacadeAccess, PriorityPrincipal};

/// An engine-authored Ninjutsu-family activation announcement for Priority
/// preflight. The hand/command source and return creature stay private to the
/// keyword authority until facade conversion.
pub(in crate::game) struct PriorityNinjutsuAnnouncement {
    ninjutsu_object_id: ObjectId,
    creature_to_return: ObjectId,
}

impl PriorityNinjutsuAnnouncement {
    fn new(ninjutsu_object_id: ObjectId, creature_to_return: ObjectId) -> Self {
        Self {
            ninjutsu_object_id,
            creature_to_return,
        }
    }

    pub(in crate::game) fn ninjutsu_object_id(
        &self,
        _access: &PriorityAnnouncementFacadeAccess,
    ) -> ObjectId {
        self.ninjutsu_object_id
    }

    pub(in crate::game) fn creature_to_return(
        &self,
        _access: &PriorityAnnouncementFacadeAccess,
    ) -> ObjectId {
        self.creature_to_return
    }
}

/// Check if a game object has a specific keyword, using discriminant-based matching
/// for simple keywords (ignoring associated data for parameterized variants).
///
/// Object-scoped: reads the post-layer `obj.keywords` list, which is only
/// authoritative for battlefield objects. For an object that can be in hand,
/// graveyard, exile, or on the stack, use
/// [`object_has_effective_keyword_kind`] — it consults off-zone keyword
/// grants that this function cannot see.
pub fn has_keyword(obj: &GameObject, keyword: &Keyword) -> bool {
    // allow-raw-authority: this IS the object-scoped authority
    obj.keywords
        .iter()
        .any(|k| std::mem::discriminant(k) == std::mem::discriminant(keyword))
}

/// CR 702.16: borrowed traversal over an object's protection qualities.
/// Shared by targeting and attachment legality so both read the same list
/// without cloning or re-looking-up the host.
pub(crate) fn protection_qualities(
    obj: &GameObject,
) -> impl Iterator<Item = &crate::types::keywords::ProtectionTarget> {
    obj.keywords.iter().filter_map(|keyword| match keyword {
        Keyword::Protection(quality) => Some(quality),
        _ => None,
    })
}

/// Object-scoped keyword-kind query — same battlefield-only caveat as
/// [`has_keyword`]; prefer [`object_has_effective_keyword_kind`] for objects
/// that can be off-battlefield.
pub fn has_keyword_kind(obj: &GameObject, kind: KeywordKind) -> bool {
    // allow-raw-authority: this IS the object-scoped authority
    obj.keywords.iter().any(|keyword| keyword.kind() == kind)
}

/// Count instances of a keyword kind on a battlefield object's post-layer list.
pub(crate) fn battlefield_keyword_instance_count(obj: &GameObject, kind: KeywordKind) -> usize {
    obj.keywords
        .iter()
        .filter(|keyword| keyword.kind() == kind)
        .count()
}

/// CR 702.5a + CR 702.5c: the object's own enchant restrictions — the filter of
/// each `Enchant [object or player]` keyword it has. CR 702.5c: with multiple
/// instances, all of them apply, so a host is legal only when it matches every
/// filter this yields (empty when the object has no enchant ability).
///
/// Object-scoped, with the same battlefield caveat as [`has_keyword`]: it reads
/// the keywords of the object the caller holds. Attachment legality holds either
/// a battlefield permanent or a CR 614.12 entry projection whose characteristics
/// (including a token's intrinsic Enchant, CR 111.3) are already materialized;
/// both answer from their own keyword list.
pub(crate) fn enchant_restrictions(
    obj: &GameObject,
) -> impl Iterator<Item = &crate::types::ability::TargetFilter> {
    // allow-raw-authority: this IS the object-scoped Enchant-payload authority
    obj.keywords.iter().filter_map(|keyword| match keyword {
        Keyword::Enchant(filter) => Some(filter),
        _ => None,
    })
}

/// Whether generic keyword removal strips this candidate.
/// CR 702.11d + CR 702.11e: losing hexproof removes all qualified hexproof
/// abilities. Other removal operands keep their existing same-variant scope.
pub(crate) fn keyword_matches_removal(candidate: &Keyword, removed: &Keyword) -> bool {
    std::mem::discriminant(candidate) == std::mem::discriminant(removed)
        || (removed == &Keyword::Hexproof && candidate.kind() == KeywordKind::Hexproof)
}

/// CR 603.10 + CR 608.2i + CR 400.7: what a filter door holds when it asks
/// about an object's keywords. The door declares it; the authority never
/// infers liveness from an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HeldObject {
    /// The live object of its id, or a view of it that the door rescoped only
    /// in who controls it (`matches_target_filter_in_owner_zone`'s CR 109.5
    /// owner substitution). Off the battlefield it answers through the live
    /// object's off-zone effective keywords, which include off-zone grants.
    Live,
    /// A snapshot of an earlier moment (attack, counter, damage and event
    /// records; entry observations) or a projection of a hypothetical one
    /// (CR 614.12 entry projections, face-down and token entry objects). It
    /// answers from its own keywords: the object `FilterProp::WithKeyword` reads.
    Detached,
}

/// CR 603.10 + CR 608.2i + CR 400.7: whether the object a caller holds has a
/// keyword of `kind`. A caller holding a rescoped view of the live object
/// (same object, one attribute substituted) passes `HeldObject::Live`.
pub(crate) fn effective_keyword_kind_of(
    state: &GameState,
    obj: &GameObject,
    held: HeldObject,
    kind: KeywordKind,
) -> bool {
    match held {
        HeldObject::Detached => has_keyword_kind(obj, kind),
        HeldObject::Live if obj.zone == Zone::Battlefield => has_keyword_kind(obj, kind),
        HeldObject::Live => {
            crate::game::off_zone_characteristics::off_zone_has_keyword_kind(state, obj.id, kind)
        }
    }
}

pub fn object_has_effective_keyword_kind(
    state: &GameState,
    object_id: ObjectId,
    kind: KeywordKind,
) -> bool {
    state
        .objects
        .get(&object_id)
        .is_some_and(|obj| effective_keyword_kind_of(state, obj, HeldObject::Live, kind))
}

/// CR 702.61a: True when any spell on the stack has split second. While true,
/// players can't cast spells or activate abilities that aren't mana abilities.
/// CR 608.2n: `resolve_top` pops the resolving spell out of `state.stack` into
/// `state.resolving_stack_entry` while it is still on the stack; include that
/// carrier while `resolving_spell_is_still_on_the_stack` says it is still there
/// (left-stack/recast cases are handled by that authority).
pub fn stack_has_split_second(state: &GameState) -> bool {
    let has_split_second = |id: ObjectId| {
        state
            .objects
            .get(&id)
            .is_some_and(|obj| has_keyword(obj, &Keyword::SplitSecond))
    };
    state.stack.iter().any(|entry| has_split_second(entry.id))
        || state.resolving_stack_entry.as_ref().is_some_and(|entry| {
            super::stack::resolving_spell_is_still_on_the_stack(state, entry.id)
                && has_split_second(entry.id)
        })
}

/// CR 702.34a: the cost of the flashback instance [`default_keyword_instance`]
/// picks. `None` when no instance has a payable cost.
pub fn effective_flashback_cost(state: &GameState, object_id: ObjectId) -> Option<FlashbackCost> {
    let keyword = default_keyword_instance(state, object_id, KeywordKind::Flashback)?;
    flashback_cost_of(state, object_id, &keyword)
}

/// CR 702.34a: the flashback cost one flashback instance of `object_id` names,
/// with its placeholder mana cost resolved against the card. `None` when
/// `keyword` isn't a flashback instance or its cost is unpayable (CR 118.6).
pub(crate) fn flashback_cost_of(
    state: &GameState,
    object_id: ObjectId,
    keyword: &Keyword,
) -> Option<FlashbackCost> {
    match keyword {
        Keyword::Flashback(cost) => match cost {
            FlashbackCost::Mana(mana_cost) => {
                payable_keyword_mana_cost(state, object_id, mana_cost).map(FlashbackCost::Mana)
            }
            FlashbackCost::NonMana(ability_cost) => {
                Some(FlashbackCost::NonMana(ability_cost.clone()))
            }
        },
        _ => None,
    }
}

/// CR 702.174a: Effective Gift kind for casting prompts (hand / stack included).
/// Routes through [`effective_keyword_for_object`] so off-zone grants are visible.
pub fn effective_gift_kind(state: &GameState, object_id: ObjectId) -> Option<GiftKind> {
    match effective_keyword_for_object(state, object_id, KeywordKind::Gift)? {
        Keyword::Gift(kind) => Some(kind),
        _ => None,
    }
}

/// CR 702.146a: Effective Disturb alt-cost for an object in the graveyard.
pub fn effective_disturb_cost(state: &GameState, object_id: ObjectId) -> Option<ManaCost> {
    let keyword =
        effective_keyword_for_object(state, object_id, KeywordKind::Disturb).or_else(|| {
            let obj = state.objects.get(&object_id)?;
            // #7565: the explicit swap-snapshot marker says "the live face is
            // the alternative and this slot holds the stashed normal face" —
            // a still-unswapped DFC back face must not grant Disturb. (The old
            // discriminator was layout_kind.is_none(), an implicit contract
            // with snapshot_object_face's erasure.)
            let stored_front_face = obj
                .back_face
                .as_ref()
                .filter(|face| face.is_swap_snapshot)?;
            stored_front_face
                .keywords
                .iter()
                .find(|keyword| keyword.kind() == KeywordKind::Disturb)
                .cloned()
        })?;
    match keyword {
        Keyword::Disturb(cost) => Some(resolve_keyword_mana_cost(state, object_id, &cost)),
        _ => None,
    }
}

/// CR 702.138a: Resolve an object's effective escape cost into its mana sub-cost
/// (paid via the normal mana flow, CR 601.2g) and the residual additional cost
/// (usually "Exile N other cards from your graveyard", possibly a Composite of
/// several exile clauses; paid via `pay_additional_cost`, CR 601.2h).
///
/// A printed escape card always carries at least the graveyard-exile sub-cost,
/// and the granted/native compound (parser) always carries the exile residual.
/// Only a `FromStr`/JSON placeholder (`EscapeCost::Mana` with no residual) or a
/// parse failure yields no residual — refuse those (return `None`) so the
/// mis-parse surfaces rather than producing an illegal cost-free escape cast.
pub fn effective_escape_data(
    state: &GameState,
    object_id: ObjectId,
) -> Option<(ManaCost, AbilityCost)> {
    let keyword = default_keyword_instance(state, object_id, KeywordKind::Escape)?;
    escape_data_of(state, object_id, &keyword)
}

/// CR 702.138a: the mana sub-cost and residual one escape instance of
/// `object_id` names (see [`effective_escape_data`]). `None` when `keyword`
/// isn't an escape instance, has no residual, or has an unpayable mana sub-cost
/// (CR 118.6: Underworld Breach on a card with no mana cost).
pub(crate) fn escape_data_of(
    state: &GameState,
    object_id: ObjectId,
    keyword: &Keyword,
) -> Option<(ManaCost, AbilityCost)> {
    match keyword {
        Keyword::Escape(escape) => {
            let (mana, residual) = super::casting::split_escape_cost_components(escape);
            // CR 702.138a: a real escape cost always has a non-mana residual
            // (the exile sub-cost). No residual ⇒ unparsed placeholder ⇒ refuse.
            let residual = residual?;
            let mana =
                payable_keyword_mana_cost(state, object_id, &mana.unwrap_or(ManaCost::NoCost))?;
            Some((mana, residual))
        }
        _ => None,
    }
}

/// CR 702.164b: A creature's total toxic value is the sum of N over ALL its
/// effective toxic instances (printed + granted, on or off the battlefield).
/// Sums over the plural `effective_off_zone_keywords` primitive (battlefield →
/// `obj.keywords`; off-battlefield → off-zone continuous-effect resolution),
/// matching the effective view used by the sibling `object_has_effective_keyword_kind`
/// flags rather than reading printed `obj.keywords` directly. (Toxic has no
/// distinct `KeywordKind` — it collapses to `Unknown` — so the sum is taken over
/// the `Keyword::Toxic` variant, not a kind filter.)
pub fn effective_total_toxic_value(state: &GameState, object_id: ObjectId) -> u32 {
    crate::game::off_zone_characteristics::effective_off_zone_keywords(state, object_id)
        .iter()
        .filter_map(|keyword| match keyword {
            Keyword::Toxic(amount) => Some(*amount),
            _ => None,
        })
        .sum()
}

/// CR 702.52a: Effective Dredge value for a card, preserving the keyword's
/// parameter while honoring off-zone characteristic grants.
pub fn effective_dredge_value(state: &GameState, object_id: ObjectId) -> Option<u32> {
    let keyword = effective_keyword_for_object(state, object_id, KeywordKind::Dredge)?;
    match keyword {
        Keyword::Dredge(value) => Some(value),
        _ => None,
    }
}

/// CR 702.187b: Effective Mayhem alt-cost for a card in the graveyard, honoring
/// off-zone characteristic grants (e.g. Green Goblin's "Each nonland card in
/// your graveyard has mayhem. The mayhem cost is equal to its mana cost.") in
/// addition to a printed Mayhem keyword. `None` also when that cost is unpayable
/// (CR 118.6). The availability gate ("discarded this turn") is checked
/// separately by the caster, not here.
pub fn effective_mayhem_cost(state: &GameState, object_id: ObjectId) -> Option<ManaCost> {
    let keyword = effective_keyword_for_object(state, object_id, KeywordKind::Mayhem)?;
    match keyword {
        Keyword::Mayhem(cost) => payable_keyword_mana_cost(state, object_id, &cost),
        _ => None,
    }
}

/// CR 702.143a + CR 113.6b: Effective Foretell cost for a card in hand, honoring
/// off-zone characteristic grants (Dream Devourer's "Each nonland card in your
/// hand without foretell has foretell. Its foretell cost is equal to its mana
/// cost reduced by {2}.") in addition to a printed Foretell keyword. Resolves the
/// placeholder cost (`SelfManaCost` / `SelfManaCostReduced`) against the card's
/// own printed mana cost via `resolve_keyword_mana_cost`. Unlike
/// `effective_mayhem_cost`, it doesn't refuse an unpayable cost.
pub fn effective_foretell_cost(state: &GameState, object_id: ObjectId) -> Option<ManaCost> {
    // CR 702.143a + CR 113.6b: single authority (mirrors effective_mayhem/harmonize/
    // sneak). effective_keyword_for_object routes battlefield->obj.keywords, else->the
    // off-zone layer (base_keywords + off-zone Add/Remove), so an off-zone
    // RemoveKeyword(Foretell)/RemoveAllAbilities correctly strips a PRINTED foretell.
    let keyword = effective_keyword_for_object(state, object_id, KeywordKind::Foretell)?;
    match keyword {
        Keyword::Foretell(cost) => Some(resolve_keyword_mana_cost(state, object_id, &cost)),
        _ => None,
    }
}

/// CR 702.180a: Effective Harmonize alt-cost for a card in the graveyard,
/// honoring off-zone keyword grants (e.g. Songcrafter Mage's "target instant or
/// sorcery card in your graveyard gains harmonize until end of turn. Its
/// harmonize cost is equal to its mana cost.") in addition to a printed Harmonize
/// keyword. Resolves `ManaCost::SelfManaCost` to the card's own mana cost via
/// `payable_keyword_mana_cost`, mirroring `effective_mayhem_cost`; `None` also
/// when that cost is unpayable (CR 118.6). The tap-a-creature cost reduction
/// (CR 702.180a/b) is applied separately at payment time.
pub fn effective_harmonize_cost(state: &GameState, object_id: ObjectId) -> Option<ManaCost> {
    let keyword = effective_keyword_for_object(state, object_id, KeywordKind::Harmonize)?;
    match keyword {
        Keyword::Harmonize(cost) => payable_keyword_mana_cost(state, object_id, &cost),
        _ => None,
    }
}

/// CR 702.190a: Effective Sneak alt-cost for an object, honoring off-zone characteristic
/// grants (e.g., Ninja Teen's "creature cards in your graveyard have sneak {cost}").
pub fn effective_sneak_cost(state: &GameState, object_id: ObjectId) -> Option<ManaCost> {
    let keyword = effective_keyword_for_object(state, object_id, KeywordKind::Sneak)?;
    match keyword {
        Keyword::Sneak(cost) => Some(resolve_keyword_mana_cost(state, object_id, &cost)),
        _ => None,
    }
}

/// CR 113.2c + CR 702.188a: every distinct web-slinging cost `caster` may pay for
/// `object_id`, printed first, then granted (Spiders-Man, Heroic Horde's own
/// {4}{G}{G}, then Amazing Spider-Man's {G}{W}{U}).
///
/// CR 702.102b: CORRECTNESS-NEUTRAL — web-slinging (CR 702.188a) functions only on
/// creature spells and is never carried by or value-key-granted to an
/// instant/sorcery split card, so a fused split cast's combined-vs-front projection
/// can never change this read. Left on the non-fuse-aware collector deliberately.
pub fn effective_web_slinging_costs(
    state: &GameState,
    caster: PlayerId,
    object_id: ObjectId,
) -> Vec<ManaCost> {
    cast_time_keyword_instances(state, caster, object_id, |keyword| {
        matches!(keyword, Keyword::WebSlinging(_))
    })
    .into_iter()
    .filter_map(|keyword| match keyword {
        Keyword::WebSlinging(cost) => Some(cost),
        _ => None,
    })
    .collect()
}

/// CR 702.62a: Effective Suspend `[cost]` for an object, honoring off-zone reads
/// (a card in hand exposes its printed Suspend via `base_keywords`). Mirrors
/// `effective_sneak_cost`.
pub fn effective_suspend_cost(state: &GameState, object_id: ObjectId) -> Option<ManaCost> {
    match effective_keyword_for_object(state, object_id, KeywordKind::Suspend)? {
        Keyword::Suspend { cost, .. } => Some(resolve_keyword_mana_cost(state, object_id, &cost)),
        _ => None,
    }
}

/// CR 107.3 + CR 702.62a: the lowest X an object's "Suspend X—[cost]" lets a player
/// choose ("X can't be 0."), when `paid` is that suspend cost.
pub(super) fn effective_suspend_x_floor(
    state: &GameState,
    object_id: ObjectId,
    paid: &ManaCost,
) -> Option<u32> {
    let Keyword::Suspend { count, cost } =
        effective_keyword_for_object(state, object_id, KeywordKind::Suspend)?
    else {
        return None;
    };
    match count {
        SuspendCount::X { min } => {
            (resolve_keyword_mana_cost(state, object_id, &cost) == *paid).then_some(min)
        }
        SuspendCount::Fixed(_) => None,
    }
}

/// CR 118.9 + CR 702.62a: Single authority for
/// `AbilityCost::KeywordCostOfCastSpell`. Maps a keyword kind whose alternative
/// cost is a single `ManaCost` to that cost on `object_id`. Returns `None` for
/// kinds whose cost is not a single `ManaCost` (Flashback non-mana, Escape
/// compound) — the parser never emits those, so a `None` here is a defensive
/// refusal that surfaces a misparse rather than silently miscosting. A harmonize
/// or mayhem cost equal to a missing mana cost is `None` too (CR 118.6).
pub fn effective_keyword_mana_cost(
    state: &GameState,
    object_id: ObjectId,
    keyword: KeywordKind,
) -> Option<ManaCost> {
    match keyword {
        KeywordKind::Suspend => effective_suspend_cost(state, object_id),
        KeywordKind::Sneak => effective_sneak_cost(state, object_id),
        KeywordKind::Mayhem => effective_mayhem_cost(state, object_id),
        KeywordKind::Harmonize => effective_harmonize_cost(state, object_id),
        KeywordKind::Disturb => effective_disturb_cost(state, object_id),
        _ => None,
    }
}

fn effective_keyword_for_object(
    state: &GameState,
    object_id: ObjectId,
    kind: KeywordKind,
) -> Option<Keyword> {
    let obj = state.objects.get(&object_id)?;
    if obj.zone == Zone::Battlefield {
        return obj
            .keywords
            .iter()
            .find(|keyword| keyword.kind() == kind)
            .cloned();
    }

    crate::game::off_zone_characteristics::effective_off_zone_keyword(state, object_id, kind)
}

/// CR 113.2c + CR 601.2b: the casting methods whose cast elects one keyword
/// instance — a card can have several distinct instances of that keyword
/// (Deep Analysis' printed flashback and Lier's granted one; Mechanozoa's
/// printed warp and Tannuk's granted one), each its own alternative cost, and
/// the caster announces which one they pay. `Some` of
/// the keyword kind for those methods; `None` for every other method.
/// These are the methods an unannounced cast is prepared for. The ones a cast must
/// opt into (evoke, blitz, ...) elect an instance too, through
/// [`electable_keyword_instances`], which pricing and offers read; the methods in
/// neither keep their single-instance read.
pub fn instance_elected_kind(variant: CastingVariant) -> Option<KeywordKind> {
    match variant {
        CastingVariant::Flashback | CastingVariant::Escape | CastingVariant::Warp => {
            variant.cast_keyword()
        }
        CastingVariant::Normal
        | CastingVariant::Adventure
        | CastingVariant::Omen
        | CastingVariant::Retrace
        | CastingVariant::Harmonize
        | CastingVariant::Mayhem
        | CastingVariant::Aftermath
        | CastingVariant::Disturb
        | CastingVariant::GraveyardPermission { .. }
        | CastingVariant::HandPermission { .. }
        | CastingVariant::ExilePermission { .. }
        | CastingVariant::Sneak { .. }
        | CastingVariant::WebSlinging { .. }
        | CastingVariant::Miracle
        | CastingVariant::Madness
        | CastingVariant::Evoke
        | CastingVariant::Emerge
        | CastingVariant::Dash
        | CastingVariant::Blitz
        | CastingVariant::Spectacle
        | CastingVariant::Suspend
        | CastingVariant::Plot
        | CastingVariant::Foretell
        | CastingVariant::Overload
        | CastingVariant::Bestow
        | CastingVariant::Awaken
        | CastingVariant::Cleave
        | CastingVariant::MoreThanMeetsTheEye
        | CastingVariant::Impending
        | CastingVariant::Prototype
        | CastingVariant::Mutate
        | CastingVariant::Freerunning
        | CastingVariant::Prowl
        | CastingVariant::JumpStart
        | CastingVariant::Surge
        | CastingVariant::FaceDown
        | CastingVariant::Fuse => None,
    }
}

/// The instance of `kind` a single-instance reader uses (the latest applied
/// grant off the battlefield), passing over instances with an unpayable cost
/// (CR 118.6) while the card has a payable one. For an instance-elected method
/// this is the cast route the engine took before casts announced an instance; AI
/// reach prices its first pass from it so that pass stays the earlier one, except
/// where the latest instance's cost is unpayable.
pub(crate) fn default_keyword_instance(
    state: &GameState,
    object_id: ObjectId,
    kind: KeywordKind,
) -> Option<Keyword> {
    let latest = effective_keyword_for_object(state, object_id, kind)?;
    if alternative_cost_instance_is_payable(state, object_id, &latest) {
        return Some(latest);
    }
    let instances = effective_keyword_instances(state, object_id, kind);
    latest_payable_instance(state, object_id, &instances).or(Some(latest))
}

/// CR 118.6 + CR 601.2h: whether the alternative cost `keyword` names on
/// `object_id` can be paid at all: a flashback, escape or emerge cost equal to a
/// mana cost the card doesn't have can't. An escape cost that can't be read isn't
/// payable either. Every other keyword answers `true`.
pub(crate) fn alternative_cost_instance_is_payable(
    state: &GameState,
    object_id: ObjectId,
    keyword: &Keyword,
) -> bool {
    match keyword {
        Keyword::Flashback(_) => flashback_cost_of(state, object_id, keyword).is_some(),
        Keyword::Escape(_) => escape_data_of(state, object_id, keyword).is_some(),
        Keyword::Emerge(cost) => !matches!(
            resolve_keyword_mana_cost(state, object_id, &cost.mana_cost),
            ManaCost::NoCost
        ),
        _ => true,
    }
}

/// CR 113.2c + CR 601.2b: whether `object_id` has two or more distinct
/// instances of an instance-elected casting keyword, so a cast of it can
/// announce among several alternative costs of one method.
pub fn has_alternative_cost_instance_choice(state: &GameState, object_id: ObjectId) -> bool {
    let effective =
        crate::game::off_zone_characteristics::effective_off_zone_keywords(state, object_id);
    [
        CastingVariant::Flashback,
        CastingVariant::Escape,
        CastingVariant::Warp,
    ]
    .into_iter()
    .filter_map(instance_elected_kind)
    .any(|kind| {
        effective
            .iter()
            .filter(|keyword| keyword.kind() == kind)
            .count()
            > 1
    })
}

/// CR 113.2c: every effective instance of `kind` on `object_id`, in keyword-list
/// order (printed first, then grants in application order). Distinct payloads
/// are distinct instances. The keyword-grant policy determines whether
/// repeated grants remain separate.
pub fn effective_keyword_instances(
    state: &GameState,
    object_id: ObjectId,
    kind: KeywordKind,
) -> Vec<Keyword> {
    crate::game::off_zone_characteristics::effective_off_zone_keywords(state, object_id)
        .into_iter()
        .filter(|keyword| keyword.kind() == kind)
        .collect()
}

/// CR 113.2c: the distinct instances of a keyword that `object_id` has as `caster`
/// casts it, printed first, then granted. Unlike [`effective_keyword_instances`] this
/// includes grants to "spells you cast" (Amazing Spider-Man), which the card does not
/// have while it is only in a hand. Costs that refer to the card's own mana cost are
/// resolved, so equal costs are one instance.
fn cast_time_keyword_instances(
    state: &GameState,
    caster: PlayerId,
    object_id: ObjectId,
    is_keyword: impl Fn(&Keyword) -> bool,
) -> Vec<Keyword> {
    let Some(obj) = state.objects.get(&object_id) else {
        return Vec::new();
    };
    let keywords = if super::casting::spell_keyword_can_be_granted(state, caster) {
        super::casting::effective_spell_keyword_instances(state, caster, object_id)
    } else {
        obj.keywords.clone()
    };
    let mut instances = Vec::new();
    for keyword in keywords {
        if is_keyword(&keyword) {
            let keyword = resolve_self_cost_spell_keyword(state, object_id, &keyword);
            if !instances.contains(&keyword) {
                instances.push(keyword);
            }
        }
    }
    instances
}

/// CR 113.2c + CR 601.2b: the keyword instances a cast of `object_id` by `variant`
/// chooses between, each its own alternative cost. `None` for a method that elects no
/// instance. The single list of the methods that do: one that joins it is priced,
/// offered and announced per instance.
pub(crate) fn electable_keyword_instances(
    state: &GameState,
    caster: PlayerId,
    object_id: ObjectId,
    variant: CastingVariant,
) -> Option<Vec<Keyword>> {
    if let Some(kind) = instance_elected_kind(variant) {
        return Some(effective_keyword_instances(state, object_id, kind));
    }
    let method = OptInMethod::of_variant(variant)?;
    Some(cast_time_keyword_instances(
        state,
        caster,
        object_id,
        |keyword| OptInMethod::of_keyword(keyword) == Some(method),
    ))
}

/// The casting methods a cast must opt into that elect one keyword instance: an effect
/// can give the keyword to a spell that already has it (Ashling, the Limitless and a
/// printed evoke; Henzie "Toolbox" Torre and a printed blitz, CR 702.152b: "only one may
/// be used to cast that spell").
#[derive(Clone, Copy, PartialEq, Eq)]
enum OptInMethod {
    WebSlinging,
    Evoke,
    Blitz,
    Emerge,
    Freerunning,
    Prowl,
    Spectacle,
}

impl OptInMethod {
    fn of_variant(variant: CastingVariant) -> Option<Self> {
        match variant {
            CastingVariant::WebSlinging { .. } => Some(Self::WebSlinging),
            CastingVariant::Evoke => Some(Self::Evoke),
            CastingVariant::Blitz => Some(Self::Blitz),
            CastingVariant::Emerge => Some(Self::Emerge),
            CastingVariant::Freerunning => Some(Self::Freerunning),
            CastingVariant::Prowl => Some(Self::Prowl),
            CastingVariant::Spectacle => Some(Self::Spectacle),
            CastingVariant::Normal
            | CastingVariant::Adventure
            | CastingVariant::Omen
            | CastingVariant::Escape
            | CastingVariant::Retrace
            | CastingVariant::Harmonize
            | CastingVariant::Mayhem
            | CastingVariant::Flashback
            | CastingVariant::Aftermath
            | CastingVariant::Disturb
            | CastingVariant::GraveyardPermission { .. }
            | CastingVariant::HandPermission { .. }
            | CastingVariant::ExilePermission { .. }
            | CastingVariant::Sneak { .. }
            | CastingVariant::Miracle
            | CastingVariant::Madness
            | CastingVariant::Dash
            | CastingVariant::Suspend
            | CastingVariant::Plot
            | CastingVariant::Foretell
            | CastingVariant::Warp
            | CastingVariant::Overload
            | CastingVariant::Bestow
            | CastingVariant::Awaken
            | CastingVariant::Cleave
            | CastingVariant::MoreThanMeetsTheEye
            | CastingVariant::Impending
            | CastingVariant::Prototype
            | CastingVariant::Mutate
            | CastingVariant::JumpStart
            | CastingVariant::Surge
            | CastingVariant::FaceDown
            | CastingVariant::Fuse => None,
        }
    }

    fn of_keyword(keyword: &Keyword) -> Option<Self> {
        match keyword {
            Keyword::WebSlinging(_) => Some(Self::WebSlinging),
            Keyword::Evoke(_) => Some(Self::Evoke),
            Keyword::Blitz(_) => Some(Self::Blitz),
            Keyword::Emerge(_) => Some(Self::Emerge),
            Keyword::Freerunning(_) => Some(Self::Freerunning),
            Keyword::Prowl(_) => Some(Self::Prowl),
            Keyword::Spectacle(_) => Some(Self::Spectacle),
            _ => None,
        }
    }
}

/// CR 113.2c + CR 118.9a: whether a spell keeps every instance of `keyword` it is given,
/// for the caster to choose between. See [`electable_keyword_instances`].
pub(crate) fn is_opt_in_elected_keyword(keyword: &Keyword) -> bool {
    OptInMethod::of_keyword(keyword).is_some()
}

/// CR 113.2c: whether a cast of `object_id` from a hand, or from a graveyard for its
/// blitz cost (Muldrotha, the Gravetide), chooses between two or more instances of one
/// method's keyword, so an answer that only says "the alternative cost" doesn't name what
/// is paid. Web-slinging is not one: it has a cast action of its own, which names the
/// cost.
pub(crate) fn cast_elects_among_instances(
    state: &GameState,
    caster: PlayerId,
    object_id: ObjectId,
) -> bool {
    let Some(zone) = state.objects.get(&object_id).map(|obj| obj.zone) else {
        return false;
    };
    let offered = |method: OptInMethod| match zone {
        Zone::Hand => method != OptInMethod::WebSlinging,
        Zone::Graveyard => method == OptInMethod::Blitz,
        Zone::Library | Zone::Battlefield | Zone::Stack | Zone::Exile | Zone::Command => false,
    };
    let instances = cast_time_keyword_instances(state, caster, object_id, |keyword| {
        OptInMethod::of_keyword(keyword).is_some_and(offered)
    });
    instances.iter().enumerate().any(|(index, keyword)| {
        instances[..index]
            .iter()
            .any(|earlier| OptInMethod::of_keyword(earlier) == OptInMethod::of_keyword(keyword))
    })
}

/// The latest of `instances` with a payable cost (CR 118.6), or the latest when none
/// has one: the instance a single-instance reader uses (see
/// [`default_keyword_instance`]).
pub(crate) fn latest_payable_instance(
    state: &GameState,
    object_id: ObjectId,
    instances: &[Keyword],
) -> Option<Keyword> {
    instances
        .iter()
        .rev()
        .find(|keyword| alternative_cost_instance_is_payable(state, object_id, keyword))
        .or(instances.last())
        .cloned()
}

/// CR 601.2b + CR 118.9a: which of `instances` a cast of `object_id` pays, as the cast
/// announces it. A named instance must still be one of them; with none named, the sole
/// instance with a payable cost is the answer and several are refused as ambiguous
/// rather than priced off whichever comes last. When no instance is payable (CR 118.6)
/// one is still returned, for preparation to refuse. `Ok(None)` when there is none.
pub(crate) fn elect_alternative_cost_keyword(
    state: &GameState,
    object_id: ObjectId,
    instances: &[Keyword],
    named: Option<&Keyword>,
) -> Result<Option<Keyword>, EngineError> {
    match named {
        Some(keyword) if instances.contains(keyword) => Ok(Some(keyword.clone())),
        Some(_) => Err(EngineError::ActionNotAllowed(
            "The announced alternative cost is no longer one of this card's abilities".to_string(),
        )),
        None => {
            let mut payable = instances
                .iter()
                .filter(|keyword| alternative_cost_instance_is_payable(state, object_id, keyword));
            match (payable.next(), payable.next()) {
                (Some(_), Some(_)) => Err(EngineError::ActionNotAllowed(
                    "This card has several alternative costs of that kind; announce which one is \
                     paid"
                        .to_string(),
                )),
                (Some(sole), None) => Ok(Some(sole.clone())),
                (None, _) => Ok(instances.last().cloned()),
            }
        }
    }
}

/// CR 601.2f: the instance a cast already announced (its total cost is locked
/// from it), read back after preparation. The bound payload is used as is: a
/// grantor that has since left doesn't retract the announced cost. Without a
/// bound instance the cast elects one as at preparation.
pub(crate) fn bound_alternative_cost_keyword(
    state: &GameState,
    object_id: ObjectId,
    kind: KeywordKind,
    bound: Option<&Keyword>,
) -> Result<Option<Keyword>, EngineError> {
    match bound {
        Some(keyword) if keyword.kind() == kind => Ok(Some(keyword.clone())),
        Some(_) => Err(EngineError::InvalidAction(
            "Announced alternative cost does not match the casting method".to_string(),
        )),
        None => elect_alternative_cost_keyword(
            state,
            object_id,
            &effective_keyword_instances(state, object_id, kind),
            None,
        ),
    }
}

/// CR 702.34a: the flashback cost of the instance this cast pays.
pub(crate) fn bound_flashback_cost(
    state: &GameState,
    object_id: ObjectId,
    bound: Option<&Keyword>,
) -> Result<Option<FlashbackCost>, EngineError> {
    Ok(
        bound_alternative_cost_keyword(state, object_id, KeywordKind::Flashback, bound)?
            .and_then(|keyword| flashback_cost_of(state, object_id, &keyword)),
    )
}

/// CR 702.138a: the escape mana sub-cost and residual of the instance this
/// cast pays.
pub(crate) fn bound_escape_data(
    state: &GameState,
    object_id: ObjectId,
    bound: Option<&Keyword>,
) -> Result<Option<(ManaCost, AbilityCost)>, EngineError> {
    Ok(
        bound_alternative_cost_keyword(state, object_id, KeywordKind::Escape, bound)?
            .and_then(|keyword| escape_data_of(state, object_id, &keyword)),
    )
}

/// Which entry survives when a grant is identical to an entry already on the
/// keyword list ([`KeywordGrantPolicy::DedupeIdentical`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RedundantGrant {
    /// Keep the existing entry where it is and drop the incoming one (the
    /// battlefield list, whose first-match readers read the earliest entry).
    KeepEarlier,
    /// Remove the existing entry and append the incoming one, so the last entry
    /// of a kind is the latest applied grant (the off-zone list, whose entries
    /// also carry the producing effect).
    KeepLater,
}

/// Applies one granted keyword instance to a keyword list under the shared
/// [`Keyword::grant_policy`]. `keyword_of` projects an entry to its keyword, so
/// the battlefield's `Vec<Keyword>` and the off-zone contribution list share the
/// policy.
pub(crate) fn grant_keyword_instance_into<T>(
    entries: &mut Vec<T>,
    incoming: T,
    keyword_of: impl Fn(&T) -> &Keyword,
    redundant: RedundantGrant,
) -> bool {
    let keyword = keyword_of(&incoming);
    match keyword.grant_policy() {
        KeywordGrantPolicy::Accumulate => {}
        KeywordGrantPolicy::ReplaceSameVariant => {
            let variant = std::mem::discriminant(keyword);
            entries.retain(|entry| std::mem::discriminant(keyword_of(entry)) != variant);
        }
        KeywordGrantPolicy::DedupeIdentical => {
            if let Some(index) = entries
                .iter()
                .position(|entry| keyword_of(entry) == keyword)
            {
                match redundant {
                    RedundantGrant::KeepEarlier => return false,
                    RedundantGrant::KeepLater => {
                        entries.remove(index);
                    }
                }
            }
        }
    }
    entries.push(incoming);
    true
}

/// CR 601.2f + CR 118.9c: Single authority for concretizing a granted keyword's
/// placeholder mana cost against the recipient object's own printed mana cost.
/// `SelfManaCost` → the card's mana cost; `SelfManaValue` → that mana value as
/// generic; `SelfManaCostReduced { reduction }` → the card's mana cost with the
/// generic component reduced (floors at {0}, colored pips untouched). Every seam
/// that stamps a granted keyword's payable cost (foretell exile, miracle offer,
/// miracle cast substitution, activated-ability synthesis) routes through here so
/// no unresolved placeholder reaches the mana payment path.
pub(crate) fn resolve_keyword_mana_cost(
    state: &GameState,
    object_id: ObjectId,
    cost: &ManaCost,
) -> ManaCost {
    match cost {
        ManaCost::SelfManaCost => state
            .objects
            .get(&object_id)
            .map(|obj| obj.mana_cost.clone())
            .unwrap_or(ManaCost::NoCost),
        // CR 202.3: Mana value is a single number; keyword costs bound to mana
        // value resolve to that much generic mana, not the card's colored cost.
        ManaCost::SelfManaValue => state
            .objects
            .get(&object_id)
            // CR 202.3d + CR 709.4b: for a split card off the stack (e.g. an
            // Encore/foretell cost bound to "its mana value" from the graveyard/
            // exile), the mana value is the combined value of both halves.
            .map(|obj| ManaCost::generic(obj.effective_mana_value()))
            .unwrap_or(ManaCost::NoCost),
        // CR 601.2f: "its mana cost reduced by {N}" (Dream Devourer foretell,
        // Aminatou miracle) — reduce only the generic component, floor at {0}.
        ManaCost::SelfManaCostReduced { reduction } => state
            .objects
            .get(&object_id)
            .map(|obj| obj.mana_cost.reduced_by_generic(*reduction))
            .unwrap_or(ManaCost::NoCost),
        _ => cost.clone(),
    }
}

/// CR 118.6 + CR 202.1b: "An ability can also have an unpayable cost if its cost
/// is based on the mana cost of an object with no mana cost." True when `cost` is
/// a placeholder bound to the recipient's MANA COST (`SelfManaCost`,
/// `SelfManaCostReduced`) and the recipient has none, so the concretized
/// `ManaCost::NoCost` would otherwise read as "pay nothing" on the activated-
/// ability payment path. `SelfManaValue` is excluded: a no-mana-cost object's
/// mana value is 0 (CR 202.3a), which is a payable {0}.
pub(crate) fn self_mana_cost_is_unpayable(
    state: &GameState,
    object_id: ObjectId,
    cost: &ManaCost,
) -> bool {
    match cost {
        ManaCost::SelfManaCost | ManaCost::SelfManaCostReduced { .. } => matches!(
            resolve_keyword_mana_cost(state, object_id, cost),
            ManaCost::NoCost
        ),
        // A concrete cost is payable as written; `SelfManaValue` concretizes to
        // the recipient's mana value, which is 0 for a no-mana-cost object.
        ManaCost::NoCost | ManaCost::Cost { .. } | ManaCost::SelfManaValue => false,
    }
}

/// CR 118.6: a granted alternative cost concretized by
/// [`resolve_keyword_mana_cost`], or `None` when it is unpayable
/// ([`self_mana_cost_is_unpayable`]).
fn payable_keyword_mana_cost(
    state: &GameState,
    object_id: ObjectId,
    cost: &ManaCost,
) -> Option<ManaCost> {
    (!self_mana_cost_is_unpayable(state, object_id, cost))
        .then(|| resolve_keyword_mana_cost(state, object_id, cost))
}

/// CR 601.2f + CR 602.1a: Resolve `SelfManaCost` / `SelfManaValue` placeholders
/// anywhere in an `AbilityCost` tree before affordability or payment. The mana
/// payment path treats those placeholders as free, so every payable cost must
/// concretize them against its source object (Kentaro and Sliver Gravemother classes).
pub(crate) fn resolve_self_mana_in_ability_cost(
    state: &GameState,
    source_id: ObjectId,
    cost: &AbilityCost,
) -> AbilityCost {
    match cost {
        AbilityCost::Mana { cost: mana } => AbilityCost::Mana {
            cost: resolve_keyword_mana_cost(state, source_id, mana),
        },
        AbilityCost::Composite { costs } => AbilityCost::Composite {
            costs: costs
                .iter()
                .map(|sub| resolve_self_mana_in_ability_cost(state, source_id, sub))
                .collect(),
        },
        AbilityCost::OneOf { costs } => AbilityCost::OneOf {
            costs: costs
                .iter()
                .map(|sub| resolve_self_mana_in_ability_cost(state, source_id, sub))
                .collect(),
        },
        AbilityCost::PerCounter {
            counter,
            target,
            base,
        } => AbilityCost::PerCounter {
            counter: counter.clone(),
            target: target.clone(),
            base: Box::new(resolve_self_mana_in_ability_cost(state, source_id, base)),
        },
        other => other.clone(),
    }
}

/// CR 702.141a + CR 202.3: Encore grants that bind X to the card's mana value
/// (Sliver Gravemother) must not enter `ChooseXValue` with X choosable at 0.
/// When the synthesized cost still carries a symbolic `{X}` shard, concretize it
/// to the source object's mana value before activation proceeds.
pub(crate) fn concretize_encore_mana_value_in_ability_cost(
    state: &GameState,
    source_id: ObjectId,
    cost: &mut AbilityCost,
) {
    match cost {
        AbilityCost::Mana { cost: mana } if cost_has_x(mana) => {
            // CR 202.3d + CR 709.4b + CR 702.141a: Encore is activated from the
            // graveyard (off the stack), so a split card binds X to its combined
            // mana value.
            let mana_value = state
                .objects
                .get(&source_id)
                .map(|obj| obj.effective_mana_value())
                .unwrap_or(0);
            mana.concretize_x(mana_value);
        }
        AbilityCost::Composite { costs } | AbilityCost::OneOf { costs } => {
            for sub in costs {
                concretize_encore_mana_value_in_ability_cost(state, source_id, sub);
            }
        }
        AbilityCost::PerCounter { base, .. } => {
            concretize_encore_mana_value_in_ability_cost(state, source_id, base);
        }
        _ => {}
    }
}

/// CR 702.84a / CR 702.97a / CR 702.128a / CR 702.129a / CR 702.141a + CR 602.1a:
/// Resolve a `ManaCost::SelfManaCost` or `ManaCost::SelfManaValue` payload
/// carried by a granted graveyard activated keyword to the recipient card's
/// concrete mana sub-cost. Unearth / Encore / Scavenge / Embalm / Eternalize are
/// graveyard *activated* abilities whose mana sub-cost is paid through
/// `AbilityCost::Mana`, and that payment path treats self-referential
/// placeholders as free — so they must be concretized before the activated
/// ability is synthesized. Non-self-referential keywords (printed Embalm
/// `{3}{W}`, Encore `{5}`, or any other keyword) pass through unchanged.
pub fn resolve_self_cost_graveyard_activated_keyword(
    state: &GameState,
    object_id: ObjectId,
    keyword: &Keyword,
) -> Keyword {
    match keyword {
        Keyword::Unearth(cost) => {
            Keyword::Unearth(resolve_keyword_mana_cost(state, object_id, cost))
        }
        Keyword::Encore(cost) => Keyword::Encore(resolve_keyword_mana_cost(state, object_id, cost)),
        Keyword::Scavenge(cost) => {
            Keyword::Scavenge(resolve_keyword_mana_cost(state, object_id, cost))
        }
        Keyword::Embalm(EmbalmCost::Mana(cost)) => Keyword::Embalm(EmbalmCost::Mana(
            resolve_keyword_mana_cost(state, object_id, cost),
        )),
        Keyword::Eternalize(EternalizeCost::Mana(cost)) => Keyword::Eternalize(
            EternalizeCost::Mana(resolve_keyword_mana_cost(state, object_id, cost)),
        ),
        other => other.clone(),
    }
}

/// CR 118.9 + CR 601.2f + CR 604.1: Resolve a `ManaCost::SelfManaCost` /
/// `SelfManaValue` / `SelfManaCostReduced` payload carried by a *cast-time*
/// alternative-cost keyword (CR 702.152a Blitz, CR 702.137a Spectacle, CR
/// 702.119a Emerge, and the rest of the cast-from-hand alt-cost family) to the
/// recipient spell's own concrete mana cost, before that keyword's cost is
/// offered or paid. A `CastWithKeyword` static (CR 604.1) can grant one of
/// these keywords with a bare `SelfManaCost` placeholder payload ("The blitz
/// cost is equal to its mana cost" — Henzie, "Toolbox" Torre); left
/// unresolved, `ManaCost::SelfManaCost` has mana value 0 but is not flagged
/// "without paying mana", so it silently acts as a real {0} alternative cost.
/// This mirrors [`resolve_self_cost_graveyard_activated_keyword`] but covers
/// the disjoint keyword family whose cost is paid on the stack as a spell's
/// total cost (CR 601.2f) rather than as an `AbilityCost::Mana` sub-cost.
///
/// Inclusion criterion: every keyword here is (a) a cast-time alternative or
/// additional cost that substitutes for or accompanies a spell's mana cost,
/// and (b) carries a bare `ManaCost` (or a `Mana(ManaCost)` variant of its
/// cost enum, or a struct payload with a `mana_cost` field such as
/// `EmergeCost`) that a `CastWithKeyword` grant could plausibly bind to a
/// self-referential placeholder. Battlefield/activated-only keywords (Equip,
/// Fortify, Reconfigure, Outlast, Unearth, Ninjutsu, Morph/Megamorph, Kicker)
/// are not granted through this spell-cast seam and are intentionally
/// excluded — they resolve their own placeholders (if any) at their own
/// activation seam. Non-self-referential keywords pass through unchanged.
pub(crate) fn resolve_self_cost_spell_keyword(
    state: &GameState,
    object_id: ObjectId,
    keyword: &Keyword,
) -> Keyword {
    match keyword {
        Keyword::Blitz(BlitzCost::Mana(cost)) => Keyword::Blitz(BlitzCost::Mana(
            resolve_keyword_mana_cost(state, object_id, cost),
        )),
        Keyword::Spectacle(cost) => {
            Keyword::Spectacle(resolve_keyword_mana_cost(state, object_id, cost))
        }
        Keyword::Dash(cost) => Keyword::Dash(resolve_keyword_mana_cost(state, object_id, cost)),
        Keyword::Prowl(cost) => Keyword::Prowl(resolve_keyword_mana_cost(state, object_id, cost)),
        Keyword::Surge(cost) => Keyword::Surge(resolve_keyword_mana_cost(state, object_id, cost)),
        Keyword::Freerunning(cost) => {
            Keyword::Freerunning(resolve_keyword_mana_cost(state, object_id, cost))
        }
        Keyword::Evoke(EvokeCost::Mana(cost)) => Keyword::Evoke(EvokeCost::Mana(
            resolve_keyword_mana_cost(state, object_id, cost),
        )),
        Keyword::Bestow(BestowCost::Mana(cost)) => Keyword::Bestow(BestowCost::Mana(
            resolve_keyword_mana_cost(state, object_id, cost),
        )),
        Keyword::Madness(cost) => {
            Keyword::Madness(resolve_keyword_mana_cost(state, object_id, cost))
        }
        Keyword::Miracle(cost) => {
            Keyword::Miracle(resolve_keyword_mana_cost(state, object_id, cost))
        }
        Keyword::Overload(cost) => {
            Keyword::Overload(resolve_keyword_mana_cost(state, object_id, cost))
        }
        Keyword::Mutate(cost) => Keyword::Mutate(resolve_keyword_mana_cost(state, object_id, cost)),
        Keyword::Mayhem(cost) => Keyword::Mayhem(resolve_keyword_mana_cost(state, object_id, cost)),
        // CR 702.119a: Emerge's mana cost is a struct field (`EmergeCost.mana_cost`),
        // not a bare `ManaCost`, so it needs its own arm; `sacrifice_filter` is
        // untouched (it has no self-referential mana placeholder).
        Keyword::Emerge(EmergeCost {
            mana_cost,
            sacrifice_filter,
        }) => Keyword::Emerge(EmergeCost {
            mana_cost: resolve_keyword_mana_cost(state, object_id, mana_cost),
            sacrifice_filter: sacrifice_filter.clone(),
        }),
        Keyword::WebSlinging(cost) => {
            Keyword::WebSlinging(resolve_keyword_mana_cost(state, object_id, cost))
        }
        Keyword::Plot(cost) => Keyword::Plot(resolve_keyword_mana_cost(state, object_id, cost)),
        Keyword::Offspring(cost) => {
            Keyword::Offspring(resolve_keyword_mana_cost(state, object_id, cost))
        }
        other => other.clone(),
    }
}

/// Convenience: check for Flying.
/// CR 702.9a: A creature with flying can't be blocked except by creatures with flying or reach.
pub fn has_flying(obj: &GameObject) -> bool {
    obj.keywords.contains(&Keyword::Flying)
}

/// Convenience: check for Haste.
/// CR 702.10a: A creature with haste can attack and activate abilities with {T} the turn it enters.
pub fn has_haste(obj: &GameObject) -> bool {
    obj.keywords.contains(&Keyword::Haste)
}

/// Convenience: check for Flash.
pub fn has_flash(obj: &GameObject) -> bool {
    obj.keywords.contains(&Keyword::Flash)
}

/// CR 702.11a: Hexproof — can't be the target of spells or abilities opponents control.
pub fn has_hexproof(obj: &GameObject) -> bool {
    obj.keywords.contains(&Keyword::Hexproof)
}

/// CR 702.18a: Shroud — can't be the target of spells or abilities.
pub fn has_shroud(obj: &GameObject) -> bool {
    obj.keywords.contains(&Keyword::Shroud)
}

/// Convenience: check for Indestructible.
/// CR 702.12a: A permanent with indestructible can't be destroyed.
pub fn has_indestructible(obj: &GameObject) -> bool {
    obj.keywords.contains(&Keyword::Indestructible)
}

/// CR 702.16b: Returns true if target's protection prevents interaction from source.
pub fn protection_prevents_from(
    state: &GameState,
    target: &GameObject,
    source: &GameObject,
) -> bool {
    protection_prevents_from_with_source_name(state, target, Some(source), None)
}

/// CR 702.16b + CR 615.13 (Matt R8-F1): the resolved quality of the FIRST
/// protection ability on `target` that prevents interaction from `source`.
/// First-match-wins: the damage gate claims each event for this ability, and
/// the batch tally keys protection prevention by this quality plus the
/// recipient, so disjoint abilities publish separate applications.
pub fn preventing_protection_quality(
    state: &GameState,
    target: &GameObject,
    source: &GameObject,
    source_name: Option<&str>,
) -> Option<MatchedProtectionQuality> {
    all_preventing_protection_qualities(
        state,
        target,
        ProtectionSourceRef::Live(source),
        source_name,
    )
    .into_iter()
    .next()
}

/// CR 616.1 (Matt R10-F1): EVERY resolved quality whose protection ability
/// on `target` prevents interaction from `source`, in keyword order,
/// deduplicated. Same-quality abilities from different grantors collapse to
/// one entry: the distinction is unobservable (both key the same tally
/// entry), so prompting on it would violate materiality. The single-match
/// fns delegate to this enumeration's head, so one match can never disagree
/// with the count.
pub fn all_preventing_protection_qualities(
    state: &GameState,
    target: &GameObject,
    source: ProtectionSourceRef<'_>,
    source_name: Option<&str>,
) -> Vec<MatchedProtectionQuality> {
    let mut out = Vec::new();
    for kw in &target.keywords {
        if let Keyword::Protection(ref pt) = kw {
            if let Some(quality) = matching_protection_quality(
                state,
                pt,
                ProtectionBearer::Object(target),
                source,
                source_name,
            ) {
                if !out.contains(&quality) {
                    out.push(quality);
                }
            }
        }
    }
    out
}

/// CR 702.16b + CR 702.16e + CR 608.2h: Returns true if target's protection prevents
/// interaction from source. When checking `ProtectionTarget::ChosenCardName`,
/// `source_name` (e.g. from an LKI projection) takes precedence over `source.name`,
/// allowing departed sources (such as dead Clones or ceased tokens) to be matched by
/// their last-known name.
pub fn protection_prevents_from_with_source_name(
    state: &GameState,
    target: &GameObject,
    source: Option<&GameObject>,
    source_name: Option<&str>,
) -> bool {
    protection_prevents_from_source(
        state,
        target,
        source.map_or(ProtectionSourceRef::NameOnly, ProtectionSourceRef::Live),
        source_name,
        None,
    )
}

/// CR 608.2b + CR 702.16b: a departed source checks protection with its
/// characteristics at exit. CR 702.16k checks the controller of the targeting
/// ability when supplied, independently of those characteristics.
pub(crate) fn protection_prevents_from_source(
    state: &GameState,
    target: &GameObject,
    source: ProtectionSourceRef<'_>,
    source_name: Option<&str>,
    stack_ability_controller: Option<PlayerId>,
) -> bool {
    protection_qualities(target).any(|quality| {
        protection_quality_matches(
            state,
            quality,
            ProtectionBearer::Object(target),
            source,
            source_name,
            stack_ability_controller,
        )
    })
}

/// CR 702.16: The bearer a protection quality is evaluated for. Object
/// protection reads the protected permanent's own chosen attributes; player
/// protection has no `GameObject`, so the chosen-attribute arms are inert for
/// it (a player-scoped chosen quality is resolved by the granting static's
/// scan arm before it reaches this matcher).
pub enum ProtectionBearer<'a> {
    Object(&'a GameObject),
    Player { state: &'a GameState, id: PlayerId },
}

/// CR 702.16 + CR 608.2h: the source a protection quality is matched against.
/// `Live` reads the object on the battlefield; `Lki` reads its last-known
/// characteristics after it left (a ceased token still has a name, colors,
/// types, and controller); `NameOnly` carries just the event's latched name
/// when neither exists. Name matching (`ChosenCardName`) evaluates under every
/// variant; characteristic arms fail closed when their input is missing rather
/// than matching a different object.
#[derive(Clone, Copy)]
pub enum ProtectionSourceRef<'a> {
    Live(&'a GameObject),
    Lki(&'a crate::types::game_state::LKISnapshot),
    NameOnly,
}

impl ProtectionSourceRef<'_> {
    pub(crate) fn core_types(&self) -> &[crate::types::card_type::CoreType] {
        match self {
            Self::Live(object) => &object.card_types.core_types,
            Self::Lki(lki) => &lki.card_types,
            Self::NameOnly => &[],
        }
    }

    pub(crate) fn subtypes(&self) -> &[String] {
        match self {
            Self::Live(object) => &object.card_types.subtypes,
            Self::Lki(lki) => &lki.subtypes,
            Self::NameOnly => &[],
        }
    }

    pub(crate) fn with_colors<T>(&self, read: impl FnOnce(&[ManaColor]) -> T) -> T {
        match self {
            // CR 601.2a + CR 709.3a: An announced spell presents its stack
            // characteristics while the engine retains the stored zone for payment.
            Self::Live(object) if object.spell_announcement.is_some() => {
                object.with_effective_colors_in_zone(Zone::Stack, read)
            }
            // CR 709.4b: split-aware combined colors for a live source.
            Self::Live(object) => object.with_effective_colors(read),
            Self::Lki(lki) => read(&lki.colors),
            Self::NameOnly => read(&[]),
        }
    }

    /// CR 205.4: supertypes, live or last-known.
    pub(crate) fn supertypes(&self) -> &[crate::types::card_type::Supertype] {
        match self {
            Self::Live(object) => &object.card_types.supertypes,
            Self::Lki(lki) => &lki.supertypes,
            Self::NameOnly => &[],
        }
    }

    /// CR 702.73a: keywords, live or last-known (a Changeling source off the
    /// battlefield has its creature types only through this keyword).
    pub(crate) fn keywords(&self) -> &[Keyword] {
        match self {
            Self::Live(object) => &object.keywords,
            Self::Lki(lki) => &lki.keywords,
            Self::NameOnly => &[],
        }
    }

    /// CR 202.3d + CR 709.4b: the effective mana value of a live source, or the
    /// captured value of a departed one. `None` when neither is known.
    pub(crate) fn mana_value(&self) -> Option<u32> {
        match self {
            // CR 601.2a + CR 709.3a: Match the spell before and after payment
            // using the same characteristic rules.
            Self::Live(object) if object.spell_announcement.is_some() => {
                Some(object.spell_mana_value())
            }
            Self::Live(object) => Some(object.effective_mana_value()),
            Self::Lki(lki) => Some(lki.mana_value),
            Self::NameOnly => None,
        }
    }

    /// CR 701.54b + CR 701.54e + CR 608.2h: whether the source is a
    /// Ring-bearer — live, its controller's current Ring-bearer; departed,
    /// as it last existed on the battlefield.
    pub(crate) fn is_ring_bearer(&self, state: &GameState) -> bool {
        match self {
            Self::Live(object) => {
                crate::game::effects::ring::ring_bearer_for(state, object.controller)
                    == Some(object.id)
            }
            Self::Lki(lki) => lki.ring_bearer_of.is_some(),
            Self::NameOnly => false,
        }
    }

    /// CR 608.2h: the source's controller — live, or last-known when departed.
    pub(crate) fn controller(&self) -> Option<PlayerId> {
        match self {
            Self::Live(object) => Some(object.controller_or_owner()),
            Self::Lki(lki) => Some(lki.controller),
            Self::NameOnly => None,
        }
    }

    pub(crate) fn live(&self) -> Option<&GameObject> {
        match self {
            Self::Live(object) => Some(object),
            Self::Lki(_) | Self::NameOnly => None,
        }
    }
}

/// CR 400.7 + CR 608.2b + CR 608.2h: characteristics for protection from
/// a source. Read the same incarnation live, or its exact exit record when
/// it has left. Damage events without an incarnation retain their legacy
/// live-first lookup. Equip supplies the incarnation captured at activation.
pub fn protection_source(
    state: &GameState,
    source: Option<ObjectId>,
    incarnation: Option<u64>,
) -> ProtectionSourceRef<'_> {
    let live = source
        .and_then(|id| state.objects.get(&id))
        .filter(|object| incarnation.is_none_or(|n| object.incarnation == n));
    if let Some(object) = live {
        return ProtectionSourceRef::Live(object);
    }
    let lki = match (source, incarnation) {
        (Some(id), Some(n)) => crate::game::filter::exit_lki_for_incarnation(state, id, n),
        (Some(id), None) => state.lki_cache.get(&id),
        (None, _) => None,
    };
    match lki {
        Some(lki) => ProtectionSourceRef::Lki(lki),
        None => ProtectionSourceRef::NameOnly,
    }
}

impl<'a> ProtectionBearer<'a> {
    /// CR 702.16k: the protected side of a "protection from [a player]" quality.
    fn controller(&self) -> PlayerId {
        match self {
            Self::Object(object) => object.controller,
            Self::Player { id, .. } => *id,
        }
    }

    fn is_opponent(&self, player: PlayerId) -> bool {
        match self {
            Self::Object(object) => player != object.controller,
            Self::Player { state, id } => super::players::is_opponent(state, *id, player),
        }
    }

    fn object(&self) -> Option<&'a GameObject> {
        match self {
            Self::Object(object) => Some(object),
            Self::Player { .. } => None,
        }
    }
}

/// Bool matcher sharing the prevention predicate for live-object call
/// sites (targeting, blocking, attaching): no LKI override, so the live
/// source name decides chosen-name matches.
pub fn source_matches_protection_target(
    state: &GameState,
    protection: &ProtectionTarget,
    protected: &GameObject,
    source: &GameObject,
) -> bool {
    protection_quality_matches(
        state,
        protection,
        ProtectionBearer::Object(protected),
        ProtectionSourceRef::Live(source),
        None,
        None,
    )
}

/// CR 702.16: Player-scoped protection quality match. The player-level sibling
/// of [`source_matches_protection_target`]: "you gain protection from [quality]"
/// (Seht's Tiger, Faith's Shield) and "protection from that player" (Eon
/// Frolicker) are read against a source without a protected `GameObject`.
/// Like the object path, this skips construction of the prevention key.
pub fn source_matches_protection_target_for_player(
    state: &GameState,
    protection: &ProtectionTarget,
    player_id: PlayerId,
    source: &GameObject,
) -> bool {
    protection_quality_matches(
        state,
        protection,
        ProtectionBearer::Player {
            state,
            id: player_id,
        },
        ProtectionSourceRef::Live(source),
        None,
        None,
    )
}

pub(crate) fn protection_quality_matches(
    state: &GameState,
    protection: &ProtectionTarget,
    bearer: ProtectionBearer<'_>,
    source: ProtectionSourceRef<'_>,
    source_name: Option<&str>,
    stack_ability_controller: Option<PlayerId>,
) -> bool {
    let name = match source {
        ProtectionSourceRef::Lki(lki) => Some(lki.name.as_str()),
        _ => source_name,
    };
    let controller = stack_ability_controller.or_else(|| source.controller());
    let characteristics = (!matches!(source, ProtectionSourceRef::NameOnly)).then_some(source);
    matching_protection_quality_with_controller(
        state,
        protection,
        bearer,
        characteristics,
        name,
        controller,
    )
    .is_some()
}

/// A successful match can borrow its key inputs; legality only needs to know
/// it matched. Prevention converts it to a stable, serializable key.
pub(crate) enum ProtectionMatch<'a> {
    Key(MatchedProtectionQuality),
    ChosenName(&'a str),
    CardSubtype(&'a str),
    Filter(&'a crate::types::ability::TypedFilter),
}

impl ProtectionMatch<'_> {
    pub(crate) fn prevention_key(self) -> MatchedProtectionQuality {
        match self {
            Self::Key(key) => key,
            Self::ChosenName(name) => {
                MatchedProtectionQuality::ChosenName(fnv1a_64(name.as_bytes()))
            }
            Self::CardSubtype(name) => MatchedProtectionQuality::CardSubtype(
                name.bytes()
                    .map(|byte| byte.to_ascii_lowercase())
                    .fold(FNV1A64_OFFSET, fnv1a_feed),
            ),
            Self::Filter(filter) => MatchedProtectionQuality::Filter(filter_fingerprint(filter)),
        }
    }
}

/// CR 702.16g + CR 615.13 (Matt R8-F1): the resolved quality when
/// `protection` matches `source`, or `None` when it does not. This is the
/// single match authority — the bool matchers above delegate, so a match and
/// its resolution can never disagree. Every arm resolves match-time choices
/// (`ChosenColor`/`ChosenCardType` to the chosen value, `ChosenPlayer` to the
/// chosen player); `FromPlayer` arms resolve relative to the bearer
/// controller (`SpecificPlayer` included); the chosen arms are inert for
/// a player, which carries no chosen attributes.
pub fn matching_protection_quality(
    state: &GameState,
    protection: &ProtectionTarget,
    bearer: ProtectionBearer<'_>,
    source: ProtectionSourceRef<'_>,
    source_name: Option<&str>,
) -> Option<MatchedProtectionQuality> {
    matching_protection_quality_with_controller(
        state,
        protection,
        bearer,
        Some(source),
        source_name,
        source.controller(),
    )
    .map(ProtectionMatch::prevention_key)
}

// CR 702.16k: targeting can supply the stack ability's controller even when
// its source changed controller or no source characteristics are available.
pub(crate) fn matching_protection_quality_with_controller<'a>(
    state: &GameState,
    protection: &'a ProtectionTarget,
    bearer: ProtectionBearer<'a>,
    source: Option<ProtectionSourceRef<'_>>,
    source_name: Option<&str>,
    controller: Option<PlayerId>,
) -> Option<ProtectionMatch<'a>> {
    let protected = bearer.object();
    match protection {
        ProtectionTarget::Color(color) => source?
            .with_colors(|colors| colors.contains(color))
            .then_some(MatchedProtectionQuality::Color(*color)),
        ProtectionTarget::CardType(type_name) => {
            return match_card_type_quality(source?.core_types(), source?.subtypes(), type_name);
        }
        ProtectionTarget::Quality(quality) => {
            source?.with_colors(|colors| matching_colorlessness_quality(colors, quality))
        }
        ProtectionTarget::Multicolored => source?
            .with_colors(|colors| colors.len() > 1)
            .then_some(MatchedProtectionQuality::Multicolored),
        // CR 702.16 + CR 105.4: the chosen color is a property of the protected
        // permanent; players carry no chosen attributes, so this arm is inert
        // for a player bearer.
        ProtectionTarget::ChosenColor => {
            let color = protected?.chosen_color()?;
            source?
                .with_colors(|colors| colors.contains(&color))
                .then_some(MatchedProtectionQuality::Color(color))
        }
        // CR 702.16 + CR 205.2: "Protection from the chosen card
        // type" — resolved from the protected permanent's own chosen card type.
        // This arm only fires for objects that themselves carry the choice
        // (e.g. Serra's Emissary); creatures it grants protection to receive a
        // concrete `Protection(CardType(..))` baked in by the layer applier.
        ProtectionTarget::ChosenCardType => {
            let quality = protected?.chosen_card_type()?.protection_quality_str()?;
            return match_card_type_quality(source?.core_types(), source?.subtypes(), quality);
        }
        // CR 702.16a + CR 201.2: "Protection from the chosen card
        // name" — resolved from the protected permanent's own chosen card name.
        ProtectionTarget::ChosenCardName => {
            let name = protected?.chosen_card_name()?;
            return crate::game::filter::source_has_chosen_name(
                source.as_ref().and_then(ProtectionSourceRef::live),
                source_name,
                name,
            )
            .then_some(ProtectionMatch::ChosenName(name));
        }
        // CR 702.16k: Resolve "the chosen player" from the protected
        // permanent's persisted choice and the controller for this interaction.
        ProtectionTarget::ChosenPlayer => protected
            .and_then(|object| object.chosen_player())
            .filter(|player| controller == Some(*player))
            .map(MatchedProtectionQuality::Player),
        // CR 702.16j: "Protection from everything" — protection from each object
        // regardless of the source's characteristic values.
        ProtectionTarget::Everything => (source.is_some() || controller.is_some())
            .then_some(MatchedProtectionQuality::Everything),
        // CR 702.16a: Filter-based protection — the source matches if it
        // satisfies the whole typed filter. Only a filter every part of which
        // is read from the source itself is evaluated (`TypedFilter::
        // protection_source_read`); a departed source answers from its
        // last-known characteristics (CR 608.2h), and a source with none known
        // fails this arm closed.
        ProtectionTarget::Filter(filter) => {
            let TargetFilter::Typed(typed) = filter else {
                return None;
            };
            return protection_filter_matches(&bearer, &source?, typed)
                .then_some(ProtectionMatch::Filter(typed));
        }
        // CR 702.16k: "Protection from [a player]" — the source matches if it is
        // controlled by the scoped player(s) relative to the protected side,
        // regardless of the source's characteristics. "Each of your opponents"
        // (CR 702.16i) uses the bearer player's team relation (CR 102.3).
        // `SpecificPlayer` is the resolution-time binding of a declared-target
        // anaphor ("protection from that player", CR 608.2c/608.2h). Player
        // references with no static context fail closed, as does a source
        // with no known controller.
        ProtectionTarget::FromPlayer(scope) => {
            let controller = controller?;
            match scope {
                crate::types::ability::ControllerRef::Opponent => bearer
                    .is_opponent(controller)
                    .then_some(MatchedProtectionQuality::FromPlayer(
                        ProtectionPlayerScope::Opponent,
                    )),
                crate::types::ability::ControllerRef::You => (controller == bearer.controller())
                    .then_some(MatchedProtectionQuality::FromPlayer(
                        ProtectionPlayerScope::You,
                    )),
                // CR 608.2c/608.2h: `SpecificPlayer` is the resolution-time binding
                // of a declared-target anaphor ("protection from that player");
                // the source matches when that player controls (or, off the
                // battlefield, owns) it. The resolved scope is relative to the
                // bearer, like the arms above.
                crate::types::ability::ControllerRef::SpecificPlayer { id } => {
                    let scope = if *id == bearer.controller() {
                        ProtectionPlayerScope::You
                    } else {
                        ProtectionPlayerScope::Opponent
                    };
                    (controller == *id).then_some(MatchedProtectionQuality::FromPlayer(scope))
                }
                _ => None,
            }
        }
        // CR 702.16i: a set quality is expanded into concrete Color qualities by
        // resolve_granted_protection before any match; an unexpanded set (a printed
        // keyword, never produced by a card today) resolves to no quality.
        ProtectionTarget::EachColor(_) => None,
        // CR 701.54b + CR 702.16a: the source holds the Ring-bearer designation
        // for some player. The designation lives in game state, not on the
        // object, and follows the Ring as it tempts players (CR 701.54a).
        ProtectionTarget::RingBearers => source?
            .is_ring_bearer(state)
            .then_some(MatchedProtectionQuality::RingBearers),
    }
    .map(ProtectionMatch::Key)
}

/// CR 702.11d: Check if a source matches a `HexproofFilter` ("hexproof from
/// [quality]"). Bearer-independent — it reads only the source — so the object
/// path (`targeting`) and the player path
/// (`static_abilities::player_has_hexproof_from`) share it.
pub fn source_matches_hexproof_filter(
    filter: &crate::types::keywords::HexproofFilter,
    source: &GameObject,
) -> bool {
    source_ref_matches_hexproof_filter(filter, ProtectionSourceRef::Live(source))
}

pub(crate) fn source_ref_matches_hexproof_filter(
    filter: &crate::types::keywords::HexproofFilter,
    source: ProtectionSourceRef<'_>,
) -> bool {
    if matches!(source, ProtectionSourceRef::NameOnly) {
        return false;
    }
    match filter {
        crate::types::keywords::HexproofFilter::Color(color) => {
            source.with_colors(|colors| colors.contains(color))
        }
        crate::types::keywords::HexproofFilter::CardType(type_name) => {
            source_ref_matches_card_type(source, type_name)
        }
        crate::types::keywords::HexproofFilter::Quality(quality) => {
            source.with_colors(|colors| matching_colorlessness_quality(colors, quality).is_some())
        }
        crate::types::keywords::HexproofFilter::ChosenColor => {
            let chosen = match source {
                ProtectionSourceRef::Live(object) => object.chosen_color(),
                ProtectionSourceRef::Lki(lki) => {
                    lki.chosen_attributes
                        .iter()
                        .find_map(|choice| match choice {
                            crate::types::ability::ChosenAttribute::Color(color) => Some(*color),
                            _ => None,
                        })
                }
                ProtectionSourceRef::NameOnly => None,
            };
            chosen.is_some_and(|color| source.with_colors(|colors| colors.contains(&color)))
        }
    }
}

/// CR 702.16i + CR 903.4 + CR 702.124c: The colors a `ProtectionColorSet` stands
/// for, relative to `you` (the controller of the granting effect), in WUBRG order.
pub fn protection_color_set_members(
    state: &GameState,
    set: &ProtectionColorSet,
    you: PlayerId,
) -> Vec<ManaColor> {
    match set {
        // CR 903.4f: with no commander the identity is undefined and the grant
        // does nothing (no colors).
        ProtectionColorSet::OutsideCommanderColorIdentity => {
            crate::game::commander::defined_commander_color_identity(state, you)
                .map(|identity| {
                    ManaColor::ALL
                        .iter()
                        .copied()
                        .filter(|color| !identity.contains(color))
                        .collect()
                })
                .unwrap_or_default()
        }
        // CR 110.1 + CR 702.26b: only existing, phased-in permanents count.
        // CR 109.5 + CR 611.3a: "you" and colors are live, not owner/base values.
        // CR 613.1e + CR 613.1f: layer 5 colors feed the layer 6 grant.
        ProtectionColorSet::AmongPermanentsYouControl => {
            crate::game::effects::mana::distinct_colors(
                state
                    .battlefield
                    .iter()
                    .filter_map(|id| state.objects.get(id))
                    .filter(|obj| is_controlled_color_contributor(obj, you))
                    .flat_map(|obj| obj.color.iter()),
            )
        }
        // CR 608.2h: a referenced object's colors are latched when a resolving
        // effect applies the grant (`effects::effect::snapshot_transient_modifications`).
        // A grant read without that resolution has no referent: no colors.
        ProtectionColorSet::ColorsOf(_) => Vec::new(),
    }
}

/// CR 110.1 + CR 702.26b + CR 109.5: whether `obj` is one of the "permanents
/// you control" whose colors `ProtectionColorSet::AmongPermanentsYouControl`
/// collects. The member census and the layer pass's entrant-escalation probe
/// share this predicate.
pub(crate) fn is_controlled_color_contributor(obj: &GameObject, you: PlayerId) -> bool {
    obj.is_phased_in_permanent() && obj.controller == you
}

/// CR 702.16 + CR 702.16i + CR 109.5: Resolve a protection quality granted by a
/// continuous effect from `source_id` whose "you" is `you` into the concrete
/// qualities it grants. The layer applier bakes the result into `obj.keywords`
/// and records each instance's provenance; attachment legality reads that
/// recorded result rather than resolving grant definitions again.
///
/// CR 702.16i: a set quality ("each color that's not in ...") is shorthand for
/// several separate protection abilities, so the result may hold 0..n entries.
/// Chosen qualities yield 0 (no choice recorded, or a chosen card type with no
/// protection noun) or 1 entries; every concrete
/// quality yields exactly itself.
pub fn resolve_granted_protection(
    state: &GameState,
    quality: &ProtectionTarget,
    source_id: ObjectId,
    you: PlayerId,
) -> Vec<ProtectionTarget> {
    match quality {
        // CR 702.16 + CR 105.4: the color chosen on the granting source.
        ProtectionTarget::ChosenColor => state
            .objects
            .get(&source_id)
            .and_then(|source| source.chosen_color())
            .map(ProtectionTarget::Color)
            .into_iter()
            .collect(),
        // CR 702.16 + CR 205.2: the card type chosen on the granting source.
        ProtectionTarget::ChosenCardType => state
            .objects
            .get(&source_id)
            .and_then(|source| source.chosen_card_type())
            .and_then(|card_type| card_type.protection_quality_str())
            .map(|quality| ProtectionTarget::CardType(quality.to_string()))
            .into_iter()
            .collect(),
        ProtectionTarget::EachColor(set) => protection_color_set_members(state, set, you)
            .into_iter()
            .map(ProtectionTarget::Color)
            .collect(),
        // "The chosen player" and "the chosen card name" stay unresolved: they
        // are read off the protected permanent's own persisted choice, not the
        // granting source.
        ProtectionTarget::Color(_)
        | ProtectionTarget::CardType(_)
        | ProtectionTarget::Quality(_)
        | ProtectionTarget::Multicolored
        | ProtectionTarget::ChosenPlayer
        | ProtectionTarget::ChosenCardName
        | ProtectionTarget::Everything
        | ProtectionTarget::Filter(_)
        | ProtectionTarget::FromPlayer(_)
        | ProtectionTarget::RingBearers => vec![quality.clone()],
    }
}

pub fn source_matches_card_type(source: &GameObject, type_name: &str) -> bool {
    source_ref_matches_card_type(ProtectionSourceRef::Live(source), type_name)
}

pub(crate) fn source_ref_matches_card_type(
    source: ProtectionSourceRef<'_>,
    type_name: &str,
) -> bool {
    match_card_type_quality(source.core_types(), source.subtypes(), type_name).is_some()
}

/// CR 702.16g + CR 615.13 (Matt R8-F1): resolve the card-type quality
/// `type_name` against a source's core types and subtypes, live or last-known.
/// Core-type spellings resolve to the matched
/// [`CoreType`](crate::types::card_type::CoreType) (case/plural folded); the
/// creature-subtype fallback resolves to an FNV-1a fingerprint of the
/// lowercased spelling, so spelling variants split rather than merge. The bool
/// matcher above delegates, so the table below is the one authority.
pub fn matching_card_type_quality(
    core_types: &[crate::types::card_type::CoreType],
    subtypes: &[String],
    type_name: &str,
) -> Option<MatchedProtectionQuality> {
    match_card_type_quality(core_types, subtypes, type_name).map(ProtectionMatch::prevention_key)
}

fn match_card_type_quality<'a>(
    core_types: &[crate::types::card_type::CoreType],
    subtypes: &[String],
    type_name: &'a str,
) -> Option<ProtectionMatch<'a>> {
    use crate::types::card_type::CoreType;

    for (core_type, singular, plural) in [
        (CoreType::Artifact, "artifact", "artifacts"),
        (CoreType::Creature, "creature", "creatures"),
        (CoreType::Enchantment, "enchantment", "enchantments"),
        (CoreType::Instant, "instant", "instants"),
        (CoreType::Sorcery, "sorcery", "sorceries"),
        (CoreType::Planeswalker, "planeswalker", "planeswalkers"),
        (CoreType::Land, "land", "lands"),
    ] {
        if type_name.eq_ignore_ascii_case(singular) || type_name.eq_ignore_ascii_case(plural) {
            return core_types
                .contains(&core_type)
                .then_some(ProtectionMatch::Key(MatchedProtectionQuality::CardType(
                    core_type,
                )));
        }
    }

    // CR 702.16a + CR 205.3m: "protection from [creature subtype]" —
    // sources like "assassins" or "elves" are stored as CardType by the
    // parser but must match via the creature-subtype list.
    if subtypes.is_empty() {
        return None;
    }
    let (canonical, consumed) = parse_subtype_borrowed(type_name)?;
    (consumed == type_name.len()
        && subtypes
            .iter()
            .any(|subtype| subtype.eq_ignore_ascii_case(canonical)))
    .then_some(ProtectionMatch::CardSubtype(type_name))
}

pub fn source_matches_quality(source: &GameObject, quality: &str) -> bool {
    source.with_effective_colors(|colors| matching_colorlessness_quality(colors, quality).is_some())
}

/// CR 702.16g + CR 615.13 (Matt R8-F1): resolve the color-count quality
/// `quality` against a source's colors, live or last-known. Only the three
/// spellings below can resolve — anything else fails the match, so it never
/// reaches a key. The bool matcher above delegates, so this match is the one
/// authority.
pub fn matching_colorlessness_quality(
    colors: &[crate::types::mana::ManaColor],
    quality: &str,
) -> Option<MatchedProtectionQuality> {
    // CR 709.4b: callers pass combined colors off the stack for a split
    // source; no-op for single-face and on-stack sources.
    let color_count = colors.len();
    match quality {
        // CR 105.2c: An object with no colors is colorless. Uses the split-aware
        // combined color count so an off-stack split card is classified by both
        // halves (CR 709.4b).
        "colorless" => (color_count == 0).then_some(MatchedProtectionQuality::Colorlessness(
            ProtectionColorlessness::Colorless,
        )),
        "monocolored" => (color_count == 1).then_some(MatchedProtectionQuality::Colorlessness(
            ProtectionColorlessness::Monocolored,
        )),
        "multicolored" => (color_count > 1).then_some(MatchedProtectionQuality::Colorlessness(
            ProtectionColorlessness::Multicolored,
        )),
        _ => None,
    }
}

/// FNV-1a 64 constants for protection-quality fingerprints. Explicit — keys
/// serialize into pause records, so the hash must be build-stable, never a
/// hasher with random state.
const FNV1A64_OFFSET: u64 = 0xcbf29ce484222325;
const FNV1A64_PRIME: u64 = 0x100000001b3;

fn fnv1a_feed(hash: u64, byte: u8) -> u64 {
    (hash ^ u64::from(byte)).wrapping_mul(FNV1A64_PRIME)
}

pub(crate) fn fnv1a_64(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(FNV1A64_OFFSET, |hash, byte| fnv1a_feed(hash, *byte))
}

/// CR 702.16a + CR 608.2h: A typed quality is a conjunction of parts read
/// from the source, not the ability controller or other objects.
fn protection_filter_matches(
    bearer: &ProtectionBearer<'_>,
    source: &ProtectionSourceRef<'_>,
    filter: &crate::types::ability::TypedFilter,
) -> bool {
    use crate::types::ability::{FilterProp, ProtectionSourceRead, QuantityExpr};

    // A source without known characteristics cannot satisfy a negated
    // type or property either.
    if matches!(source, ProtectionSourceRef::NameOnly)
        || filter.protection_source_read() != ProtectionSourceRead::SourceIntrinsic
    {
        return false;
    }
    // Only `You` is source-intrinsic; the grader rejects every other
    // controller axis. CR 108.4a: an uncontrolled card uses its owner.
    if filter.controller.is_some() && source.controller() != Some(bearer.controller()) {
        return false;
    }
    filter
        .type_filters
        .iter()
        .all(|part| protection_type_filter_matches(part, source))
        && filter.properties.iter().all(|prop| match prop {
            FilterProp::Cmc {
                comparator,
                value: QuantityExpr::Fixed { value: threshold },
            } => source
                .mana_value()
                .is_some_and(|value| comparator.evaluate(value as i32, *threshold)),
            _ => protection_prop_matches(prop, source),
        })
}

/// CR 615.13: Fingerprint an already matched filter for the prevention tally.
/// Retain the existing serialized bytes for non-MV parts and the legacy
/// comparator/threshold encoding for mana-value comparisons.
fn filter_fingerprint(filter: &crate::types::ability::TypedFilter) -> u64 {
    use crate::types::ability::{Comparator, FilterProp, QuantityExpr};

    let mut hash = FNV1A64_OFFSET;
    if filter.controller.is_some() {
        hash = fnv1a_feed(hash, 0xC0);
    }
    for type_filter in &filter.type_filters {
        hash = fnv1a_feed_serialized(hash, type_filter);
    }
    for prop in &filter.properties {
        if let FilterProp::Cmc {
            comparator,
            value: QuantityExpr::Fixed { value: threshold },
        } = prop
        {
            let discriminant = match comparator {
                Comparator::GT => 0u8,
                Comparator::LT => 1,
                Comparator::GE => 2,
                Comparator::LE => 3,
                Comparator::EQ => 4,
                Comparator::NE => 5,
            };
            hash = fnv1a_feed(hash, discriminant);
            for byte in threshold.to_le_bytes() {
                hash = fnv1a_feed(hash, byte);
            }
        } else {
            hash = fnv1a_feed_serialized(hash, prop);
        }
    }
    hash
}

/// Hash the JSON stream directly, without allocating a serialization buffer.
fn fnv1a_feed_serialized<T: serde::Serialize>(hash: u64, part: &T) -> u64 {
    struct FingerprintWriter(u64);

    impl std::io::Write for FingerprintWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = bytes.iter().copied().fold(self.0, fnv1a_feed);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut writer = FingerprintWriter(hash);
    serde_json::to_writer(&mut writer, part).expect("source-intrinsic protection parts serialize");
    writer.0
}

/// CR 205.2 + CR 205.3: one `TypeFilter` leaf read from the protection source's
/// core types and subtypes. The type-line counterpart of
/// `matching_card_type_quality`; `TypeFilter::Card` and `Any` are graded
/// `Unsupported` before this runs and fail closed here.
fn protection_type_filter_matches(
    filter: &crate::types::ability::TypeFilter,
    source: &ProtectionSourceRef<'_>,
) -> bool {
    use crate::types::ability::TypeFilter;
    use crate::types::card_type::CoreType;

    let core_types = source.core_types();
    match filter {
        TypeFilter::Creature => core_types.contains(&CoreType::Creature),
        TypeFilter::Land => core_types.contains(&CoreType::Land),
        TypeFilter::Artifact => core_types.contains(&CoreType::Artifact),
        TypeFilter::Enchantment => core_types.contains(&CoreType::Enchantment),
        TypeFilter::Instant => core_types.contains(&CoreType::Instant),
        TypeFilter::Sorcery => core_types.contains(&CoreType::Sorcery),
        TypeFilter::Planeswalker => core_types.contains(&CoreType::Planeswalker),
        TypeFilter::Battle => core_types.contains(&CoreType::Battle),
        TypeFilter::Kindred => core_types.contains(&CoreType::Kindred),
        // CR 110.1: a permanent is a card or token on the battlefield, and
        // CR 110.4c: it stays one after it loses every permanent type
        // (CR 110.4 names the six). A last-known snapshot records no zone, so
        // it counts when it had a permanent type; a name-only source has no
        // characteristics and fails closed.
        TypeFilter::Permanent => match source {
            ProtectionSourceRef::Live(object) => object.zone == Zone::Battlefield,
            ProtectionSourceRef::Lki(_) => core_types.iter().any(|core| core.is_permanent_type()),
            ProtectionSourceRef::NameOnly => false,
        },
        TypeFilter::Non(inner) => !protection_type_filter_matches(inner, source),
        TypeFilter::Subtype(name) => {
            source
                .subtypes()
                .iter()
                .any(|subtype| subtype.eq_ignore_ascii_case(name))
                // CR 702.73a + CR 205.3m: a Changeling has every creature
                // type. The layer pass writes them to a permanent's subtypes
                // only on the battlefield, so a Changeling spell or a card in
                // another zone has them only through its keyword. This read is
                // the same keyword-plus-creature-subtype gate as
                // `filter::subtype_matches_with_changeling`, but over the
                // parser's static subtype vocabulary: that helper needs the
                // game state's runtime `all_creature_types` catalog, which the
                // stateless protection matcher (and a last-known source) does
                // not carry. The typed lowering no longer emits a subtype
                // quality from Oracle text; filters built directly reach this
                // arm, and `is_canonical_subtype` still vets the name through
                // `protection_source_read`, as `matching_card_type_quality`
                // reads subtypes through `parse_subtype`.
                //
                // A battlefield source's subtypes are already the layered ones
                // (CR 613.3), including a type replacement that removed the
                // Changeling's types, so the keyword is not read there. A
                // last-known source carries the subtypes it had at exit (also
                // layered), so it is not read through the keyword either.
                || (matches!(source, ProtectionSourceRef::Live(object) if object.zone != Zone::Battlefield)
                    && source
                    .keywords()
                    .iter()
                    .any(|keyword| matches!(keyword, Keyword::Changeling))
                    && crate::types::text_grammar::is_creature_subtype(name))
        }
        TypeFilter::AnyOf(filters) => filters
            .iter()
            .any(|inner| protection_type_filter_matches(inner, source)),
        TypeFilter::Card | TypeFilter::Any | TypeFilter::Scheme => false,
    }
}

/// CR 205.4 + CR 105: one non-mana-value `FilterProp` read from the protection
/// source. Anything `TypedFilter::protection_source_read` grades `Unsupported`
/// fails closed here; the list is exhaustive so a new `FilterProp` must be
/// classified in both places.
fn protection_prop_matches(
    prop: &crate::types::ability::FilterProp,
    source: &ProtectionSourceRef<'_>,
) -> bool {
    use crate::types::ability::FilterProp;

    match prop {
        FilterProp::HasSupertype { value } => source.supertypes().contains(value),
        FilterProp::NotSupertype { value } => !source.supertypes().contains(value),
        FilterProp::HasColor { color } => source.with_colors(|colors| colors.contains(color)),
        FilterProp::NotColor { color } => source.with_colors(|colors| !colors.contains(color)),
        FilterProp::ColorCount { comparator, count } => {
            source.with_colors(|colors| comparator.evaluate(colors.len() as i32, i32::from(*count)))
        }
        FilterProp::AnyOf { props } => props
            .iter()
            .any(|inner| protection_prop_matches(inner, source)),
        FilterProp::Not { prop } => !protection_prop_matches(prop, source),
        FilterProp::Cmc { .. }
        | FilterProp::CardTypeCount { .. }
        | FilterProp::Token
        | FilterProp::NonToken
        | FilterProp::RepresentedByCard
        | FilterProp::ControllerChoseLabel { .. }
        | FilterProp::TopmostInGraveyard { .. }
        | FilterProp::ControllerMatches { .. }
        | FilterProp::WasPlayed
        | FilterProp::CastFromZone { .. }
        | FilterProp::CastThisTurn { .. }
        | FilterProp::Attacking { .. }
        | FilterProp::Blocking
        | FilterProp::BlockingSource
        | FilterProp::CombatRelation { .. }
        | FilterProp::BlockStatus { .. }
        | FilterProp::AttackingAlone
        | FilterProp::BlockingAlone
        | FilterProp::Tapped
        | FilterProp::Untapped
        | FilterProp::IsSaddled
        | FilterProp::SaddledSource
        | FilterProp::CrewedThisTurn { .. }
        | FilterProp::ConvokedSource
        | FilterProp::ProtectorMatches { .. }
        | FilterProp::HasHasteOrControlledSinceTurnBegan
        | FilterProp::WithKeyword { .. }
        | FilterProp::HasKeywordKind { .. }
        | FilterProp::WithoutKeyword { .. }
        | FilterProp::WithoutKeywordKind { .. }
        | FilterProp::CanEnchant { .. }
        | FilterProp::Counters { .. }
        | FilterProp::ManaValueParity { .. }
        | FilterProp::ManaCostIn { .. }
        | FilterProp::InZone { .. }
        | FilterProp::Owned { .. }
        | FilterProp::Foretold
        | FilterProp::HasAdventure
        | FilterProp::EnchantedBy
        | FilterProp::EquippedBy
        | FilterProp::AttachedTo { .. }
        | FilterProp::HasAttachment { .. }
        | FilterProp::HasAnyAttachmentOf { .. }
        | FilterProp::Another
        | FilterProp::OtherThanEarlierTargets
        | FilterProp::Unpaired
        | FilterProp::OtherThanTriggerObject
        | FilterProp::PtComparison { .. }
        | FilterProp::PowerGTSource
        | FilterProp::ManaSymbolCount { .. }
        | FilterProp::IsChosenCreatureType { .. }
        | FilterProp::MostPrevalentCreatureTypeIn { .. }
        | FilterProp::IsChosenColor { .. }
        | FilterProp::IsChosenCardType
        | FilterProp::MatchesLastChosenCardPredicate
        | FilterProp::HasSingleTarget
        | FilterProp::Modal
        | FilterProp::PrepareSpell
        | FilterProp::Suspected
        | FilterProp::Renowned
        | FilterProp::Goaded
        | FilterProp::Prepared
        | FilterProp::ToughnessGTPower
        | FilterProp::PowerExceedsBase
        | FilterProp::InTrackedSet { .. }
        | FilterProp::Modified
        | FilterProp::Historic
        | FilterProp::NotHistoric
        | FilterProp::DifferentNameFrom { .. }
        | FilterProp::DistinctFrom { .. }
        | FilterProp::InAnyZone { .. }
        | FilterProp::SharesQuality { .. }
        | FilterProp::WasDealtDamageThisTurn
        | FilterProp::DealtDamageThisTurn { .. }
        | FilterProp::EnteredThisTurn
        | FilterProp::ControlledContinuouslySinceTurnBegan
        | FilterProp::ZoneChangedThisTurn { .. }
        | FilterProp::AttackedThisTurn { .. }
        | FilterProp::BlockedThisTurn
        | FilterProp::FoughtThisTurn
        | FilterProp::HadToAttackThisCombat
        | FilterProp::AttackedOrBlockedThisTurn
        | FilterProp::CountersPutOnThisTurn { .. }
        | FilterProp::FaceDown
        | FilterProp::Transformed
        | FilterProp::TargetsOnly { .. }
        | FilterProp::CastWithManaFrom { .. }
        | FilterProp::Targets { .. }
        | FilterProp::CouldBeTargetedByTriggeringSpell
        | FilterProp::HasXInManaCost
        | FilterProp::HasXInActivationCost
        | FilterProp::WasKicked
        | FilterProp::HasManaAbility
        | FilterProp::HasNoAbilities
        | FilterProp::Named { .. }
        | FilterProp::SameName
        | FilterProp::SameNameAsParentTarget
        | FilterProp::SameNameAsExiledBySource
        | FilterProp::NameMatchesAnyPermanent { .. }
        | FilterProp::IsCommander
        | FilterProp::SharesCreatureTypeWithCommander
        | FilterProp::Other { .. } => false,
    }
}

/// Batch parse keyword strings into typed Keyword values.
/// Used when creating GameObjects from parsed card data.
pub fn parse_keywords(keyword_strings: &[String]) -> Vec<Keyword> {
    keyword_strings
        .iter()
        .map(|s| Keyword::from_str(s).unwrap())
        .collect()
}

/// CR 702.49: Check if the current phase allows activation of a Ninjutsu-family variant.
///
/// CR 702.190a: Sneak is intentionally absent from `NinjutsuVariant` — it is a
/// cast alt-cost handled in `casting::handle_cast_spell_as_sneak`, not an
/// activated ability — so it cannot reach this function.
pub fn ninjutsu_timing_ok(phase: &Phase, variant: &NinjutsuVariant) -> bool {
    match variant {
        // CR 702.49a/d: Ninjutsu/CommanderNinjutsu can be activated during declare blockers step or later
        NinjutsuVariant::Ninjutsu | NinjutsuVariant::CommanderNinjutsu => {
            matches!(phase, Phase::DeclareBlockers | Phase::CombatDamage)
        }
    }
}

/// CR 702.49: Return the creatures that can be returned for this variant.
/// - Ninjutsu/CommanderNinjutsu: unblocked attackers controlled by `player`
pub fn returnable_creatures_for_variant(
    state: &GameState,
    player: PlayerId,
    variant: &NinjutsuVariant,
) -> Vec<ObjectId> {
    match variant {
        NinjutsuVariant::Ninjutsu | NinjutsuVariant::CommanderNinjutsu => {
            super::combat::unblocked_attackers(state)
                .into_iter()
                .filter(|&id| {
                    state
                        .objects
                        .get(&id)
                        .is_some_and(|o| o.controller == player)
                })
                .collect()
        }
    }
}

/// CR 702.49: Marker activated ability synthesized from a Ninjutsu-family keyword.
/// Real activation must use `GameAction::ActivateNinjutsu` — the marker's
/// `AbilityCost::NinjutsuFamily` arm is a no-op in `pay_ability_cost`, so routing
/// through `GameAction::ActivateAbility` would stack the ability without paying mana.
pub fn is_ninjutsu_family_marker_ability(ability: &AbilityDefinition) -> bool {
    if matches!(
        ability.effect.as_ref(),
        Effect::RuntimeHandled {
            handler: RuntimeHandler::NinjutsuFamily
        }
    ) {
        return true;
    }
    ability
        .cost
        .as_ref()
        .is_some_and(|cost| matches!(cost, AbilityCost::NinjutsuFamily { .. }))
}

/// CR 702.49a-c: Resolve Ninjutsu-family activation.
///
/// Validates the activation, returns the specified creature to its owner's hand,
/// and puts the Ninjutsu creature onto the battlefield tapped and attacking the
/// same player/planeswalker as the returned creature.
///
/// CR 702.49c: The creature is never "declared as an attacker" so it
/// does not fire "whenever ~ attacks" triggers.
pub fn activate_ninjutsu(
    state: &mut GameState,
    player: PlayerId,
    ninjutsu_obj_id: ObjectId,
    creature_to_return: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<(), String> {
    // CR 702.61a + CR 702.61b: while a spell with split second is on the stack, players can't
    // activate abilities that aren't mana abilities. CR 702.49a: ninjutsu (and every
    // ninjutsu-family variant routed here) is an activated ability that isn't a mana ability.
    // CR 602.5: time-scoped `CantActivateDuring` statics prohibit it too.
    match super::casting::non_mana_keyword_activation_block_reason(
        state,
        player,
        ninjutsu_obj_id,
        stack_has_split_second(state),
    ) {
        None => {}
        Some(super::casting::NonManaKeywordActivationBlock::SplitSecond) => {
            return Err(
                "Can't activate a Ninjutsu-family ability while a spell with split second is on the stack"
                    .to_string(),
            );
        }
        Some(super::casting::NonManaKeywordActivationBlock::CantActivateDuring) => {
            return Err(
                "Activated abilities can't be activated at this time (CR 602.5 + CR 702.49a)"
                    .to_string(),
            );
        }
        // CR 702.26b + CR 702.49a: a phased-out permanent is on the battlefield, where
        // ninjutsu doesn't function.
        Some(super::casting::NonManaKeywordActivationBlock::PhasedOut) => {
            return Err("Ninjutsu-family card not in hand or command zone".to_string());
        }
    }
    // CR 903.8: Commander tax applies to casting, not to ninjutsu activation.
    let p = &state.players[player.0 as usize];
    if !p.hand.contains(&ninjutsu_obj_id) && !state.command_zone.contains(&ninjutsu_obj_id) {
        return Err("Ninjutsu-family card not in hand or command zone".to_string());
    }

    // Determine which variant from the card's keywords
    let ninjutsu_obj = state
        .objects
        .get(&ninjutsu_obj_id)
        .ok_or("Ninjutsu-family card object not found")?;
    if ninjutsu_obj.owner != player {
        return Err("You don't own that Ninjutsu-family card".to_string());
    }
    let variant = ninjutsu_family_variant(ninjutsu_obj)
        .ok_or("Card does not have a Ninjutsu-family keyword")?;
    if ninjutsu_obj.zone == Zone::Command && !matches!(variant, NinjutsuVariant::CommanderNinjutsu)
    {
        return Err("Only commander ninjutsu can be activated from the command zone".to_string());
    }

    // CR 702.49a/d: Extract the activation cost (validated after all other checks, paid before mutations)
    let mana_cost =
        ninjutsu_family_cost(ninjutsu_obj).ok_or("Ninjutsu-family card has no mana cost")?;

    // Validate timing
    if !ninjutsu_timing_ok(&state.phase, &variant) {
        return Err(format!(
            "{variant:?} can only be activated during the declare blockers step"
        ));
    }

    // Validate: must be in combat
    let combat = state.combat.as_ref().ok_or("No active combat")?;

    // Validate the creature to return based on variant (CR 702.190a: Sneak is
    // intentionally absent from `NinjutsuVariant`, so this match is exhaustive
    // without any guard against the cast-only path).
    let (defending_player, attack_target) = match variant {
        NinjutsuVariant::Ninjutsu | NinjutsuVariant::CommanderNinjutsu => {
            // Must be an unblocked attacker
            let attacker_info = combat
                .attackers
                .iter()
                .find(|a| a.object_id == creature_to_return)
                .ok_or("Specified creature is not an attacker")?
                .clone();

            // CR 702.49a: ninjutsu returns an UNBLOCKED attacking creature.
            // CR 509.1h: "blocked" is the attacker's `blocked` flag — a creature
            // made blocked by an effect (with no blocker assignments) is blocked
            // and thus ineligible, and one stays blocked even if its blockers are
            // gone. Reading the flag (not `blocker_assignments`) closes both gaps.
            if attacker_info.blocked {
                return Err("Attacker is blocked".to_string());
            }

            (attacker_info.defending_player, attacker_info.attack_target)
        }
    };

    // Validate: creature controlled by player and still on the battlefield.
    // CR 506.4 + CR 702.49a: A creature that died or left combat before the
    // declare blockers step cannot be returned by Ninjutsu.
    let creature_obj = state
        .objects
        .get(&creature_to_return)
        .ok_or("Creature not found")?;
    if creature_obj.controller != player {
        return Err("You don't control that creature".to_string());
    }
    if !super::combat::is_attacker_in_play(state, creature_to_return) {
        return Err("Attacker is no longer on the battlefield".to_string());
    }

    // CR 601.2f: Apply ability cost reduction from statics like Silver-Fur Master
    // CR 601.2f: All ninjutsu-family variants share the "ninjutsu" keyword for cost reduction.
    let effective_cost = apply_ability_cost_reduction(state, player, "ninjutsu", mana_cost);

    // CR 702.49a/d: Pay the ninjutsu-family mana cost (after all validation, before mutations)
    match super::casting::pay_ability_cost_for_activation(
        state,
        player,
        ninjutsu_obj_id,
        &AbilityCost::Mana {
            cost: effective_cost,
        },
        None,
        // CR 702.49a: this seam pays only the ninjutsu mana cost; no counter leg can join it.
        &mut None,
        events,
    )
    .map_err(|e| e.to_string())?
    {
        super::casting::PaymentOutcome::Paid => {}
        super::casting::PaymentOutcome::Paused { .. }
        | super::casting::PaymentOutcome::Failed { .. } => {
            return Err("ninjutsu mana payment unexpectedly paused".to_string());
        }
    }

    // 1. Return creature to owner's hand
    // CR 702.49a + CR 614.6: ninjutsu returns the unblocked attacker to its
    // owner's hand. This return is part of the ninjutsu activation COST (CR
    // 702.49a: "Return an unblocked attacking creature you control to its owner's
    // hand" is one of the ability's costs), so the move is attributed via
    // `ZoneMoveRequest::cost`, not `effect`.
    //
    // Route through the zone-change pipeline so a board-wide `Moved` "would leave
    // the battlefield → ... instead" redirect is consulted. No DESTINATION-GATED
    // (`destination_zone(Hand)`) Moved replacement exists in the current pool, but
    // a `destination_zone: None` wildcard CAN match this battlefield→hand move:
    // notably unearth (CR 702.84a, `database/unearth.rs`) installs a SelfRef
    // "if it would leave the battlefield, exile it instead" redirect, so an
    // unearthed attacker returned by ninjutsu is now correctly redirected to EXILE
    // instead of hand (the raw mover this replaced silently violated CR 702.84a).
    // The consult also future-proofs the site per the single-entry principle.
    // Attributed to the ninja entering the battlefield. Hand destination has no
    // counters, so a Hand-landing delivery cannot pause; a redirect to a
    // non-pausing zone (exile) is likewise `Done`. Assert `Done` rather than
    // discarding the result so a future reachable pause trips tests instead of
    // silently executing past a parked prompt.
    let return_result = zone_pipeline::move_object(
        state,
        ZoneMoveRequest::cost(creature_to_return, Zone::Hand, ninjutsu_obj_id),
        events,
    );
    debug_assert!(
        matches!(return_result, zone_pipeline::ZoneMoveResult::Done),
        "ninjutsu return must not pause (Hand has no counters; redirects land in non-pausing zones today)"
    );

    // Remove the returned creature from combat state if it was an attacker
    if let Some(combat) = state.combat.as_mut() {
        combat
            .attackers
            .retain(|a| a.object_id != creature_to_return);
        combat.blocker_assignments.remove(&creature_to_return);
    }

    // 2. Move Ninjutsu-family card from hand/command zone to battlefield.
    //
    // CR 614.1c: route the entry through the zone-change pipeline so the
    // delivery tail applies enters-with-counters statics ("creatures you
    // control enter with an additional +1/+1 counter" — Hardened Scales /
    // Conclave Mentor class) to the entering ninja; the raw `move_to_zone`
    // skipped that tail, so the ninja entered without them. CR 400.7 attributes
    // the entry to the ninja itself (the pre-pipeline raw move recorded no
    // source; the cast-variant tag below records the ninjutsu provenance).
    //
    // CR 616.1: a battlefield-entry pause IS reachable here — two co-played
    // external enter tap-state `Moved` effects writing in *opposite* directions
    // (one enters tapped, one enters untapped — the Frozen Aether + Spelunking
    // class) are last-applied-wins, a material CR 616.1e/f collision that
    // surfaces an ordering prompt (same-direction writes commute, no prompt —
    // see replacement.rs `CommuteClass::EnterTapped`/`EnterUntapped`) (see
    // `paused_ninjutsu_entry_resumes_with_combat_placement_and_tag`). On the
    // pause, the post-entry ninjutsu work (cast-variant tag + CR 702.49c combat
    // placement + CR 702.49a trigger event) is deferred onto a
    // `BatchCompletion::NinjutsuPlacement` so the replacement-choice resume
    // runs it exactly once after the entry delivers — the old bail skipped it,
    // leaving the resumed ninja untagged and non-attacking.
    let ninjutsu_placement = crate::types::game_state::BatchCompletion::NinjutsuPlacement {
        player,
        ninjutsu_obj_id,
        cast_variant: variant.into(),
        defending_player,
        attack_target,
    };
    match super::zone_pipeline::move_object(
        state,
        super::zone_pipeline::ZoneMoveRequest::effect(
            ninjutsu_obj_id,
            Zone::Battlefield,
            ninjutsu_obj_id,
        ),
        events,
    ) {
        super::zone_pipeline::ZoneMoveResult::Done => {
            // CR 707.9: `move_object` can return `Done` while the delivery tail
            // already surfaced `CopyTargetChoice` (enter-as-copy). Defer combat
            // placement until the copy target resolves — same contract as the
            // `NeedsChoice` arms below.
            if ninjutsu_entry_paused_on_mid_entry_choice(state) {
                super::zone_pipeline::defer_completion_on_pause(state, ninjutsu_placement);
                return Ok(());
            }
        }
        super::zone_pipeline::ZoneMoveResult::NeedsChoice(_)
        | super::zone_pipeline::ZoneMoveResult::NeedsAuraAttachmentChoice => {
            super::zone_pipeline::defer_completion_on_pause(state, ninjutsu_placement);
            return Ok(());
        }
    }

    finish_ninjutsu_entry(
        state,
        player,
        ninjutsu_obj_id,
        variant.into(),
        defending_player,
        attack_target,
        events,
    );

    Ok(())
}

/// CR 614.12a + CR 707.9: True when the ninja's battlefield entry paused on an
/// interactive mid-entry choice and post-entry ninjutsu work must wait.
fn ninjutsu_entry_paused_on_mid_entry_choice(state: &GameState) -> bool {
    matches!(
        state.waiting_for,
        WaitingFor::CopyTargetChoice { .. }
            | WaitingFor::ReplacementChoice { .. }
            | WaitingFor::EffectZoneChoice { .. }
            | WaitingFor::ReturnAsAuraTarget { .. }
            | WaitingFor::ChooseOneOfBranch { .. }
            | WaitingFor::NamedChoice { .. }
    )
}

/// CR 702.49 + CR 702.49a + CR 702.49c: Post-entry ninjutsu work, run exactly
/// once after the ninja's battlefield entry delivers — inline on the
/// synchronous path, or from `BatchCompletion::NinjutsuPlacement` when the
/// entry parked on a CR 616.1 replacement-ordering choice and resumed.
pub(crate) fn finish_ninjutsu_entry(
    state: &mut GameState,
    player: PlayerId,
    ninjutsu_obj_id: ObjectId,
    cast_variant: CastVariantPaid,
    defending_player: PlayerId,
    attack_target: AttackTarget,
    events: &mut Vec<GameEvent>,
) {
    // Arrival gate (twin of `finish_attraction_open`'s CR 701.51c gate): the
    // cast-variant tag and the CR 702.49c combat placement are battlefield
    // semantics — `ZoneMoveResult::Done` also covers prevented/redirected
    // deliveries, so running them unconditionally would tag a non-battlefield
    // object and place it into `combat.attackers`. Unreachable today (no
    // supported `Moved` redirect targets a battlefield entry's destination
    // away from the battlefield), but the gate keeps the helper correct by
    // construction rather than by census.
    if state
        .objects
        .get(&ninjutsu_obj_id)
        .is_some_and(|obj| obj.zone == Zone::Battlefield)
    {
        // CR 702.49: Track which alt-cost variant was paid this turn on the
        // cast-variant-paid tag (placement + tapped + summoning sickness is
        // delegated to the shared helper).
        crate::game::engine_replacement::stamp_cast_variant_paid(
            state,
            ninjutsu_obj_id,
            cast_variant,
        );

        // CR 702.49c: Place onto combat.attackers alongside the returned creature's
        // defender WITHOUT firing AttackersDeclared (no "whenever ~ attacks" triggers).
        super::combat::place_attacking_alongside(
            state,
            ninjutsu_obj_id,
            defending_player,
            attack_target,
            events,
        );
    }

    // CR 702.49a: Emit event for "whenever you activate a ninjutsu ability"
    // triggers. Deliberately OUTSIDE the arrival gate, unlike the Attraction
    // twin's `AttractionOpened`: CR 701.51c explicitly suppresses the "opens an
    // Attraction" trigger when the entry is prevented/replaced, but ninjutsu's
    // activation event occurred when the ability was activated (cost paid,
    // attacker returned) — a redirected entry does not un-activate it.
    events.push(GameEvent::NinjutsuActivated {
        player_id: player,
        source_id: ninjutsu_obj_id,
    });

    crate::game::layers::mark_layers_full(state);
}

/// Detect which activated-family `NinjutsuVariant` a game object has, if any.
/// CR 702.190a: Sneak is a cast alt-cost handled in
/// `casting::handle_cast_spell_as_sneak`, so it does not appear in
/// `NinjutsuVariant` and is not matched here.
fn ninjutsu_family_variant(obj: &GameObject) -> Option<NinjutsuVariant> {
    for kw in &obj.keywords {
        match kw {
            Keyword::Ninjutsu(_) => return Some(NinjutsuVariant::Ninjutsu),
            Keyword::CommanderNinjutsu(_) => return Some(NinjutsuVariant::CommanderNinjutsu),
            _ => {}
        }
    }
    None
}

/// CR 702.49b: Extract the mana cost for a ninjutsu-family (activated)
/// keyword on this object. Excludes Sneak and Web-slinging because they are
/// cast alternative costs, not activated abilities.
fn ninjutsu_family_cost(obj: &GameObject) -> Option<ManaCost> {
    for kw in &obj.keywords {
        match kw {
            Keyword::Ninjutsu(c) | Keyword::CommanderNinjutsu(c) => return Some(c.clone()),
            _ => {}
        }
    }
    None
}

/// CR 601.2f: Scan battlefield for ReduceAbilityCost statics that reduce the cost
/// of a specific ability type, and apply the reduction to the given mana cost.
/// `ability_keyword` is the lowered keyword name to match (e.g., "ninjutsu", "equip").
fn apply_ability_cost_reduction(
    state: &GameState,
    player: PlayerId,
    ability_keyword: &str,
    mut cost: ManaCost,
) -> ManaCost {
    // CR 702.26b + CR 604.1: Functioning gate owned by `battlefield_active_statics`.
    for (bf_obj, static_def) in
        crate::game::functioning_abilities::battlefield_active_statics(state)
    {
        if bf_obj.controller != player {
            continue;
        }
        if let StaticMode::ReduceAbilityCost {
            ref mode,
            ref keyword,
            amount,
            ref dynamic_count,
            ..
        } = static_def.mode
        {
            // CR 118.7: This ninjutsu-cost path only subtracts. A directional
            // static in the `Raise` direction keyed on the same keyword must not
            // reach the subtraction below — skip it (cost increases on ninjutsu
            // are not modeled here; this path is reduction-only by construction).
            if !matches!(mode, CostModifyMode::Reduce) {
                continue;
            }
            if keyword == ability_keyword {
                // CR 601.2f: When dynamic_count is present, the total reduction is
                // amount * resolve_quantity(dynamic_count). E.g., "cost {1} less for each Dragon".
                let multiplier = dynamic_count.as_ref().map_or(1u32, |qty_ref| {
                    let expr = crate::types::ability::QuantityExpr::Ref {
                        qty: qty_ref.clone(),
                    };
                    crate::game::quantity::resolve_quantity(
                        state,
                        &expr,
                        bf_obj.controller,
                        bf_obj.id,
                    )
                    .max(0) as u32
                });
                let total_reduction = amount.saturating_mul(multiplier);
                if let ManaCost::Cost {
                    ref mut generic, ..
                } = cost
                {
                    *generic = generic.saturating_sub(total_reduction);
                }
            }
        }
    }
    cost
}

/// CR 702.49a/d: Look up the source object, variant, and effective cost for
/// every Ninjutsu-family card the player may activate.
pub fn ninjutsu_family_activatable_sources(
    state: &GameState,
    player: PlayerId,
) -> Vec<(ObjectId, CardId, NinjutsuVariant, ManaCost)> {
    let p = &state.players[player.0 as usize];
    let hand_sources = p.hand.iter().filter_map(|&obj_id| {
        let obj = state.objects.get(&obj_id)?;
        let variant = ninjutsu_family_variant(obj)?;
        let cost =
            apply_ability_cost_reduction(state, player, "ninjutsu", ninjutsu_family_cost(obj)?);
        Some((obj_id, obj.card_id, variant, cost))
    });

    let command_sources = state.command_zone.iter().filter_map(|&obj_id| {
        let obj = state.objects.get(&obj_id)?;
        if obj.owner != player {
            return None;
        }
        let variant = ninjutsu_family_variant(obj)?;
        if !matches!(variant, NinjutsuVariant::CommanderNinjutsu) {
            return None;
        }
        let cost =
            apply_ability_cost_reduction(state, player, "ninjutsu", ninjutsu_family_cost(obj)?);
        Some((obj_id, obj.card_id, variant, cost))
    });

    hand_sources.chain(command_sources).collect()
}

/// Enumerates the Priority holder's finite Ninjutsu-family primers through the
/// existing source, timing, cost, and return-creature authorities.
/// `split_second_active` is this window's [`stack_has_split_second`].
pub(in crate::game) fn priority_ninjutsu_announcements(
    state: &GameState,
    principal: &PriorityPrincipal,
    split_second_active: bool,
) -> Vec<PriorityNinjutsuAnnouncement> {
    let player = principal.semantic_holder();
    ninjutsu_family_activatable_sources(state, player)
        .into_iter()
        .filter_map(|(ninjutsu_object_id, _, variant, cost)| {
            // CR 702.49a + CR 602.5 + CR 702.61a: Omit announcements when split second or a
            // `CantActivateDuring` static blocks this non-mana activation so preflight agrees
            // with `activate_ninjutsu`.
            (ninjutsu_timing_ok(&state.phase, &variant)
                && crate::game::casting::non_mana_keyword_activation_block_reason(
                    state,
                    player,
                    ninjutsu_object_id,
                    split_second_active,
                )
                .is_none()
                && crate::game::casting::can_pay_ability_mana_cost_after_auto_tap(
                    state,
                    player,
                    ninjutsu_object_id,
                    None,
                    &cost,
                ))
            .then_some((ninjutsu_object_id, variant))
        })
        .flat_map(|(ninjutsu_object_id, variant)| {
            returnable_creatures_for_variant(state, player, &variant)
                .into_iter()
                .map(move |creature_to_return| {
                    PriorityNinjutsuAnnouncement::new(ninjutsu_object_id, creature_to_return)
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::object_reads::Reader;
    use std::sync::Arc;

    use crate::ai_support::legal_actions;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, ControllerRef, Effect, ManaContribution, ManaProduction,
        TargetFilter,
    };
    use crate::types::actions::GameAction;
    use crate::types::counter::CounterType;
    use crate::types::game_state::WaitingFor;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::keywords::HexproofFilter;
    use crate::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;

    /// The shared grant policy over a tagged list, so the surviving ENTRY (not
    /// only its keyword) is observable.
    #[test]
    fn grant_keyword_instance_into_applies_each_policy() {
        let grant = |entries: &mut Vec<(Keyword, u8)>, kw: Keyword, tag, redundant| {
            grant_keyword_instance_into(entries, (kw, tag), |entry| &entry.0, redundant);
        };
        let ward = |generic| {
            Keyword::Ward(crate::types::keywords::WardCost::Mana(ManaCost::generic(
                generic,
            )))
        };
        let tags = |entries: &[(Keyword, u8)]| entries.iter().map(|e| e.1).collect::<Vec<_>>();

        // DedupeIdentical: distinct values coexist; the duplicate keeps the
        // earlier entry in place, or the later entry appended last.
        for (redundant, expected) in [
            (RedundantGrant::KeepEarlier, vec![0, 1]),
            (RedundantGrant::KeepLater, vec![1, 2]),
        ] {
            let mut entries = Vec::new();
            grant(&mut entries, ward(1), 0, redundant);
            grant(&mut entries, ward(2), 1, redundant);
            grant(&mut entries, ward(1), 2, redundant);
            assert_eq!(tags(&entries), expected, "{redundant:?}");
        }

        // Accumulate: identical Toxic instances each stay.
        let mut toxic = Vec::new();
        grant(
            &mut toxic,
            Keyword::Toxic(1),
            0,
            RedundantGrant::KeepEarlier,
        );
        grant(
            &mut toxic,
            Keyword::Toxic(1),
            1,
            RedundantGrant::KeepEarlier,
        );
        assert_eq!(tags(&toxic), vec![0, 1]);

        // ReplaceSameVariant: the later Saddle replaces every earlier one and
        // leaves other keywords alone.
        let mut saddle = Vec::new();
        grant(
            &mut saddle,
            Keyword::Saddle(1),
            0,
            RedundantGrant::KeepEarlier,
        );
        grant(&mut saddle, ward(1), 1, RedundantGrant::KeepEarlier);
        grant(
            &mut saddle,
            Keyword::Saddle(3),
            2,
            RedundantGrant::KeepEarlier,
        );
        assert_eq!(tags(&saddle), vec![1, 2]);
    }

    /// CR 701.54b + CR 702.16a: "protection from Ring-bearers" matches a source
    /// while it is some player's Ring-bearer, whichever player; CR 701.54e +
    /// CR 608.2h: once it has left the battlefield the designation is gone, and
    /// a departed source answers from its exit snapshot.
    #[test]
    fn ring_bearers_quality_reads_the_live_designation_and_the_exit_snapshot() {
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(3);
        let bearer = create_object(
            &mut state,
            CardId(901),
            PlayerId(1),
            "Bearer".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&bearer)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let protected = make_obj();
        let quality = ProtectionTarget::RingBearers;
        let matches_live = |state: &GameState| {
            source_matches_protection_target(state, &quality, &protected, &state.objects[&bearer])
        };

        assert!(!matches_live(&state), "not yet a Ring-bearer");
        state.ring_bearer.insert(PlayerId(1), Some(bearer));
        assert!(
            matches_live(&state),
            "an opponent's Ring-bearer has the quality"
        );
        assert!(
            source_matches_protection_target_for_player(
                &state,
                &quality,
                PlayerId(0),
                &state.objects[&bearer]
            ),
            "the quality reads the same for a player bearer"
        );

        let incarnation = state.objects[&bearer].incarnation;
        crate::game::zones::move_to_zone(&mut state, bearer, Zone::Graveyard, &mut Vec::new());
        assert!(
            !state.ring_bearer.values().any(|b| *b == Some(bearer)),
            "reach guard: leaving the battlefield ends the designation"
        );
        let departed = protection_source(&state, Some(bearer), Some(incarnation));
        assert!(matches!(departed, ProtectionSourceRef::Lki(_)));
        assert_eq!(
            matching_protection_quality(
                &state,
                &quality,
                ProtectionBearer::Object(&protected),
                departed,
                None,
            ),
            Some(MatchedProtectionQuality::RingBearers),
            "the departed source was a Ring-bearer as it last existed"
        );
        assert!(
            !matches_live(&state),
            "the card in the graveyard is no Ring-bearer"
        );
    }

    /// A board with no Ring-bearers: the state the matcher reads for
    /// qualities that live in game state (CR 701.54b).
    fn board() -> GameState {
        GameState::new_two_player(3)
    }

    fn make_obj() -> GameObject {
        GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Test".to_string(),
            Zone::Battlefield,
        )
    }

    /// CR 702.16k: "protection from that player" is the player bearer's
    /// `FromPlayer(SpecificPlayer)` arm; the source matches when that player
    /// controls (or, off the battlefield, owns) it.
    #[test]
    fn player_bearer_from_player_specific_player_matches_controller_or_owner() {
        let state = GameState::new_two_player(1);
        let mut owned_source = make_obj();
        owned_source.zone = Zone::Graveyard;
        owned_source.controller = PlayerId(0);
        owned_source.owner = PlayerId(1);

        let protection =
            ProtectionTarget::FromPlayer(ControllerRef::SpecificPlayer { id: PlayerId(1) });
        assert!(
            source_matches_protection_target_for_player(
                &state,
                &protection,
                PlayerId(0),
                &owned_source,
            ),
            "CR 702.16k: a source owned by the named player matches"
        );
        let mut other = owned_source.clone();
        other.owner = PlayerId(0);
        assert!(
            !source_matches_protection_target_for_player(&state, &protection, PlayerId(0), &other),
            "a source neither controlled nor owned by the named player does not match"
        );
    }

    /// CR 702.16: the player bearer has no chosen attributes, so the chosen
    /// quality arms are inert for it; a concrete color still matches.
    #[test]
    fn player_bearer_reads_concrete_colors_and_ignores_chosen_attributes() {
        let state = GameState::new_two_player(1);
        let mut red_source = make_obj();
        red_source.color = vec![ManaColor::Red];

        assert!(source_matches_protection_target_for_player(
            &state,
            &ProtectionTarget::Color(ManaColor::Red),
            PlayerId(0),
            &red_source,
        ));
        assert!(!source_matches_protection_target_for_player(
            &state,
            &ProtectionTarget::Color(ManaColor::Blue),
            PlayerId(0),
            &red_source,
        ));
        assert!(!source_matches_protection_target_for_player(
            &state,
            &ProtectionTarget::ChosenColor,
            PlayerId(0),
            &red_source,
        ));
    }

    /// CR 702.11d: the hexproof-from filter matcher is bearer-independent, so
    /// the player path reuses it.
    #[test]
    fn hexproof_filter_matches_concrete_quality_for_any_bearer() {
        let mut blue_source = make_obj();
        blue_source.color = vec![ManaColor::Blue];

        assert!(source_matches_hexproof_filter(
            &HexproofFilter::Color(ManaColor::Blue),
            &blue_source,
        ));
        assert!(!source_matches_hexproof_filter(
            &HexproofFilter::Color(ManaColor::Black),
            &blue_source,
        ));
    }

    #[test]
    fn lose_hexproof_removal_matches_every_quality() {
        use crate::types::keywords::HexproofFilter;

        // CR 702.11d/e: losing hexproof removes every qualified hexproof ability.
        for candidate in [
            Keyword::Hexproof,
            Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::Black)),
            Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::Blue)),
            Keyword::HexproofFrom(HexproofFilter::CardType("Artifact".into())),
            Keyword::HexproofFrom(HexproofFilter::Quality("multicolored".into())),
            Keyword::HexproofFrom(HexproofFilter::ChosenColor),
        ] {
            assert!(
                keyword_matches_removal(&candidate, &Keyword::Hexproof),
                "lose hexproof must remove {candidate:?}"
            );
        }
    }

    #[test]
    fn lose_hexproof_removal_preserves_unrelated_and_reverse_boundary() {
        use crate::types::keywords::{HexproofFilter, WardCost};

        let qualified = Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::Black));
        assert!(keyword_matches_removal(
            &Keyword::Hexproof,
            &Keyword::Hexproof
        ));
        assert!(keyword_matches_removal(&qualified, &qualified));
        assert!(!keyword_matches_removal(&Keyword::Hexproof, &qualified));
        for candidate in [
            Keyword::Shroud,
            Keyword::Ward(WardCost::Mana(ManaCost::generic(2))),
            Keyword::Protection(ProtectionTarget::Color(ManaColor::White)),
            Keyword::Indestructible,
            Keyword::Flying,
        ] {
            assert!(!keyword_matches_removal(&candidate, &Keyword::Hexproof));
        }
    }

    #[test]
    fn lose_hexproof_removal_preserves_existing_variant_scope() {
        use crate::types::keywords::WardCost;

        assert!(keyword_matches_removal(
            &Keyword::Ward(WardCost::PayLife(3)),
            &Keyword::Ward(WardCost::Mana(ManaCost::generic(2))),
        ));
        assert_eq!(Keyword::Banding.kind(), KeywordKind::Unknown);
        assert_eq!(Keyword::Toxic(1).kind(), KeywordKind::Unknown);
        assert!(keyword_matches_removal(
            &Keyword::Toxic(2),
            &Keyword::Toxic(1)
        ));
        assert!(!keyword_matches_removal(
            &Keyword::Banding,
            &Keyword::Toxic(1)
        ));
        assert!(!keyword_matches_removal(
            &Keyword::Toxic(1),
            &Keyword::Banding
        ));
    }

    #[test]
    fn has_keyword_simple_match() {
        let mut obj = make_obj();
        obj.keywords.push(Keyword::Flying);
        assert!(has_keyword(&obj, &Keyword::Flying));
        assert!(!has_keyword(&obj, &Keyword::Haste));
    }

    /// CR 603.10 + CR 608.2i + CR 400.7: the declared `HeldObject` decides the
    /// kind answer. A graveyard card granted flashback by an identity-targeted
    /// command-zone grant (not materialized into its `keywords`) answers true
    /// as the live object, and as a rescoped clone of it declared `Live`; the
    /// same clone declared `Detached` answers from its own keywords. A
    /// battlefield object answers from its own keywords either way.
    #[test]
    fn effective_keyword_kind_of_live_and_detached() {
        use crate::types::ability::{ContinuousModification, StaticDefinition};

        let mut state = GameState::new_two_player(42);
        let emblem = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Emblem".to_string(),
            Zone::Command,
        );
        let card = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Divination".to_string(),
            Zone::Graveyard,
        );
        {
            let emblem = state.objects.get_mut(&emblem).unwrap();
            emblem.is_emblem = true;
            emblem.static_definitions.push(
                StaticDefinition::continuous()
                    .affected(TargetFilter::SpecificObject { id: card })
                    .modifications(vec![ContinuousModification::AddKeyword {
                        keyword: Keyword::Flashback(FlashbackCost::Mana(ManaCost::SelfManaCost)),
                    }]),
            );
        }
        let live = &state.objects[&card];
        assert!(
            !has_keyword_kind(live, KeywordKind::Flashback),
            "guard: the grant is not materialized into the card's keywords"
        );
        assert!(object_has_effective_keyword_kind(
            &state,
            card,
            KeywordKind::Flashback
        ));
        assert!(effective_keyword_kind_of(
            &state,
            live,
            HeldObject::Live,
            KeywordKind::Flashback
        ));
        let mut rescoped = live.clone();
        rescoped.controller = PlayerId(1);
        assert!(
            effective_keyword_kind_of(&state, &rescoped, HeldObject::Live, KeywordKind::Flashback),
            "a rescoped view of the live object keeps its off-zone grant"
        );
        assert!(
            !effective_keyword_kind_of(
                &state,
                &rescoped,
                HeldObject::Detached,
                KeywordKind::Flashback
            ),
            "a detached object answers from its own keywords"
        );

        let mut flier = make_obj();
        flier.keywords.push(Keyword::Flying);
        for held in [HeldObject::Live, HeldObject::Detached] {
            assert!(effective_keyword_kind_of(
                &state,
                &flier,
                held,
                KeywordKind::Flying
            ));
            assert!(!effective_keyword_kind_of(
                &state,
                &flier,
                held,
                KeywordKind::Haste
            ));
        }
    }

    #[test]
    fn resolve_self_mana_in_ability_cost_descends_per_counter_base() {
        let mut state = GameState::new_two_player(1);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.mana_cost = ManaCost::Cost {
                generic: 0,
                shards: vec![
                    ManaCostShard::White,
                    ManaCostShard::Blue,
                    ManaCostShard::Black,
                    ManaCostShard::Red,
                    ManaCostShard::Green,
                ],
            };
        }

        let cost = AbilityCost::PerCounter {
            counter: CounterType::Generic("charge".to_string()),
            target: TargetFilter::SelfRef,
            base: Box::new(AbilityCost::Mana {
                cost: ManaCost::SelfManaValue,
            }),
        };

        let resolved = resolve_self_mana_in_ability_cost(&state, source, &cost);
        let AbilityCost::PerCounter { base, .. } = resolved else {
            panic!("expected PerCounter wrapper preserved");
        };
        assert_eq!(
            *base,
            AbilityCost::Mana {
                cost: ManaCost::generic(5),
            }
        );
    }

    #[test]
    fn concretize_encore_mana_value_descends_per_counter_base() {
        let mut state = GameState::new_two_player(1);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.mana_cost = ManaCost::Cost {
                generic: 0,
                shards: vec![
                    ManaCostShard::White,
                    ManaCostShard::Blue,
                    ManaCostShard::Black,
                    ManaCostShard::Red,
                    ManaCostShard::Green,
                ],
            };
        }

        let mut cost = AbilityCost::PerCounter {
            counter: CounterType::Generic("charge".to_string()),
            target: TargetFilter::SelfRef,
            base: Box::new(AbilityCost::Mana {
                cost: ManaCost::Cost {
                    generic: 0,
                    shards: vec![ManaCostShard::X],
                },
            }),
        };

        concretize_encore_mana_value_in_ability_cost(&state, source, &mut cost);

        let AbilityCost::PerCounter { base, .. } = cost else {
            panic!("expected PerCounter wrapper preserved");
        };
        assert_eq!(
            *base,
            AbilityCost::Mana {
                cost: ManaCost::generic(5),
            }
        );
    }

    /// CR 702.164b: a creature's total toxic value is the sum of N over ALL its
    /// toxic instances. `effective_total_toxic_value` must enumerate every
    /// instance (here a distinct `Toxic(2)` + `Toxic(1)`) and sum to 3, rather
    /// than collapsing to the first match.
    #[test]
    fn effective_total_toxic_value_sums_all_instances() {
        let mut state = GameState::new_two_player(1);
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Toxic Creature".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.keywords.push(Keyword::Toxic(2));
        obj.keywords.push(Keyword::Toxic(1));

        assert_eq!(
            effective_total_toxic_value(&state, id),
            3,
            "total toxic value sums all distinct instances"
        );

        // A creature with no toxic has total toxic value 0.
        let plain = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Plain".to_string(),
            Zone::Battlefield,
        );
        assert_eq!(effective_total_toxic_value(&state, plain), 0);
    }

    /// CR 702.164b (regression for issue #955): a *granted* Toxic 1 (e.g. Skrelv)
    /// applied on top of a *printed* Toxic 1 (e.g. Jawbone Duelist) must sum to a
    /// total toxic value of 2 — both instances remain on the keyword list so the
    /// aggregate reader counts every copy. This drives the real layer-6 grant
    /// pipeline (`add_transient_continuous_effect` + `evaluate_layers`), exercising
    /// the `AddKeyword` summing branch end-to-end. Pre-fix the layer-6 dedup
    /// (`!obj.keywords.contains(&kw)`) dropped the identical granted Toxic(1) and
    /// this asserted 1, not 2.
    #[test]
    fn granted_toxic_stacks_with_printed_toxic_via_layers() {
        use crate::types::ability::{ContinuousModification, Duration, TargetFilter};

        let mut state = GameState::new_two_player(1);

        // Printed Toxic 1 creature (the recipient of the grant).
        let creature = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Jawbone Duelist".to_string(),
            Zone::Battlefield,
        );
        // `evaluate_layers` resets `obj.keywords = obj.base_keywords.clone()` each
        // pass, so the printed Toxic must live in `base_keywords` to survive the
        // reset and be present when the layer-6 grant is applied on top of it.
        let obj = state.objects.get_mut(&creature).unwrap();
        obj.base_keywords.push(Keyword::Toxic(1));
        obj.keywords.push(Keyword::Toxic(1));

        // Grant source (stands in for Skrelv granting Toxic 1).
        let source = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Skrelv".to_string(),
            Zone::Battlefield,
        );

        // CR 613.1f layer-6 ability-adding grant of an identical Toxic 1.
        state.add_transient_continuous_effect(
            source,
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificObject { id: creature },
            vec![ContinuousModification::AddKeyword {
                keyword: Keyword::Toxic(1),
            }],
            None,
        );

        crate::game::layers::evaluate_layers(&mut state);

        // The aggregate reader must see BOTH instances summed (1 + 1 = 2).
        assert_eq!(
            effective_total_toxic_value(&state, creature),
            2,
            "CR 702.164b: granted Toxic 1 must sum with printed Toxic 1 to total 2"
        );

        // Sub-assert: the keyword list physically holds two Toxic instances after
        // the grant (the printed one + the granted one), not a deduped single.
        let toxic_count = state.objects[&creature]
            .keywords
            .iter()
            .filter(|kw| matches!(kw, Keyword::Toxic(_)))
            .count();
        assert_eq!(
            toxic_count, 2,
            "both printed and granted Toxic instances must remain on the keyword list"
        );
    }

    /// CR 702.138a (#3281): card-data export encodes compound escape as
    /// `EscapeCost::NonMana`; hydrating a face from that export shape must
    /// resolve `effective_escape_data`, not collapse to the bare MTGJSON placeholder.
    #[test]
    fn compound_escape_export_hydrates_effective_escape_data() {
        use crate::game::deck_loading::create_object_from_card_face;
        use crate::types::card::CardFace;
        use crate::types::card_type::{CardType, CoreType, Supertype};
        use crate::types::keywords::{EscapeCost, KeywordKind};
        use crate::types::PtValue;

        // Byte-shaped like Uro's `keywords[0]` entry in card-data export.
        let escape_kw: Keyword = serde_json::from_value(serde_json::json!({
            "Escape": {
                "type": "NonMana",
                "data": {
                    "type": "Composite",
                    "costs": [
                        {
                            "type": "Mana",
                            "cost": {
                                "type": "Cost",
                                "shards": ["Green", "Green", "Blue", "Blue"],
                                "generic": 0
                            }
                        },
                        {
                            "type": "Exile",
                            "count": 5,
                            "zone": "Graveyard",
                            "filter": {
                                "type": "Typed",
                                "type_filters": ["Card"],
                                "controller": "You",
                                "properties": [
                                    {"type": "Another"},
                                    {"type": "InZone", "zone": "Graveyard"}
                                ]
                            }
                        }
                    ]
                }
            }
        }))
        .expect("card-data export escape keyword shape");

        assert!(
            matches!(escape_kw, Keyword::Escape(EscapeCost::NonMana(_))),
            "export escape must deserialize as compound NonMana"
        );

        let face = CardFace {
            name: "Uro, Titan of Nature's Wrath".to_string(),
            mana_cost: ManaCost::Cost {
                generic: 2,
                shards: vec![ManaCostShard::Green, ManaCostShard::Blue],
            },
            card_type: CardType {
                supertypes: vec![Supertype::Legendary],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Elder".to_string(), "Giant".to_string()],
            },
            power: Some(PtValue::Fixed(6)),
            toughness: Some(PtValue::Fixed(6)),
            loyalty: None,
            defense: None,
            oracle_text: None,
            non_ability_text: None,
            flavor_name: None,
            keywords: vec![escape_kw],
            abilities: vec![],
            triggers: vec![],
            static_abilities: vec![],
            replacements: vec![],
            cleave_variant: None,
            color_override: None,
            color_identity: vec![],
            scryfall_oracle_id: None,
            modal: None,
            additional_cost: None,
            strive_cost: None,
            casting_restrictions: vec![],
            casting_options: vec![],
            solve_condition: None,
            parse_warnings: vec![],
            brawl_commander: false,
            is_commander: false,
            is_oathbreaker: false,
            deck_copy_limit: None,
            deck_size_override: None,
            pregame_color_choice: None,
            metadata: Default::default(),
            rarities: Default::default(),
            attraction_lights: vec![],
        };

        let mut state = GameState::new_two_player(1);
        let id = create_object_from_card_face(&mut state, &face, PlayerId(0));
        crate::game::zones::move_to_zone(&mut state, id, Zone::Graveyard, &mut Vec::new());

        assert!(
            object_has_effective_keyword_kind(&state, id, KeywordKind::Escape),
            "graveyard object must have effective Escape"
        );
        assert!(
            effective_escape_data(&state, id).is_some(),
            "effective_escape_data must resolve compound export escape"
        );
    }

    /// CR 702.138a: a bare-mana escape with no exile residual is a parse failure
    /// / `FromStr` placeholder, not a legal cost-free escape. `effective_escape_data`
    /// must refuse it (return `None`) so the mis-parse can't produce an illegal
    /// 0-cost escape cast, while a well-parsed compound cost (mana + exile
    /// residual) passes through with its mana sub-cost resolved and the residual
    /// returned.
    #[test]
    fn effective_escape_data_refuses_bare_mana_no_residual() {
        use crate::types::keywords::EscapeCost;

        let escape_mana = ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::Black],
        };
        let make_escape_obj = |state: &mut GameState, escape: EscapeCost| {
            let id = create_object(
                state,
                CardId(1),
                PlayerId(0),
                "Escape Test".to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.keywords.push(Keyword::Escape(escape));
            id
        };

        // Bare-mana placeholder (no exile residual) -> refused.
        let mut state = GameState::new_two_player(1);
        let bare_id = make_escape_obj(&mut state, EscapeCost::Mana(escape_mana.clone()));
        assert_eq!(effective_escape_data(&state, bare_id), None);

        // Well-parsed compound (mana + exile residual) -> mana resolved, residual returned.
        for n in [1u32, 2, 5] {
            let mut state = GameState::new_two_player(1);
            let exile = AbilityCost::Exile {
                count: n,
                zone: Some(Zone::Graveyard),
                filter: None,
            };
            let compound = AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Mana {
                        cost: escape_mana.clone(),
                    },
                    exile.clone(),
                ],
            };
            let id = make_escape_obj(&mut state, EscapeCost::NonMana(compound));
            assert_eq!(
                effective_escape_data(&state, id),
                Some((escape_mana.clone(), exile)),
                "compound escape with exile count {n} must resolve mana + residual",
            );
        }
    }

    /// CR 702.16 + CR 205.2: `source_matches_protection_target`'s
    /// `ChosenCardType` arm resolves against the *protected* object's own
    /// chosen card type. A creature-typed source matches when the protected
    /// object chose Creature; a non-creature source does not. An object with
    /// no chosen card type is matched by nothing through this arm.
    #[test]
    fn source_matches_protection_target_chosen_card_type() {
        use crate::types::ability::ChosenAttribute;
        use crate::types::card_type::CoreType;

        let mut protected = make_obj();
        protected
            .chosen_attributes
            .push(ChosenAttribute::CardType(CoreType::Creature));

        let mut creature_source = make_obj();
        creature_source.card_types.core_types = vec![CoreType::Creature];
        let mut instant_source = make_obj();
        instant_source.card_types.core_types = vec![CoreType::Instant];

        assert!(
            source_matches_protection_target(
                &board(),
                &ProtectionTarget::ChosenCardType,
                &protected,
                &creature_source,
            ),
            "creature source must match protection from chosen card type Creature"
        );
        assert!(
            !source_matches_protection_target(
                &board(),
                &ProtectionTarget::ChosenCardType,
                &protected,
                &instant_source,
            ),
            "instant source must NOT match protection from chosen card type Creature"
        );

        // No chosen card type -> the arm protects from nothing.
        let no_choice = make_obj();
        assert!(!source_matches_protection_target(
            &board(),
            &ProtectionTarget::ChosenCardType,
            &no_choice,
            &creature_source,
        ));
    }

    /// CR 702.16a + CR 201.2: `source_matches_protection_target`'s
    /// `ChosenCardName` arm resolves against the *protected* object's own
    /// chosen card name. A source with matching name matches; a source with a
    /// different name does not. An object with no chosen card name is matched by
    /// nothing through this arm.
    #[test]
    fn source_matches_protection_target_chosen_card_name() {
        use crate::types::ability::ChosenAttribute;

        let mut protected = make_obj();
        protected
            .chosen_attributes
            .push(ChosenAttribute::CardName("Grizzly Bears".to_string()));

        let mut bear_source = make_obj();
        bear_source.name = "Grizzly Bears".to_string();
        let mut giant_source = make_obj();
        giant_source.name = "Hill Giant".to_string();

        assert!(
            source_matches_protection_target(
                &board(),
                &ProtectionTarget::ChosenCardName,
                &protected,
                &bear_source,
            ),
            "named source must match protection from chosen card name Grizzly Bears"
        );
        assert!(
            !source_matches_protection_target(
                &board(),
                &ProtectionTarget::ChosenCardName,
                &protected,
                &giant_source,
            ),
            "different named source must NOT match protection from chosen card name Grizzly Bears"
        );

        // No chosen card name -> the arm protects from nothing.
        let no_choice = make_obj();
        assert!(!source_matches_protection_target(
            &board(),
            &ProtectionTarget::ChosenCardName,
            &no_choice,
            &bear_source,
        ));
    }

    /// CR 702.16i: an unexpanded color-set quality matches nothing through
    /// `source_matches_protection_target`; only `resolve_granted_protection`
    /// turns it into concrete `Color` qualities.
    #[test]
    fn unexpanded_each_color_quality_matches_nothing() {
        let protected = make_obj();
        let mut source = make_obj();
        source.color = vec![ManaColor::Red];
        assert!(!source_matches_protection_target(
            &board(),
            &ProtectionTarget::EachColor(ProtectionColorSet::OutsideCommanderColorIdentity),
            &protected,
            &source,
        ));
    }

    /// CR 702.16i + CR 903.4 + CR 903.4f: the color-set members are the colors
    /// outside the controller's commander identity (WUBRG order), empty when the
    /// player has no commander, and every color for a colorless commander.
    #[test]
    fn protection_color_set_members_outside_commander_identity() {
        use crate::types::format::FormatConfig;

        let set = ProtectionColorSet::OutsideCommanderColorIdentity;
        let mut state = GameState::new(FormatConfig::commander(), 2, 7);
        // CR 903.4f: no commander -> undefined -> no colors.
        assert!(protection_color_set_members(&state, &set, PlayerId(0)).is_empty());

        let cmd = crate::game::zones::create_object(
            &mut state,
            CardId(900),
            PlayerId(0),
            "Commander".to_string(),
            Zone::Command,
        );
        {
            let obj = state.objects.get_mut(&cmd).unwrap();
            obj.is_commander = true;
            obj.base_color = vec![ManaColor::Blue, ManaColor::Red];
        }
        assert_eq!(
            protection_color_set_members(&state, &set, PlayerId(0)),
            vec![ManaColor::White, ManaColor::Black, ManaColor::Green]
        );

        // Colorless commander -> protection from each of the five colors.
        state.objects.get_mut(&cmd).unwrap().base_color = vec![];
        assert_eq!(
            protection_color_set_members(&state, &set, PlayerId(0)),
            ManaColor::ALL.to_vec()
        );
        // The other player has no commander.
        assert!(protection_color_set_members(&state, &set, PlayerId(1)).is_empty());
    }

    /// CR 702.16 + CR 702.16i: `resolve_granted_protection` expands set and chosen
    /// qualities and passes concrete qualities through unchanged.
    #[test]
    fn resolve_granted_protection_expands_and_passes_through() {
        use crate::types::ability::ChosenAttribute;

        let mut state = GameState::new_two_player(3);
        let source = crate::game::zones::create_object(
            &mut state,
            CardId(901),
            PlayerId(0),
            "Grantor".to_string(),
            Zone::Battlefield,
        );
        let you = PlayerId(0);

        // Concrete qualities resolve to exactly themselves.
        for quality in [
            ProtectionTarget::Color(ManaColor::Red),
            ProtectionTarget::CardType("artifacts".to_string()),
            ProtectionTarget::Multicolored,
            ProtectionTarget::Everything,
        ] {
            assert_eq!(
                resolve_granted_protection(&state, &quality, source, you),
                vec![quality.clone()]
            );
        }

        // Chosen color with no recorded choice resolves to nothing, then to the choice.
        assert!(
            resolve_granted_protection(&state, &ProtectionTarget::ChosenColor, source, you)
                .is_empty()
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .chosen_attributes
            .push(ChosenAttribute::Color(ManaColor::White));
        assert_eq!(
            resolve_granted_protection(&state, &ProtectionTarget::ChosenColor, source, you),
            vec![ProtectionTarget::Color(ManaColor::White)]
        );

        // A color set with no commander resolves to nothing (CR 903.4f).
        assert!(resolve_granted_protection(
            &state,
            &ProtectionTarget::EachColor(ProtectionColorSet::OutsideCommanderColorIdentity),
            source,
            you,
        )
        .is_empty());
    }

    /// CR 702.16a + CR 205.3m + #881: "protection from [creature subtype]" — the
    /// parser stores the subtype as `ProtectionTarget::CardType("assassins")`.
    /// `source_matches_card_type` must recognise creature subtypes via the
    /// source's `card_types.subtypes` list.
    #[test]
    fn source_matches_protection_from_creature_subtype() {
        let mut haytham = make_obj();
        haytham.card_types.core_types = vec![crate::types::card_type::CoreType::Creature];
        haytham
            .keywords
            .push(Keyword::Protection(ProtectionTarget::CardType(
                "assassins".to_string(),
            )));

        // An Assassin creature must match "protection from assassins".
        let mut assassin_source = make_obj();
        assassin_source.card_types.core_types = vec![crate::types::card_type::CoreType::Creature];
        assassin_source
            .card_types
            .subtypes
            .push("Assassin".to_string());

        assert!(
            source_matches_protection_target(
                &board(),
                &ProtectionTarget::CardType("assassins".to_string()),
                &haytham,
                &assassin_source,
            ),
            "Assassin creature must match 'protection from assassins'"
        );

        // A non-Assassin creature must NOT match.
        let mut knight_source = make_obj();
        knight_source.card_types.core_types = vec![crate::types::card_type::CoreType::Creature];
        knight_source.card_types.subtypes.push("Knight".to_string());

        assert!(
            !source_matches_protection_target(
                &board(),
                &ProtectionTarget::CardType("assassins".to_string()),
                &haytham,
                &knight_source,
            ),
            "Knight creature must NOT match 'protection from assassins'"
        );
    }

    /// CR 702.16a + CR 205.3m: subtype protection must understand MTG subtype
    /// plurals without corrupting singular subtypes ending in "s".
    #[test]
    fn source_matches_protection_from_irregular_creature_subtype_plurals() {
        for (quality, subtype) in [
            ("elves", "Elf"),
            ("fungi", "Fungus"),
            ("pegasus", "Pegasus"),
            ("pegasi", "Pegasus"),
            ("pegasuses", "Pegasus"),
        ] {
            let mut protected = make_obj();
            protected
                .keywords
                .push(Keyword::Protection(ProtectionTarget::CardType(
                    quality.to_string(),
                )));

            let mut source = make_obj();
            source.card_types.core_types = vec![crate::types::card_type::CoreType::Creature];
            source.card_types.subtypes.push(subtype.to_string());

            assert!(
                source_matches_protection_target(
                    &board(),
                    &ProtectionTarget::CardType(quality.to_string()),
                    &protected,
                    &source,
                ),
                "{subtype} source must match protection from {quality}"
            );
        }
    }

    /// Issue #767 / CR 702.16k: "protection from each of your opponents"
    /// (Figure of Fable's Avatar form) — a source controlled by an opponent of
    /// the protected permanent's controller matches; a source the protected
    /// permanent's own controller controls does not.
    #[test]
    fn source_matches_protection_from_opponents() {
        use crate::types::ability::ControllerRef;
        use crate::types::player::PlayerId;

        let mut protected = make_obj();
        protected.controller = PlayerId(0);
        let mut opponent_source = make_obj();
        opponent_source.controller = PlayerId(1);
        let mut own_source = make_obj();
        own_source.controller = PlayerId(0);

        let from_opponents = ProtectionTarget::FromPlayer(ControllerRef::Opponent);
        assert!(
            source_matches_protection_target(
                &board(),
                &from_opponents,
                &protected,
                &opponent_source
            ),
            "opponent-controlled source must match protection from each of your opponents"
        );
        assert!(
            !source_matches_protection_target(&board(), &from_opponents, &protected, &own_source),
            "own-controlled source must NOT match protection from each of your opponents"
        );

        // CR 702.16k with `You` scope is the controller-relative inverse.
        let from_you = ProtectionTarget::FromPlayer(ControllerRef::You);
        assert!(source_matches_protection_target(
            &board(),
            &from_you,
            &protected,
            &own_source
        ));
        assert!(!source_matches_protection_target(
            &board(),
            &from_you,
            &protected,
            &opponent_source
        ));
    }

    #[test]
    fn has_keyword_discriminant_matching() {
        let mut obj = make_obj();
        obj.keywords.push(Keyword::Kicker(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Green],
        }));
        // Discriminant match -- doesn't care about the param value
        assert!(has_keyword(
            &obj,
            &Keyword::Kicker(ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::Red],
            })
        ));
        assert!(!has_keyword(
            &obj,
            &Keyword::Cycling(crate::types::keywords::CyclingCost::Mana(ManaCost::Cost {
                generic: 2,
                shards: vec![],
            }))
        ));
    }

    #[test]
    fn convenience_functions() {
        let mut obj = make_obj();
        obj.keywords.push(Keyword::Flying);
        obj.keywords.push(Keyword::Haste);
        obj.keywords.push(Keyword::Flash);
        obj.keywords.push(Keyword::Hexproof);
        obj.keywords.push(Keyword::Shroud);
        obj.keywords.push(Keyword::Indestructible);

        assert!(has_flying(&obj));
        assert!(has_haste(&obj));
        assert!(has_flash(&obj));
        assert!(has_hexproof(&obj));
        assert!(has_shroud(&obj));
        assert!(has_indestructible(&obj));
    }

    #[test]
    fn protection_from_instants_prevents_damage() {
        let mut protected = make_obj();
        protected
            .keywords
            .push(Keyword::Protection(ProtectionTarget::CardType(
                "instants".to_string(),
            )));

        let mut source = make_obj();
        source
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Instant);

        assert!(protection_prevents_from(&board(), &protected, &source));
    }

    #[test]
    fn protection_from_display_case_artifact_matches_artifact_source() {
        let mut protected = make_obj();
        protected
            .keywords
            .push(Keyword::Protection(ProtectionTarget::CardType(
                "Artifact".to_string(),
            )));

        let mut source = make_obj();
        source
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Artifact);

        assert!(protection_prevents_from(&board(), &protected, &source));
    }

    /// CR 702.16a + CR 202.3: Protection from mana value 3 or less prevents
    /// interaction from sources with mana value <= 3 and allows sources with
    /// mana value > 3.
    #[test]
    fn protection_from_mana_value_filter() {
        use crate::types::ability::{
            Comparator, FilterProp, QuantityExpr, TargetFilter, TypedFilter,
        };

        let mut protected = make_obj();
        protected
            .keywords
            .push(Keyword::Protection(ProtectionTarget::Filter(
                TargetFilter::Typed(TypedFilter::default().properties(vec![FilterProp::Cmc {
                    comparator: Comparator::LE,
                    value: QuantityExpr::Fixed { value: 3 },
                }])),
            )));

        // Source with mana value 2 (≤ 3) — should be prevented
        let mut source_low = make_obj();
        source_low.mana_cost = ManaCost::Cost {
            generic: 2,
            shards: vec![],
        };
        assert!(
            protection_prevents_from(&board(), &protected, &source_low),
            "MV 2 source should be prevented by protection from MV 3 or less"
        );

        // Source with mana value 3 (≤ 3) — should be prevented
        let mut source_exact = make_obj();
        source_exact.mana_cost = ManaCost::Cost {
            generic: 3,
            shards: vec![],
        };
        assert!(
            protection_prevents_from(&board(), &protected, &source_exact),
            "MV 3 source should be prevented by protection from MV 3 or less"
        );

        // Source with mana value 4 (> 3) — should NOT be prevented
        let mut source_high = make_obj();
        source_high.mana_cost = ManaCost::Cost {
            generic: 4,
            shards: vec![],
        };
        assert!(
            !protection_prevents_from(&board(), &protected, &source_high),
            "MV 4 source should NOT be prevented by protection from MV 3 or less"
        );

        // Source with mana value 0 (≤ 3) — should be prevented (tokens, lands)
        let source_zero = make_obj();
        assert!(
            protection_prevents_from(&board(), &protected, &source_zero),
            "MV 0 source should be prevented by protection from MV 3 or less"
        );
    }

    /// CR 702.16a + CR 202.3: Protection from mana value 3 or greater prevents
    /// interaction from sources with mana value >= 3.
    #[test]
    fn protection_from_mana_value_greater() {
        use crate::types::ability::{
            Comparator, FilterProp, QuantityExpr, TargetFilter, TypedFilter,
        };

        let mut protected = make_obj();
        protected
            .keywords
            .push(Keyword::Protection(ProtectionTarget::Filter(
                TargetFilter::Typed(TypedFilter::default().properties(vec![FilterProp::Cmc {
                    comparator: Comparator::GE,
                    value: QuantityExpr::Fixed { value: 3 },
                }])),
            )));

        // Source with mana value 2 (< 3) — should NOT be prevented
        let mut source_low = make_obj();
        source_low.mana_cost = ManaCost::Cost {
            generic: 2,
            shards: vec![],
        };
        assert!(
            !protection_prevents_from(&board(), &protected, &source_low),
            "MV 2 source should NOT be prevented by protection from MV 3 or greater"
        );

        // Source with mana value 4 (≥ 3) — should be prevented
        let mut source_high = make_obj();
        source_high.mana_cost = ManaCost::Cost {
            generic: 4,
            shards: vec![],
        };
        assert!(
            protection_prevents_from(&board(), &protected, &source_high),
            "MV 4 source should be prevented by protection from MV 3 or greater"
        );
    }

    #[test]
    fn parse_keywords_known() {
        let strings = vec![
            "Flying".to_string(),
            "Haste".to_string(),
            "Deathtouch".to_string(),
        ];
        let parsed = parse_keywords(&strings);
        assert_eq!(
            parsed,
            vec![Keyword::Flying, Keyword::Haste, Keyword::Deathtouch]
        );
    }

    #[test]
    fn parse_keywords_parameterized() {
        let strings = vec!["Kicker:1G".to_string(), "Ward:2".to_string()];
        let parsed = parse_keywords(&strings);
        assert_eq!(
            parsed[0],
            Keyword::Kicker(ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Green],
            })
        );
        assert_eq!(
            parsed[1],
            Keyword::Ward(crate::types::keywords::WardCost::Mana(ManaCost::Cost {
                generic: 2,
                shards: vec![],
            }))
        );
    }

    #[test]
    fn parse_keywords_unknown() {
        let strings = vec!["NotReal".to_string()];
        let parsed = parse_keywords(&strings);
        assert_eq!(parsed[0], Keyword::Unknown("NotReal".to_string()));
    }

    #[test]
    fn has_keyword_method_on_game_object() {
        let mut obj = make_obj();
        obj.keywords.push(Keyword::Indestructible);
        assert!(obj.has_keyword(&Keyword::Indestructible));
        assert!(!obj.has_keyword(&Keyword::Flying));
    }

    use crate::game::combat::{AttackerInfo, CombatState};
    use crate::types::events::GameEvent;
    use crate::types::game_state::GameState;

    fn add_mana_land(state: &mut GameState, card_id: CardId, color: ManaColor) -> ObjectId {
        let land_id = create_object(
            state,
            card_id,
            PlayerId(0),
            "Test Land".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&land_id).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::Fixed {
                        colors: vec![color],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap),
        );
        land_id
    }

    fn setup_ninjutsu_scenario() -> (GameState, ObjectId, ObjectId) {
        let mut state = GameState::new_two_player(42);
        state.active_player = PlayerId(0);
        state.turn_number = 2;
        state.phase = crate::types::phase::Phase::DeclareBlockers;

        // Create an attacker on battlefield
        let attacker_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&attacker_id).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Creature);
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
            obj.tapped = true;
            obj.entered_battlefield_turn = Some(1); // no summoning sickness
        }

        // Set up combat state with attacker unblocked
        state.combat = Some(CombatState {
            attackers: vec![AttackerInfo::attacking_player(attacker_id, PlayerId(1))],
            ..Default::default()
        });

        // Create Ninjutsu creature in hand
        let ninja_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Ninja of the Deep Hours".to_string(),
            crate::types::zones::Zone::Hand,
        );
        {
            let obj = state.objects.get_mut(&ninja_id).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Creature);
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
            obj.keywords.push(Keyword::Ninjutsu(ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Blue],
            }));
            obj.base_keywords = obj.keywords.clone();
        }

        // Add mana for ninjutsu activation cost ({1}{U})
        for color in [ManaType::Blue, ManaType::Colorless] {
            state.players[0].mana_pool.add(ManaUnit {
                color,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: Vec::new(),
                grants: vec![],
                expiry: None,
            });
        }

        (state, attacker_id, ninja_id)
    }

    #[test]
    fn priority_offers_ninjutsu_to_an_active_teams_non_active_member() {
        let (mut state, _, _) = setup_ninjutsu_scenario();
        state.format_config = crate::types::format::FormatConfig::two_headed_giant();
        state.active_player = PlayerId(1);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let principal = crate::game::engine::priority_principal_for_preflight(&state)
            .expect("an active-team priority holder has a principal");

        assert_eq!(
            priority_ninjutsu_announcements(&state, &principal, stack_has_split_second(&state))
                .len(),
            1,
            "a teammate of the active player may take ninjutsu during the team's priority"
        );
    }

    /// CR 702.49c + CR 616.1 discriminating test (fail-first): a ninja whose
    /// battlefield entry parks on a replacement-ordering prompt (two opposite-
    /// direction enter tap-state `Moved` effects — one enters tapped, one enters
    /// untapped: the Frozen Aether + Spelunking class, last-applied-wins and so a
    /// material CR 616.1e/f collision) must, after
    /// the prompt is answered, still receive the FULL post-entry ninjutsu work:
    /// the CR 702.49c tapped-and-attacking combat placement and the CR 702.49
    /// cast-variant provenance tag. The old bail skipped both — the resumed
    /// ninja entered untagged and non-attacking.
    #[test]
    fn paused_ninjutsu_entry_resumes_with_combat_placement_and_tag() {
        use crate::game::engine::apply_as_current;
        use crate::types::ability::{ReplacementDefinition, TargetFilter};
        use crate::types::replacements::ReplacementEvent;

        let (mut state, attacker_id, ninja_id) = setup_ninjutsu_scenario();

        // A genuinely *material* enter tap-state collision: one replacement makes
        // the entering ninja enter tapped (Frozen Aether class), the other makes
        // it enter untapped (Spelunking / Archelos class). Opposite directions
        // are last-applied-wins, so CR 616.1e/f requires the controller to order
        // them and the entry parks on a ReplacementChoice. (Two same-direction
        // writes commute — see replacement.rs `CommuteClass::EnterTapped`/`EnterUntapped`.)
        for (offset, name, state_change) in [
            (
                0u64,
                "Frozen Aether",
                crate::types::ability::TapStateChange::Tap,
            ),
            (
                1,
                "Spelunking",
                crate::types::ability::TapStateChange::Untap,
            ),
        ] {
            let oid = ObjectId(9000 + offset);
            let mut src = GameObject::new(
                oid,
                CardId(900 + offset),
                PlayerId(1),
                name.to_string(),
                Zone::Battlefield,
            );
            src.replacement_definitions = vec![ReplacementDefinition::new(ReplacementEvent::Moved)
                .execute(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::SetTapState {
                        target: TargetFilter::SelfRef,
                        scope: crate::types::ability::EffectScope::Single,
                        state: state_change,
                    },
                ))
                .destination_zone(Zone::Battlefield)
                .description(name.to_string())]
            .into();
            state.objects.insert(oid, src);
            state.battlefield.push_back(oid);
        }

        let mut events = Vec::new();
        activate_ninjutsu(&mut state, PlayerId(0), ninja_id, attacker_id, &mut events)
            .expect("activation should succeed");

        // CR 616.1: the colliding tap/untap (opposite-direction) writes parked
        // the ninja's entry.
        let WaitingFor::ReplacementChoice {
            player: chooser, ..
        } = state.waiting_for.clone()
        else {
            panic!(
                "expected parked ReplacementChoice for the tap/untap collision, got {:?}",
                state.waiting_for
            );
        };
        assert_eq!(
            state.objects[&ninja_id].zone,
            Zone::Hand,
            "ninja entry must be parked, not delivered, while the prompt is live"
        );
        state.priority_player = chooser;

        apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("resume replacement choice");

        let ninja = &state.objects[&ninja_id];
        assert_eq!(
            ninja.zone,
            Zone::Battlefield,
            "entry delivered after resume"
        );
        assert!(
            state
                .combat
                .as_ref()
                .is_some_and(|c| c.attackers.iter().any(|a| a.object_id == ninja_id)),
            "resumed ninja must be placed attacking (CR 702.49c) — the old bail skipped combat placement"
        );
        assert!(
            ninja.cast_variant_paid.is_some(),
            "resumed ninja must carry the ninjutsu cast-variant tag (CR 702.49)"
        );
    }

    /// CR 702.49 + CR 707.9 (issue #3662): Sakashima's Student — ninjutsu entry
    /// with an optional enter-as-copy replacement must surface `CopyTargetChoice`
    /// and defer CR 702.49c combat placement until the copy target is chosen.
    #[test]
    fn ninjutsu_enter_as_copy_defers_combat_placement_until_copy_resolves() {
        use crate::game::engine::apply_as_current;
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, ContinuousModification, Effect, ReplacementDefinition,
            ReplacementMode, TargetFilter, TargetRef, TypeFilter, TypedFilter,
        };
        use crate::types::card_type::CoreType;
        use crate::types::replacements::ReplacementEvent;

        let (mut state, attacker_id, ninja_id) = setup_ninjutsu_scenario();

        let bear_id = create_object(
            &mut state,
            CardId(10),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&bear_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(4));
            obj.set_toughness(Some(4));
        }

        {
            let obj = state.objects.get_mut(&ninja_id).unwrap();
            obj.replacement_definitions.push(
                ReplacementDefinition::new(ReplacementEvent::Moved)
                    .valid_card(TargetFilter::SelfRef)
                    .destination_zone(Zone::Battlefield)
                    .mode(ReplacementMode::Optional { decline: None })
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::BecomeCopy {
                            recipient: crate::types::ability::CopyRecipient::Source,
                            target: TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)),
                            duration: None,
                            mana_value_limit: None,
                            additional_modifications: vec![ContinuousModification::AddSubtype {
                                subtype: "Ninja".to_string(),
                            }],
                        },
                    )),
            );
        }

        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.priority_player = PlayerId(0);

        apply_as_current(
            &mut state,
            GameAction::ActivateNinjutsu {
                ninjutsu_object_id: ninja_id,
                creature_to_return: attacker_id,
            },
        )
        .expect("ninjutsu activation should succeed");

        assert!(
            !state
                .combat
                .as_ref()
                .is_some_and(|c| c.attackers.iter().any(|a| a.object_id == ninja_id)),
            "combat placement must not run before the copy target is chosen"
        );

        if matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
            apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
                .expect("accept enter-as-copy");
        }

        let WaitingFor::CopyTargetChoice { valid_targets, .. } = state.waiting_for.clone() else {
            panic!(
                "expected CopyTargetChoice after ninjutsu entry, got {:?}",
                state.waiting_for
            );
        };
        assert!(
            valid_targets.contains(&bear_id),
            "opponent's Bear must be a legal copy target"
        );

        apply_as_current(
            &mut state,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bear_id)),
            },
        )
        .expect("choose copy target");

        assert!(
            state
                .combat
                .as_ref()
                .is_some_and(|c| c.attackers.iter().any(|a| a.object_id == ninja_id)),
            "ninja must be placed attacking after copy + ninjutsu placement complete"
        );
        let ninja = &state.objects[&ninja_id];
        assert_eq!(
            ninja.power(Reader::Outside),
            Some(4),
            "ninja must copy Bear's power"
        );
        assert_eq!(
            ninja.toughness(Reader::Outside),
            Some(4),
            "ninja must copy Bear's toughness"
        );
        assert!(
            ninja.card_types.subtypes.iter().any(|s| s == "Ninja"),
            "copy exception must retain Ninja subtype"
        );
        assert!(
            ninja.cast_variant_paid.is_some(),
            "ninjutsu cast-variant tag must be applied after deferred placement"
        );
    }

    #[test]
    fn ninjutsu_returns_attacker_to_hand() {
        let (mut state, attacker_id, ninja_id) = setup_ninjutsu_scenario();
        let mut events = Vec::new();

        activate_ninjutsu(&mut state, PlayerId(0), ninja_id, attacker_id, &mut events)
            .expect("activation should succeed");

        // Attacker should be in hand
        let attacker = state.objects.get(&attacker_id).unwrap();
        assert_eq!(
            attacker.zone,
            crate::types::zones::Zone::Hand,
            "Attacker should be returned to hand"
        );
    }

    /// CR 702.84a + CR 702.49a + CR 614.6 (discriminating): an unearthed attacker
    /// returned by ninjutsu must be redirected to EXILE, not hand. Unearth installs
    /// a SelfRef "if it would leave the battlefield, exile it instead of putting it
    /// anywhere else" `Moved` replacement (`destination_zone: None` wildcard) — the
    /// ninjutsu return (battlefield → hand) is a battlefield-exit, so the consult
    /// fires and the attacker lands in exile. This pins the rules fix that
    /// routing the ninjutsu return through `move_object`'s replacement consult
    /// enables (the prior raw mover dropped to hand, silently violating CR 702.84a).
    #[test]
    fn unearthed_attacker_returned_by_ninjutsu_is_exiled_not_returned_to_hand() {
        use crate::types::ability::{ReplacementDefinition, TargetFilter};
        use crate::types::replacements::ReplacementEvent;
        use crate::types::zones::EtbTapState;

        let (mut state, attacker_id, ninja_id) = setup_ninjutsu_scenario();

        // Install the unearth leaves-battlefield redirect on the attacker
        // (mirrors `database/unearth.rs::leaves_battlefield_exile_step`): a
        // SelfRef-bound `Moved` replacement with NO `destination_zone` gate, so it
        // matches any battlefield-exit including this battlefield → hand return.
        {
            let attacker = state.objects.get_mut(&attacker_id).unwrap();
            attacker.replacement_definitions =
                vec![ReplacementDefinition::new(ReplacementEvent::Moved)
                    .valid_card(TargetFilter::SelfRef)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::ChangeZone {
                            actor: crate::types::ability::LibraryInstructionActor::Controller,
                            library_shuffle: Default::default(),
                            origin: Some(Zone::Battlefield),
                            destination: Zone::Exile,
                            target: TargetFilter::SelfRef,
                            owner_library: false,
                            enter_transformed: false,
                            enters_under: None,
                            enter_tapped: EtbTapState::Unspecified,
                            enters_attacking: false,
                            up_to: false,
                            enter_with_counters: vec![],
                            conditional_enter_with_counters: vec![],
                            face_down_profile: None,
                            enters_modified_if: None,
                        },
                    ))]
                .into();
        }

        let mut events = Vec::new();
        activate_ninjutsu(&mut state, PlayerId(0), ninja_id, attacker_id, &mut events)
            .expect("activation should succeed");

        let attacker = state.objects.get(&attacker_id).unwrap();
        assert_eq!(
            attacker.zone,
            Zone::Exile,
            "CR 702.84a: the unearth redirect must send the returned attacker to exile, not hand"
        );
    }

    #[test]
    fn ninjutsu_creature_enters_battlefield_tapped_attacking() {
        let (mut state, attacker_id, ninja_id) = setup_ninjutsu_scenario();
        let mut events = Vec::new();

        activate_ninjutsu(&mut state, PlayerId(0), ninja_id, attacker_id, &mut events)
            .expect("activation should succeed");

        // Ninjutsu creature should be on battlefield, tapped, attacking
        let ninja = state.objects.get(&ninja_id).unwrap();
        assert_eq!(ninja.zone, crate::types::zones::Zone::Battlefield);
        assert!(ninja.tapped, "Ninjutsu creature should be tapped");
        assert_eq!(
            ninja.entered_battlefield_turn,
            Some(state.turn_number),
            "Should have summoning sickness"
        );

        // Should be in combat attackers
        let combat = state.combat.as_ref().unwrap();
        assert!(
            combat.attackers.iter().any(|a| a.object_id == ninja_id),
            "Ninjutsu creature should be in attackers list"
        );
        // Should be attacking same player as returned attacker
        let ninja_attacker = combat
            .attackers
            .iter()
            .find(|a| a.object_id == ninja_id)
            .unwrap();
        assert_eq!(
            ninja_attacker.defending_player,
            PlayerId(1),
            "Should attack same player"
        );
    }

    #[test]
    fn ninjutsu_creature_does_not_fire_attack_triggers() {
        let (mut state, attacker_id, ninja_id) = setup_ninjutsu_scenario();
        let mut events = Vec::new();

        activate_ninjutsu(&mut state, PlayerId(0), ninja_id, attacker_id, &mut events)
            .expect("activation should succeed");

        // CR 702.49c: No AttackersDeclared event should be emitted for the Ninjutsu creature
        let has_attackers_declared = events
            .iter()
            .any(|e| matches!(e, GameEvent::AttackersDeclared { .. }));
        assert!(
            !has_attackers_declared,
            "No AttackersDeclared event should fire for Ninjutsu creature"
        );
    }

    #[test]
    fn ninjutsu_fails_if_attacker_is_blocked() {
        let (mut state, attacker_id, ninja_id) = setup_ninjutsu_scenario();

        // CR 509.1h: a declared block sets the attacker's `blocked` flag (this is
        // what `place_blocking` / blocker declaration does in production). Ninjutsu
        // reads that flag, so mark the attacker blocked and record the blocker.
        let blocker_id = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Wall".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        {
            let combat = state.combat.as_mut().unwrap();
            combat
                .blocker_assignments
                .insert(attacker_id, vec![blocker_id]);
            combat
                .attackers
                .iter_mut()
                .find(|a| a.object_id == attacker_id)
                .unwrap()
                .blocked = true;
        }

        let mut events = Vec::new();
        let result = activate_ninjutsu(&mut state, PlayerId(0), ninja_id, attacker_id, &mut events);
        assert!(result.is_err(), "Should fail when attacker is blocked");
    }

    #[test]
    fn ninjutsu_fails_if_attacker_blocked_by_effect_without_assignments() {
        // CR 702.49a + CR 509.1h: ninjutsu returns an UNBLOCKED attacker. An
        // attacker made blocked purely by an effect (blocked flag set, NO
        // blocker_assignments) is ineligible. This fails if keywords.rs reverts to
        // the old `blocker_assignments`-non-empty check.
        let (mut state, attacker_id, ninja_id) = setup_ninjutsu_scenario();
        crate::game::combat::mark_attacker_blocked(&mut state, attacker_id);
        assert!(
            state
                .combat
                .as_ref()
                .unwrap()
                .blocker_assignments
                .is_empty(),
            "reach-guard: an effect-block has no blocker assignments"
        );

        let mut events = Vec::new();
        let result = activate_ninjutsu(&mut state, PlayerId(0), ninja_id, attacker_id, &mut events);
        assert!(
            result.is_err(),
            "ninjutsu must reject an effect-blocked attacker (CR 702.49a + 509.1h)"
        );

        // Reach-guard: the SAME scenario with an unblocked attacker succeeds,
        // proving the rejection above is caused by the blocked flag, not an
        // unrelated failure.
        let (mut ok_state, ok_attacker, ok_ninja) = setup_ninjutsu_scenario();
        let mut ok_events = Vec::new();
        let ok = activate_ninjutsu(
            &mut ok_state,
            PlayerId(0),
            ok_ninja,
            ok_attacker,
            &mut ok_events,
        );
        assert!(
            ok.is_ok(),
            "unblocked attacker must be ninjutsu-eligible: {ok:?}"
        );
    }

    #[test]
    fn ninjutsu_fails_without_combat() {
        let (mut state, attacker_id, ninja_id) = setup_ninjutsu_scenario();
        state.combat = None; // Remove combat

        let mut events = Vec::new();
        let result = activate_ninjutsu(&mut state, PlayerId(0), ninja_id, attacker_id, &mut events);
        assert!(result.is_err(), "Should fail without active combat");
    }

    #[test]
    fn ninjutsu_activation_fails_without_mana() {
        let (mut state, attacker_id, ninja_id) = setup_ninjutsu_scenario();
        // Clear all mana
        state.players[0].mana_pool.clear();

        let mut events = Vec::new();
        let result = activate_ninjutsu(&mut state, PlayerId(0), ninja_id, attacker_id, &mut events);
        assert!(result.is_err(), "Should fail without mana");

        // Verify no zone changes occurred — creature still on battlefield, ninja still in hand
        let attacker = state.objects.get(&attacker_id).unwrap();
        assert_eq!(
            attacker.zone,
            Zone::Battlefield,
            "Attacker should not have moved"
        );
        let ninja = state.objects.get(&ninja_id).unwrap();
        assert_eq!(ninja.zone, Zone::Hand, "Ninja should still be in hand");
    }

    #[test]
    fn ninjutsu_activation_deducts_mana() {
        let (mut state, attacker_id, ninja_id) = setup_ninjutsu_scenario();
        let mut events = Vec::new();

        activate_ninjutsu(&mut state, PlayerId(0), ninja_id, attacker_id, &mut events)
            .expect("activation should succeed");

        // Mana pool should be empty after paying {1}{U}
        assert_eq!(
            state.players[0].mana_pool.total(),
            0,
            "Mana pool should be empty after ninjutsu payment"
        );
    }

    #[test]
    fn ninjutsu_legal_with_mana_already_in_pool() {
        let (mut state, attacker_id, ninja_id) = setup_ninjutsu_scenario();
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let actions = legal_actions(&state);

        assert!(
            actions.iter().any(|a| matches!(
                a,
                GameAction::ActivateNinjutsu {
                    ninjutsu_object_id,
                    creature_to_return,
                } if *ninjutsu_object_id == ninja_id && *creature_to_return == attacker_id
            )),
            "Ninjutsu must be legal when the activation cost is already in the mana pool"
        );
    }

    #[test]
    fn ninjutsu_legal_action_uses_auto_tappable_mana_sources() {
        let (mut state, attacker_id, ninja_id) = setup_ninjutsu_scenario();
        state.players[0].mana_pool.clear();
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        add_mana_land(&mut state, CardId(10), ManaColor::Blue);
        add_mana_land(&mut state, CardId(11), ManaColor::Blue);

        let actions = legal_actions(&state);

        assert!(
            actions.iter().any(|a| matches!(
                a,
                GameAction::ActivateNinjutsu {
                    ninjutsu_object_id,
                    creature_to_return,
                } if *ninjutsu_object_id == ninja_id && *creature_to_return == attacker_id
            )),
            "Ninjutsu should be legal when untapped mana sources can pay the cost"
        );

        let (_, _, grouped) = crate::ai_support::legal_actions_full(&state);
        assert!(
            grouped
                .get(&ninja_id)
                .is_some_and(|actions| actions.iter().any(|a| matches!(
                    a,
                    GameAction::ActivateNinjutsu {
                        ninjutsu_object_id,
                        creature_to_return,
                    } if *ninjutsu_object_id == ninja_id && *creature_to_return == attacker_id
                ))),
            "Ninjutsu should be grouped under the hand object for frontend playability"
        );
    }

    #[test]
    fn source_matches_quality_colorless_tracks_zero_color_sources() {
        let mut colorless = make_obj();
        let mut white = make_obj();
        white.color.push(ManaColor::White);

        assert!(
            source_matches_quality(&colorless, "colorless"),
            "objects with no colors must satisfy the colorless quality"
        );
        assert!(
            !source_matches_quality(&white, "colorless"),
            "colored objects must not satisfy the colorless quality"
        );

        colorless.color.push(ManaColor::Blue);
        assert!(
            !source_matches_quality(&colorless, "colorless"),
            "once an object gains a color, the colorless quality must stop matching"
        );
    }

    #[test]
    fn protection_from_colorless_prevents_only_colorless_sources() {
        let mut protected = make_obj();
        protected
            .keywords
            .push(Keyword::Protection(ProtectionTarget::Quality(
                "colorless".to_string(),
            )));

        let colorless_source = make_obj();
        let mut green_source = make_obj();
        green_source.color.push(ManaColor::Green);

        assert!(
            protection_prevents_from(&board(), &protected, &colorless_source),
            "protection from colorless must stop a source with no colors"
        );
        assert!(
            !protection_prevents_from(&board(), &protected, &green_source),
            "protection from colorless must not stop a colored source"
        );
    }

    /// CR 702.62a + CR 118.9: `effective_suspend_cost` reads the colored printed
    /// Suspend `[cost]` off-zone (a card in hand), and the single
    /// `effective_keyword_mana_cost` dispatch authority agrees for Suspend while
    /// refusing a compound-cost kind (Flashback) with `None`.
    #[test]
    fn effective_keyword_mana_cost_reads_suspend_and_refuses_flashback() {
        let mut state = GameState::new_two_player(1);
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Suspended Spell".to_string(),
            Zone::Hand,
        );
        let suspend_cost = ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Blue],
        };
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.keywords.push(Keyword::Suspend {
                count: crate::types::keywords::SuspendCount::Fixed(4),
                cost: suspend_cost.clone(),
            });
            obj.base_keywords = obj.keywords.clone();
        }

        assert_eq!(
            effective_suspend_cost(&state, id),
            Some(suspend_cost.clone()),
            "suspend cost must preserve its colored {{1}}{{U}} pips off-zone",
        );
        assert_eq!(
            effective_keyword_mana_cost(&state, id, KeywordKind::Suspend),
            Some(suspend_cost),
            "the dispatch authority must agree with effective_suspend_cost",
        );
        assert_eq!(
            effective_keyword_mana_cost(&state, id, KeywordKind::Flashback),
            None,
            "Flashback (compound-cost kind) must be refused by the single authority",
        );
    }

    /// CR 702.174a + CR 702.174b: the promised [something] is the discriminant that
    /// selects the gift effect ("The specific effect is defined by the [something]
    /// listed"), so `effective_gift_kind` must report which kind was promised — not
    /// merely that Gift is present. The value reaches the casting prompt as
    /// `WaitingFor::OptionalCostChoice`'s `gift_kind`, which is what the client
    /// renders; a blanket `None` would silently strip the promise from the prompt
    /// with no other observable effect.
    #[test]
    fn effective_gift_kind_reports_each_promised_kind() {
        for kind in [
            GiftKind::Card,
            GiftKind::Treasure,
            GiftKind::Food,
            GiftKind::TappedFish,
            GiftKind::ExtraTurn,
        ] {
            let mut state = GameState::new_two_player(1);
            let id = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Gifted Spell".to_string(),
                Zone::Hand,
            );
            {
                let obj = state.objects.get_mut(&id).unwrap();
                obj.keywords.push(Keyword::Gift(kind.clone()));
                obj.base_keywords = obj.keywords.clone();
            }
            assert_eq!(
                effective_gift_kind(&state, id),
                Some(kind.clone()),
                "{kind:?} must survive to the casting prompt",
            );
        }

        // No Gift keyword: the prompt must not claim a promise that wasn't made.
        let mut state = GameState::new_two_player(1);
        let plain = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Plain Spell".to_string(),
            Zone::Hand,
        );
        assert_eq!(
            effective_gift_kind(&state, plain),
            None,
            "an object without Gift must report no promised kind",
        );
    }

    /// CR 702.49: synthesized marker must be classified so it cannot stack via
    /// `ActivateAbility` without paying mana (issue #5338).
    #[test]
    fn ninjutsu_family_marker_ability_is_detected() {
        use crate::types::ability::{AbilityDefinition, AbilityKind, Effect, RuntimeHandler};

        let marker = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::RuntimeHandled {
                handler: RuntimeHandler::NinjutsuFamily,
            },
        )
        .cost(AbilityCost::NinjutsuFamily {
            variant: NinjutsuVariant::Ninjutsu,
            mana_cost: ManaCost::Cost {
                shards: vec![crate::types::mana::ManaCostShard::Blue],
                generic: 0,
            },
        });
        assert!(is_ninjutsu_family_marker_ability(&marker));

        let ordinary = AbilityDefinition::new(AbilityKind::Activated, Effect::Proliferate)
            .cost(AbilityCost::Tap);
        assert!(!is_ninjutsu_family_marker_ability(&ordinary));
    }
}

/// CR 702.16a: protection from a typed object quality is read from the protection
/// source's characteristics and controller (`matching_protection_quality`), live or
/// last-known. These tests pin the matcher's reading of a typed
/// `ProtectionTarget::Filter` and the fingerprint it keys a prevention by.
#[cfg(test)]
mod typed_protection_quality_tests {
    use super::*;
    use crate::game::game_object::GameObject;
    use crate::types::ability::{
        Comparator, ControllerRef, FilterProp, QuantityExpr, TargetFilter, TypeFilter, TypedFilter,
    };
    use crate::types::card_type::{CoreType, Supertype};
    use crate::types::game_state::LKISnapshot;
    use std::collections::HashMap;

    const OWNER: PlayerId = PlayerId(0);
    const OPPONENT: PlayerId = PlayerId(1);

    fn object(id: u64, controller: PlayerId, types: &[CoreType], subtypes: &[&str]) -> GameObject {
        let mut object = GameObject::new(
            ObjectId(id),
            CardId(id),
            controller,
            format!("Object {id}"),
            Zone::Battlefield,
        );
        object.controller = controller;
        object.card_types.core_types = types.to_vec();
        object.card_types.subtypes = subtypes.iter().map(|s| s.to_string()).collect();
        object
    }

    fn quality(filter: TypedFilter) -> ProtectionTarget {
        ProtectionTarget::Filter(TargetFilter::Typed(filter))
    }

    /// "non-Spirit creatures" as the lowering produces it.
    fn non_spirit_creatures() -> TypedFilter {
        TypedFilter {
            type_filters: vec![
                TypeFilter::Creature,
                TypeFilter::Non(Box::new(TypeFilter::Subtype("Spirit".to_string()))),
            ],
            controller: None,
            properties: vec![],
        }
    }

    fn lki(controller: PlayerId, types: &[CoreType], subtypes: &[&str]) -> LKISnapshot {
        LKISnapshot {
            name: "Departed".to_string(),
            token_image_ref: None,
            power: (Some(2)).into(),
            toughness: (Some(2)).into(),
            base_power: (Some(2)).into(),
            base_toughness: (Some(2)).into(),
            mana_value: 2,
            controller,
            owner: controller,
            ring_bearer_of: None,
            card_types: types.to_vec(),
            subtypes: subtypes.iter().map(|s| s.to_string()).collect(),
            supertypes: vec![],
            keywords: vec![],
            colors: vec![],
            chosen_attributes: Vec::new(),
            counters: (HashMap::new()).into(),
            tapped: false,
            is_suspected: false,
            was_prepared: false,
            attachments: Vec::new(),
            intensity: 0,
            produceable_mana_types: Vec::new(),
        }
    }

    fn matches(
        protection: &ProtectionTarget,
        bearer: &GameObject,
        source: ProtectionSourceRef<'_>,
    ) -> Option<MatchedProtectionQuality> {
        let state = GameState::new_two_player(1);
        matching_protection_quality(
            &state,
            protection,
            ProtectionBearer::Object(bearer),
            source,
            None,
        )
    }

    #[test]
    fn typed_quality_matches_the_live_source_by_type_line() {
        let bearer = object(1, OWNER, &[CoreType::Creature], &["Spirit"]);
        let protection = quality(non_spirit_creatures());
        let goblin = object(2, OPPONENT, &[CoreType::Creature], &["Goblin"]);
        let spirit = object(3, OPPONENT, &[CoreType::Creature], &["Spirit"]);
        let artifact = object(4, OPPONENT, &[CoreType::Artifact], &[]);
        assert!(matches(&protection, &bearer, ProtectionSourceRef::Live(&goblin)).is_some());
        assert!(
            matches(&protection, &bearer, ProtectionSourceRef::Live(&spirit)).is_none(),
            "a Spirit is not a non-Spirit creature"
        );
        assert!(
            matches(&protection, &bearer, ProtectionSourceRef::Live(&artifact)).is_none(),
            "a non-creature is outside the 'creatures' head of the quality"
        );
    }

    /// CR 702.73a: a Changeling is every creature type. The layer pass expands it
    /// on the battlefield only; a Changeling source in another zone (a spell on
    /// the stack) carries just the keyword.
    #[test]
    fn a_changeling_source_off_the_battlefield_is_a_spirit() {
        let bearer = object(1, OWNER, &[CoreType::Creature], &["Spirit"]);
        let protection = quality(non_spirit_creatures());
        let mut changeling = object(2, OPPONENT, &[CoreType::Creature], &[]);
        changeling.zone = Zone::Stack;
        changeling.keywords.push(Keyword::Changeling);
        assert!(
            matches(&protection, &bearer, ProtectionSourceRef::Live(&changeling)).is_none(),
            "a Changeling spell counts as a Spirit"
        );
        let mut plain = changeling.clone();
        plain.keywords.clear();
        assert!(
            matches(&protection, &bearer, ProtectionSourceRef::Live(&plain)).is_some(),
            "reach guard: the same source without Changeling is a non-Spirit creature"
        );
        // CR 613.3: on the battlefield the layered subtypes are authoritative, so a
        // Changeling whose types were replaced (Unnatural Selection) is not a Spirit.
        let mut replaced = changeling.clone();
        replaced.zone = Zone::Battlefield;
        replaced.card_types.subtypes = vec!["Bear".to_string()];
        assert!(
            matches(&protection, &bearer, ProtectionSourceRef::Live(&replaced)).is_some(),
            "a battlefield Changeling is read from its layered subtypes"
        );
        // CR 205.3m: Changeling confers creature types only, not artifact types.
        let equipment_quality = quality(TypedFilter {
            type_filters: vec![TypeFilter::Subtype("Equipment".to_string())],
            controller: None,
            properties: vec![],
        });
        assert!(
            matches(
                &equipment_quality,
                &bearer,
                ProtectionSourceRef::Live(&changeling)
            )
            .is_none(),
            "a Changeling is not an Equipment"
        );
    }

    #[test]
    fn typed_quality_reads_supertype_and_color_properties() {
        let bearer = object(1, OWNER, &[CoreType::Creature], &[]);
        let mut legendary = object(2, OPPONENT, &[CoreType::Creature], &[]);
        legendary.card_types.supertypes.push(Supertype::Legendary);
        let plain = object(3, OPPONENT, &[CoreType::Creature], &[]);
        let legendary_creatures = quality(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: None,
            properties: vec![FilterProp::HasSupertype {
                value: Supertype::Legendary,
            }],
        });
        assert!(matches(
            &legendary_creatures,
            &bearer,
            ProtectionSourceRef::Live(&legendary)
        )
        .is_some());
        assert!(matches(
            &legendary_creatures,
            &bearer,
            ProtectionSourceRef::Live(&plain)
        )
        .is_none());
        let snow = quality(TypedFilter {
            type_filters: vec![],
            controller: None,
            properties: vec![FilterProp::HasSupertype {
                value: Supertype::Snow,
            }],
        });
        let mut snow_land = object(4, OPPONENT, &[CoreType::Land], &[]);
        snow_land.card_types.supertypes.push(Supertype::Snow);
        assert!(matches(&snow, &bearer, ProtectionSourceRef::Live(&snow_land)).is_some());
        assert!(matches(&snow, &bearer, ProtectionSourceRef::Live(&plain)).is_none());
    }

    /// CR 108.4a: the `You` axis is read against the bearer's controller at the time
    /// of the question, for a live source and a departed one. `Opponent` needs the
    /// team topology (CR 810), which the stateless check lacks: it matches nothing.
    #[test]
    fn typed_quality_controller_axis_follows_the_bearer() {
        let protection = quality(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: Some(ControllerRef::You),
            properties: vec![],
        });
        let mut bearer = object(1, OWNER, &[CoreType::Creature], &[]);
        let own = object(2, OWNER, &[CoreType::Creature], &[]);
        assert!(matches(&protection, &bearer, ProtectionSourceRef::Live(&own)).is_some());
        let other = object(3, OPPONENT, &[CoreType::Creature], &[]);
        assert!(matches(&protection, &bearer, ProtectionSourceRef::Live(&other)).is_none());
        let departed = lki(OWNER, &[CoreType::Creature], &["Goblin"]);
        assert!(matches(&protection, &bearer, ProtectionSourceRef::Lki(&departed)).is_some());
        // Control change of the bearer: the same source is no longer its controller's.
        bearer.controller = OPPONENT;
        assert!(matches(&protection, &bearer, ProtectionSourceRef::Live(&own)).is_none());
        assert!(matches(&protection, &bearer, ProtectionSourceRef::Lki(&departed)).is_none());
        // A card with no controller (in a graveyard) is controlled by its owner.
        let mut card = object(4, OWNER, &[CoreType::Creature], &[]);
        card.zone = Zone::Graveyard;
        card.owner = OWNER;
        card.controller = OPPONENT;
        bearer.controller = OWNER;
        assert!(
            matches(&protection, &bearer, ProtectionSourceRef::Live(&card)).is_some(),
            "a graveyard card is read as its owner's, not by a stale controller field"
        );
        let opponents = quality(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: Some(ControllerRef::Opponent),
            properties: vec![],
        });
        assert!(
            matches(&opponents, &bearer, ProtectionSourceRef::Live(&other)).is_none(),
            "the Opponent axis is not team-aware here, so it is never read"
        );
    }

    #[test]
    fn typed_quality_reads_last_known_information_and_fails_closed_without_it() {
        let bearer = object(1, OWNER, &[CoreType::Creature], &[]);
        let protection = quality(non_spirit_creatures());
        let goblin = lki(OPPONENT, &[CoreType::Creature], &["Goblin"]);
        let spirit = lki(OPPONENT, &[CoreType::Creature], &["Spirit"]);
        assert!(matches(&protection, &bearer, ProtectionSourceRef::Lki(&goblin)).is_some());
        assert!(matches(&protection, &bearer, ProtectionSourceRef::Lki(&spirit)).is_none());
        assert!(
            matches(&protection, &bearer, ProtectionSourceRef::NameOnly).is_none(),
            "with no characteristics known a negated quality must not match"
        );
    }

    /// CR 702.16a: a quality part the protection check cannot read from the source
    /// never matches (the coverage fence flags the same shapes).
    #[test]
    fn typed_quality_with_an_unreadable_part_matches_nothing() {
        let bearer = object(1, OWNER, &[CoreType::Creature], &[]);
        let source = object(2, OPPONENT, &[CoreType::Creature], &["Goblin"]);
        // Safety-shape fixtures, not printed counter-protection claims. The
        // nearest printed intrinsic quality is Ronom Hulk's "Protection from snow".
        // Counters are unsupported by this reader, even though LKI stores them.
        let counters = FilterProp::Counters {
            counters: crate::types::counter::CounterMatch::OfType(
                crate::types::counter::CounterType::Plus1Plus1,
            ),
            comparator: Comparator::GE,
            count: QuantityExpr::Fixed { value: 1 },
        };
        let snow = FilterProp::HasSupertype {
            value: Supertype::Snow,
        };
        let not_counters = FilterProp::Not {
            prop: Box::new(counters.clone()),
        };
        let nonsnow = FilterProp::Not {
            prop: Box::new(snow.clone()),
        };
        for (properties, expected) in [
            (vec![counters], false),
            (vec![not_counters.clone()], false),
            (vec![nonsnow.clone()], true),
            (
                vec![FilterProp::AnyOf {
                    props: vec![snow.clone(), not_counters],
                }],
                false,
            ),
            (
                vec![FilterProp::AnyOf {
                    props: vec![snow, nonsnow],
                }],
                true,
            ),
        ] {
            let protection = quality(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                controller: None,
                properties,
            });
            assert_eq!(
                matches(&protection, &bearer, ProtectionSourceRef::Live(&source)).is_some(),
                expected,
                "unreadable predicates must not become true through negation: {protection:?}"
            );
        }
        let any = ProtectionTarget::Filter(TargetFilter::Any);
        assert!(matches(&any, &bearer, ProtectionSourceRef::Live(&source)).is_none());
        for (head, expected) in [
            (TypeFilter::Creature, true),
            (TypeFilter::Card, false),
            (TypeFilter::Non(Box::new(TypeFilter::Card)), false),
            (TypeFilter::Non(Box::new(TypeFilter::Land)), true),
        ] {
            let protection = quality(TypedFilter {
                type_filters: vec![head],
                controller: None,
                properties: vec![],
            });
            assert_eq!(
                matches(&protection, &bearer, ProtectionSourceRef::Live(&source)).is_some(),
                expected,
                "unreadable type heads must fail closed: {protection:?}"
            );
        }
    }

    /// The fingerprint keys one prevention application per quality: two typed
    /// qualities key differently, and a mana-value-only filter keeps the key it
    /// had before typed qualities existed.
    #[test]
    fn typed_quality_fingerprints_split_and_mana_value_keys_are_stable() {
        let bearer = object(1, OWNER, &[CoreType::Creature], &[]);
        let mut source = object(2, OPPONENT, &[CoreType::Creature], &["Goblin"]);
        source.card_types.supertypes.push(Supertype::Legendary);
        let non_spirit = quality(non_spirit_creatures());
        let legendary = quality(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: None,
            properties: vec![FilterProp::HasSupertype {
                value: Supertype::Legendary,
            }],
        });
        let a = matches(&non_spirit, &bearer, ProtectionSourceRef::Live(&source));
        let b = matches(&legendary, &bearer, ProtectionSourceRef::Live(&source));
        assert!(a.is_some() && b.is_some());
        assert_ne!(a, b, "distinct qualities must not share a key");
        assert_eq!(
            a,
            Some(MatchedProtectionQuality::Filter(fnv1a_64(
                br#""Creature"{"Non":{"Subtype":"Spirit"}}"#
            ))),
            "changing the fingerprint sink must not change a typed key"
        );

        let mana_value = quality(TypedFilter {
            type_filters: vec![],
            controller: None,
            properties: vec![FilterProp::Cmc {
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 3 },
            }],
        });
        let expected = [3u8]
            .into_iter()
            .chain(3i32.to_le_bytes())
            .fold(FNV1A64_OFFSET, fnv1a_feed);
        assert_eq!(
            matches(&mana_value, &bearer, ProtectionSourceRef::Live(&source)),
            Some(MatchedProtectionQuality::Filter(expected)),
            "the mana-value key is the (comparator, threshold) fingerprint, unchanged"
        );
    }

    /// CR 702.16a: a player bearer reads the same typed quality; "creatures you
    /// control" is relative to that player.
    #[test]
    fn typed_quality_applies_to_a_player_bearer() {
        let state = GameState::new_two_player(1);
        let own_creatures = quality(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: Some(ControllerRef::You),
            properties: vec![],
        });
        let source = object(2, OWNER, &[CoreType::Creature], &["Goblin"]);
        assert!(source_matches_protection_target_for_player(
            &state,
            &own_creatures,
            OWNER,
            &source
        ));
        assert!(!source_matches_protection_target_for_player(
            &state,
            &own_creatures,
            OPPONENT,
            &source
        ));
    }

    /// CR 608.2h: a departed source answers every axis of a typed quality from its
    /// last-known information, not just its type line and controller: supertypes,
    /// the Changeling keyword (CR 702.73a) and mana value (CR 202.3). The paired
    /// plain source is the control that each axis can fail.
    #[test]
    fn typed_quality_reads_every_axis_of_a_departed_source_from_last_known_information() {
        let bearer = object(1, OWNER, &[CoreType::Creature], &["Spirit"]);
        let legendary_creatures = quality(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: None,
            properties: vec![FilterProp::HasSupertype {
                value: Supertype::Legendary,
            }],
        });
        let mana_value_at_least_3 = quality(TypedFilter {
            type_filters: vec![],
            controller: None,
            properties: vec![FilterProp::Cmc {
                comparator: Comparator::GE,
                value: QuantityExpr::Fixed { value: 3 },
            }],
        });
        let mana_value_at_most_2 = quality(TypedFilter {
            type_filters: vec![],
            controller: None,
            properties: vec![FilterProp::Cmc {
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 2 },
            }],
        });
        let non_spirit = quality(non_spirit_creatures());

        let mut departed = lki(OPPONENT, &[CoreType::Creature], &[]);
        departed.supertypes = vec![Supertype::Legendary];
        departed.keywords = vec![Keyword::Changeling];
        departed.mana_value = 3;
        let last_known = ProtectionSourceRef::Lki(&departed);
        assert!(matches(&legendary_creatures, &bearer, last_known).is_some());
        assert!(
            matches(&non_spirit, &bearer, last_known).is_some(),
            "a last-known source answers from the subtypes it had at exit, not its keyword"
        );
        assert!(matches(&mana_value_at_least_3, &bearer, last_known).is_some());
        assert!(matches(&mana_value_at_most_2, &bearer, last_known).is_none());

        // Control: the same source with none of those characteristics (mana value 2).
        let plain = lki(OPPONENT, &[CoreType::Creature], &[]);
        let plain = ProtectionSourceRef::Lki(&plain);
        assert!(matches(&legendary_creatures, &bearer, plain).is_none());
        assert!(matches(&non_spirit, &bearer, plain).is_some());
        assert!(matches(&mana_value_at_least_3, &bearer, plain).is_none());
        assert!(matches(&mana_value_at_most_2, &bearer, plain).is_some());
    }

    /// CR 608.2h: with only the event's name left there is no characteristic to read,
    /// so a quality that a missing characteristic would satisfy by default (a negated
    /// type, a bare controller axis) must not match. The live nonland source is the
    /// control that the same qualities do match a known source.
    #[test]
    fn typed_quality_never_matches_a_name_only_source() {
        let bearer = object(1, OWNER, &[CoreType::Creature], &[]);
        let nonland = quality(TypedFilter {
            type_filters: vec![TypeFilter::Non(Box::new(TypeFilter::Land))],
            controller: None,
            properties: vec![],
        });
        let yours = quality(TypedFilter {
            type_filters: vec![],
            controller: Some(ControllerRef::You),
            properties: vec![],
        });
        let source = object(2, OWNER, &[CoreType::Creature], &[]);
        for protection in [&nonland, &yours] {
            assert!(matches(protection, &bearer, ProtectionSourceRef::Live(&source)).is_some());
            assert!(
                matches(protection, &bearer, ProtectionSourceRef::NameOnly).is_none(),
                "a name-only source has no characteristics or controller to satisfy {protection:?}"
            );
        }
    }

    /// CR 105 + CR 205.4: the colour, colour-count, negated-supertype and
    /// combinator properties of a typed quality read the source's own
    /// characteristics. Each arm has a positive source and a paired negative.
    #[test]
    fn typed_quality_reads_color_supertype_and_combinator_properties() {
        use crate::types::mana::ManaColor;

        let bearer = object(1, OWNER, &[CoreType::Creature], &[]);
        let mut red = object(2, OPPONENT, &[CoreType::Creature], &[]);
        red.color = vec![ManaColor::Red];
        let mut white = object(3, OPPONENT, &[CoreType::Creature], &[]);
        white.color = vec![ManaColor::White];
        let mut red_white = object(4, OPPONENT, &[CoreType::Creature], &[]);
        red_white.color = vec![ManaColor::Red, ManaColor::White];
        let colorless = object(5, OPPONENT, &[CoreType::Creature], &[]);
        let mut legendary = object(6, OPPONENT, &[CoreType::Creature], &[]);
        legendary.card_types.supertypes.push(Supertype::Legendary);

        let by_prop = |prop: FilterProp| {
            quality(TypedFilter {
                type_filters: vec![],
                controller: None,
                properties: vec![prop],
            })
        };
        let read = |protection: &ProtectionTarget, source: &GameObject| {
            matches(protection, &bearer, ProtectionSourceRef::Live(source)).is_some()
        };
        let has_red = by_prop(FilterProp::HasColor {
            color: ManaColor::Red,
        });
        assert!(read(&has_red, &red) && read(&has_red, &red_white));
        assert!(!read(&has_red, &white) && !read(&has_red, &colorless));
        let not_red = by_prop(FilterProp::NotColor {
            color: ManaColor::Red,
        });
        assert!(read(&not_red, &white) && read(&not_red, &colorless));
        assert!(!read(&not_red, &red) && !read(&not_red, &red_white));
        let multicolored = by_prop(FilterProp::ColorCount {
            comparator: Comparator::GE,
            count: 2,
        });
        assert!(read(&multicolored, &red_white));
        assert!(!read(&multicolored, &red) && !read(&multicolored, &colorless));
        let nonlegendary = by_prop(FilterProp::NotSupertype {
            value: Supertype::Legendary,
        });
        assert!(read(&nonlegendary, &red));
        assert!(!read(&nonlegendary, &legendary));
        let red_or_white = by_prop(FilterProp::AnyOf {
            props: vec![
                FilterProp::HasColor {
                    color: ManaColor::Red,
                },
                FilterProp::HasColor {
                    color: ManaColor::White,
                },
            ],
        });
        assert!(read(&red_or_white, &red) && read(&red_or_white, &white));
        assert!(!read(&red_or_white, &colorless));
        let not_has_red = by_prop(FilterProp::Not {
            prop: Box::new(FilterProp::HasColor {
                color: ManaColor::Red,
            }),
        });
        assert!(read(&not_has_red, &white) && read(&not_has_red, &colorless));
        assert!(!read(&not_has_red, &red));
    }

    /// CR 108.4a: "creatures you control" reads the source's controller against the
    /// bearer's; the opponent's creature is the paired negative.
    #[test]
    fn typed_quality_controller_you_axis_matches_only_the_bearers_side() {
        let bearer = object(1, OWNER, &[CoreType::Creature], &[]);
        let protection = quality(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: Some(ControllerRef::You),
            properties: vec![],
        });
        let own = object(2, OWNER, &[CoreType::Creature], &[]);
        let foreign = object(3, OPPONENT, &[CoreType::Creature], &[]);
        assert!(matches(&protection, &bearer, ProtectionSourceRef::Live(&own)).is_some());
        assert!(matches(&protection, &bearer, ProtectionSourceRef::Live(&foreign)).is_none());
    }

    /// CR 110.1: "permanents" names only a source on the battlefield; the same card
    /// on the stack or in a graveyard is not a permanent.
    #[test]
    fn typed_quality_permanent_head_needs_a_source_on_the_battlefield() {
        let bearer = object(1, OWNER, &[CoreType::Creature], &[]);
        let protection = quality(TypedFilter {
            type_filters: vec![TypeFilter::Permanent],
            controller: None,
            properties: vec![],
        });
        let mut source = object(2, OPPONENT, &[CoreType::Creature], &[]);
        assert!(matches(&protection, &bearer, ProtectionSourceRef::Live(&source)).is_some());
        for zone in [Zone::Stack, Zone::Graveyard] {
            source.zone = zone;
            assert!(
                matches(&protection, &bearer, ProtectionSourceRef::Live(&source)).is_none(),
                "a source in {zone:?} is not a permanent"
            );
        }
    }

    /// CR 110.4c: a permanent that has lost all its permanent types is still a
    /// permanent, so "permanents" still names it.
    #[test]
    fn typed_quality_permanent_head_counts_a_battlefield_source_with_no_permanent_type() {
        let bearer = object(1, OWNER, &[CoreType::Creature], &[]);
        let protection = quality(TypedFilter {
            type_filters: vec![TypeFilter::Permanent],
            controller: None,
            properties: vec![],
        });
        let source = object(2, OPPONENT, &[], &[]);
        assert_eq!(source.zone, Zone::Battlefield);
        assert!(matches(&protection, &bearer, ProtectionSourceRef::Live(&source)).is_some());
        assert!(matches(&protection, &bearer, ProtectionSourceRef::NameOnly).is_none());
    }
}

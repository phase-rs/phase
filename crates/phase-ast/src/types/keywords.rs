use std::convert::Infallible;
use std::fmt;
use std::num::NonZeroI32;
use std::str::FromStr;

use nom::branch::alt;
use nom::bytes::complete::{tag, tag_no_case, take_till, take_till1};
use nom::character::complete::{char, digit1, multispace0, multispace1, one_of, space1};
use nom::combinator::{all_consuming, eof, map_res, not, opt, peek, recognize, value};
use nom::multi::many1;
use nom::sequence::{delimited, preceded, terminated};
use nom::Parser;
use serde::{Deserialize, Serialize};

#[cfg(test)]
use super::ability::ControllerRef;
use super::ability::{
    AbilityCost, ActivationRestriction, CardSelectionMode, Comparator, CostObjectCount,
    CostReduction, FilterProp, QuantityExpr, QuantityRef, TargetFilter, TypeFilter, TypedFilter,
};
use super::card_type::CoreType;
use super::counter::{parse_counter_type, CounterType};
use super::mana::{ManaColor, ManaCost};
use super::player::PlayerId;
use super::text_grammar::{
    parse_companion_creature_restriction, parse_dash_separator, parse_number, OracleError,
};

pub use super::text_grammar::craft_materials_default;

/// CR 702.56a: The cost of one Replicate payment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ReplicateCost {
    Mana(ManaCost),
    #[serde(with = "replicate_tap_one")]
    TapOne(Box<TargetFilter>),
    #[serde(with = "replicate_pay_energy")]
    PayEnergy(ReplicateEnergy),
}

/// A positive fixed energy amount representable by the normal cost machinery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "i32", into = "i32")]
pub struct ReplicateEnergy(NonZeroI32);

impl ReplicateEnergy {
    pub fn new(amount: i32) -> Option<Self> {
        NonZeroI32::new(amount)
            .filter(|value| value.get() > 0)
            .map(Self)
    }

    pub fn get(self) -> i32 {
        self.0.get()
    }
}

impl TryFrom<i32> for ReplicateEnergy {
    type Error = &'static str;

    fn try_from(amount: i32) -> Result<Self, Self::Error> {
        Self::new(amount).ok_or("Replicate energy must be positive")
    }
}

impl From<ReplicateEnergy> for i32 {
    fn from(amount: ReplicateEnergy) -> Self {
        amount.get()
    }
}

mod replicate_tap_one {
    use crate::types::ability::TapOneDisplay;

    use super::{Deserialize, Serialize, TargetFilter};

    #[derive(Serialize)]
    #[serde(tag = "type")]
    enum DisplayPayload<'a> {
        TapOne {
            filter: &'a TargetFilter,
            #[serde(skip_serializing_if = "Option::is_none")]
            tap_display: Option<TapOneDisplay<'a>>,
        },
    }

    #[derive(Deserialize)]
    #[serde(tag = "type")]
    enum Payload {
        TapOne { filter: Box<TargetFilter> },
    }

    pub(super) fn serialize<S: serde::Serializer>(
        filter: &TargetFilter,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        DisplayPayload::TapOne {
            filter,
            // CR 701.26a: Replicate's TapOne cost is tap-direction only.
            tap_display: TapOneDisplay::from_filter(filter),
        }
        .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Box<TargetFilter>, D::Error> {
        let Payload::TapOne { filter } = Payload::deserialize(deserializer)?;
        Ok(filter)
    }
}

mod replicate_pay_energy {
    use super::{Deserialize, ReplicateEnergy, Serialize};

    #[derive(Serialize, Deserialize)]
    #[serde(tag = "type")]
    enum Payload {
        PayEnergy { amount: ReplicateEnergy },
    }

    pub(super) fn serialize<S: serde::Serializer>(
        amount: &ReplicateEnergy,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        Payload::PayEnergy { amount: *amount }.serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<ReplicateEnergy, D::Error> {
        let Payload::PayEnergy { amount } = Payload::deserialize(deserializer)?;
        Ok(amount)
    }
}

#[cfg(test)]
mod replicate_codec_tests {
    use super::*;
    use crate::types::statics::StaticMode;
    use serde_json::json;

    #[test]
    fn legacy_replicate_mana_keeps_its_wire_shape_and_text_price() {
        let priced = json!({"Replicate": {"type": "Cost", "shards": ["Red"], "generic": 1}});
        let keyword: Keyword = serde_json::from_value(priced.clone()).unwrap();
        assert_eq!(serde_json::to_value(&keyword).unwrap(), priced);
        for spelling in ["replicate {1}{R}", "Replicate:{1}{R}", "Replicate:1R"] {
            assert_eq!(
                serde_json::from_value::<Keyword>(json!(spelling)).unwrap(),
                keyword
            );
        }
        let grant = json!({
            "CastWithKeyword": {"keyword": {"Replicate": {"type": "SelfManaCost"}}}
        });
        let mode: StaticMode = serde_json::from_value(grant.clone()).unwrap();
        assert_eq!(
            mode,
            StaticMode::CastWithKeyword {
                keyword: Keyword::Replicate(ReplicateCost::Mana(ManaCost::SelfManaCost)),
            }
        );
        assert_eq!(serde_json::to_value(mode).unwrap(), grant);
        assert_eq!(
            "replicate {0}".parse::<Keyword>().unwrap(),
            Keyword::Replicate(ReplicateCost::Mana(ManaCost::zero()))
        );
        for spelling in [
            "replicate",
            "replicate {E}",
            "replicate {1}{R} extra",
            "replicate:4294967296",
            "replicate:4294967295R1",
            "replicate:S",
        ] {
            assert!(matches!(
                spelling.parse::<Keyword>().unwrap(),
                Keyword::Unknown(_)
            ));
        }
    }

    #[test]
    fn non_mana_replicate_wire_is_disjoint_and_requires_positive_fixed_energy() {
        let filter = TargetFilter::Typed(
            TypedFilter::new(TypeFilter::Subtype("Dalek".into())).controller(ControllerRef::You),
        );
        let creature_filter = TargetFilter::Typed(
            TypedFilter::new(TypeFilter::Creature).controller(ControllerRef::You),
        );
        for (keyword, payload) in [
            (
                Keyword::Replicate(ReplicateCost::TapOne(Box::new(filter.clone()))),
                json!({
                    "type": "TapOne",
                    "filter": filter,
                    "tap_display": {"type": "ControlledSubtype", "subtype": "Dalek"},
                }),
            ),
            (
                Keyword::Replicate(ReplicateCost::TapOne(Box::new(creature_filter.clone()))),
                json!({
                    "type": "TapOne",
                    "filter": creature_filter,
                    "tap_display": {"type": "Creature"},
                }),
            ),
            (
                Keyword::Replicate(ReplicateCost::PayEnergy(ReplicateEnergy::new(3).unwrap())),
                json!({"type": "PayEnergy", "amount": 3}),
            ),
        ] {
            let wire = json!({"Replicate": payload});
            assert_eq!(serde_json::to_value(&keyword).unwrap(), wire);
            assert_eq!(serde_json::from_value::<Keyword>(wire).unwrap(), keyword);
        }
        for payload in [
            json!({"type": "TapTwo", "filter": filter}),
            json!({"type": "TapOne"}),
            json!({"type": "PayEnergy", "amount": 0}),
            json!({"type": "PayEnergy", "amount": -1}),
            json!({"type": "PayEnergy", "amount": 2147483648u32}),
            json!({"type": "PayEnergy", "amount": {"type": "X"}}),
        ] {
            assert!(serde_json::from_value::<Keyword>(json!({"Replicate": payload})).is_err());
        }
    }

    #[test]
    fn replicate_tap_one_non_creature_filter_omits_tap_display() {
        let artifact_filter = TargetFilter::Typed(
            TypedFilter::new(TypeFilter::Artifact).controller(ControllerRef::You),
        );
        let keyword = Keyword::Replicate(ReplicateCost::TapOne(Box::new(artifact_filter.clone())));
        let wire = serde_json::to_value(&keyword).unwrap();
        assert_eq!(
            wire,
            json!({"Replicate": {"type": "TapOne", "filter": artifact_filter}})
        );
        assert_eq!(serde_json::from_value::<Keyword>(wire).unwrap(), keyword);
    }

    #[test]
    fn generic_tap_payment_gains_a_display_descriptor_on_round_trip() {
        let legacy = json!({
            "type": "TapCreatures",
            "count": 1,
            "filter": {"type": "Typed", "type_filters": ["Creature"], "controller": "You"}
        });
        let cost: AbilityCost = serde_json::from_value(legacy).unwrap();
        let payment = serde_json::to_value(&cost).unwrap();
        assert_eq!(payment["tap_display"], json!({"type": "Creature"}));
        assert_eq!(
            serde_json::from_value::<AbilityCost>(payment).unwrap(),
            cost
        );
    }

    #[test]
    fn legacy_tap_x_sentinel_is_refused_and_numeric_blight_decodes() {
        // CR 107.3a + CR 107.3f: a bare legacy tap-X sentinel can't say whether
        // X was announced or chosen at resolution, so the cost refuses it.
        let tap = serde_json::from_value::<AbilityCost>(json!({
            "type": "TapCreatures",
            "count": u32::MAX,
            "filter": { "type": "Typed", "type_filters": ["Creature"], "controller": "You" }
        }));
        assert!(tap.is_err());
        let blight: AbilityCost =
            serde_json::from_value(json!({"type": "Blight", "count": 2})).unwrap();
        assert_eq!(
            blight,
            AbilityCost::Blight {
                count: crate::types::ability::BlightCount::Fixed(2)
            }
        );
    }
}

/// CR 702.34a: Flashback cost — either a mana cost or a non-mana cost
/// (e.g., "Tap three untapped white creatures you control").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum FlashbackCost {
    Mana(ManaCost),
    NonMana(AbilityCost),
}

/// CR 702.128a + CR 602.1a: Embalm cost — either a mana cost ("Embalm {3}{W}")
/// or a non-mana/composite cost ("Embalm—{2}{W}{W}, Discard a card."). Mirrors
/// `CyclingCost`/`FlashbackCost` so a composite non-mana cost composes through
/// the existing `AbilityCost::Composite` activated-ability pipeline in
/// `database::embalm_eternalize::token_copy_ability`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum EmbalmCost {
    Mana(ManaCost),
    NonMana(AbilityCost),
}

/// CR 702.129a + CR 602.1a: Eternalize cost — either a mana cost or a
/// non-mana/composite cost ("Eternalize—{3}{U}{U}, Discard a card." — the
/// Champion of Wits family). Mirrors `EmbalmCost`/`CyclingCost`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum EternalizeCost {
    Mana(ManaCost),
    NonMana(AbilityCost),
}

/// CR 702.29a: Cycling cost — either a mana cost or a non-mana cost
/// (e.g., Street Wraith's "Pay 2 life"). Mirrors `FlashbackCost` so the
/// synthesis in `database::synthesis::synthesize_cycling` can route
/// composite non-mana costs through the existing `AbilityCost::Composite`
/// activated-ability pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum CyclingCost {
    Mana(ManaCost),
    NonMana(AbilityCost),
}

/// CR 702.27a: Buyback cost — the optional additional cost a player may pay
/// as they cast a spell with Buyback. Most Buyback cards use a pure mana cost
/// (e.g., Capsize "Buyback {3}") but some use a non-mana cost (Constant Mists
/// "Buyback—Sacrifice a land"). Mirrors `FlashbackCost` so non-mana costs
/// compose through the existing `AbilityCost` pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum BuybackCost {
    Mana(ManaCost),
    NonMana(AbilityCost),
}

/// CR 702.74a + CR 118.9: Evoke cost — the alternative cost a player may pay
/// in place of the spell's mana cost. Original Lorwyn Evoke used pure mana
/// costs (e.g., Mulldrifter "Evoke {3}{U}"); the Modern Horizons 2 elemental
/// cycle (Solitude, Endurance, Grief, Subtlety, Fury) introduced non-mana
/// evoke ("Evoke—Exile a [color] card from your hand."). Mirrors
/// `FlashbackCost`/`BuybackCost`/`CyclingCost` so non-mana costs compose
/// through the existing `AbilityCost` pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum EvokeCost {
    Mana(ManaCost),
    NonMana(AbilityCost),
}

/// CR 702.30a: Echo cost — either a mana cost (Urza-block / errata cards, e.g.
/// Orcish Hellraiser "Echo {R}") or a non-mana cost ("Echo—Discard a card" on
/// Rakdos Headliner, Deepcavern Imp). Mirrors `EvokeCost`/`BuybackCost`/
/// `CyclingCost`/`FlashbackCost` so non-mana costs compose through the existing
/// `AbilityCost` unless-pay pipeline in `build_echo_trigger`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum EchoCost {
    Mana(ManaCost),
    NonMana(AbilityCost),
}

/// CR 702.42a: Entwine cost — pay additional cost to choose all modes of a modal spell.
/// Most Entwine cards use a pure mana cost (e.g., Journey of Discovery "Entwine {2}{G}"),
/// but some use non-mana costs (e.g., Solar Tide "Entwine—Sacrifice two lands.").
/// Mirrors `EvokeCost`/`FlashbackCost`/`CyclingCost` so the non-mana portion
/// composes through the existing `AbilityCost` / `pay_additional_cost` pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", from = "EntwineCostWire")]
pub enum EntwineCost {
    Mana(ManaCost),
    NonMana(AbilityCost),
}

/// Deserialization shape for `EntwineCost`. Entwine was previously stored as a
/// bare `ManaCost`; previously exported card data (and fixtures) still carry
/// that form, so it is read as `EntwineCost::Mana`. Serialization always emits
/// the tagged `Mana`/`NonMana` wrapper.
#[derive(Deserialize)]
#[serde(untagged)]
enum EntwineCostWire {
    Tagged(EntwineCostTagged),
    LegacyMana(ManaCost),
}

#[derive(Deserialize)]
#[serde(tag = "type", content = "data")]
enum EntwineCostTagged {
    Mana(ManaCost),
    NonMana(AbilityCost),
}

impl From<EntwineCostWire> for EntwineCost {
    fn from(wire: EntwineCostWire) -> Self {
        match wire {
            EntwineCostWire::Tagged(EntwineCostTagged::Mana(cost))
            | EntwineCostWire::LegacyMana(cost) => EntwineCost::Mana(cost),
            EntwineCostWire::Tagged(EntwineCostTagged::NonMana(cost)) => EntwineCost::NonMana(cost),
        }
    }
}

/// CR 702.37a + CR 702.37e: Morph cost — either a mana cost (most morph cards,
/// e.g. Exalted Angel "{2}{W}{W}") or a non-mana cost (Fathom Seer "Return two
/// Islands you control to their owner's hand", Gathan Raiders "Discard a card",
/// Zombie Cutthroat "Pay 5 life", Ruthless Ripper "Reveal a black card in your
/// hand"). Mirrors `EvokeCost`/`BuybackCost`/`CyclingCost`/`EchoCost` so non-mana
/// costs compose through the existing `AbilityCost` pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum MorphCost {
    Mana(ManaCost),
    NonMana(AbilityCost),
}

impl From<ManaCost> for MorphCost {
    fn from(cost: ManaCost) -> Self {
        Self::Mana(cost)
    }
}

impl From<AbilityCost> for MorphCost {
    fn from(cost: AbilityCost) -> Self {
        Self::NonMana(cost)
    }
}

impl MorphCost {
    /// CR 702.37e: Returns true if the morph cost is supported by the engine.
    pub fn is_supported(&self) -> bool {
        match self {
            Self::Mana(_) => true,
            Self::NonMana(cost) => is_ability_cost_supported_for_morph(cost),
        }
    }
}

/// CR 702.37e + CR 118.1: Supported non-mana cost shapes for morph: ReturnToHand,
/// Discard (chosen from hand only), PayLife, Reveal, Sacrifice (fixed count only),
/// and Mana. Aggregate sacrifice requirements and random/source-card discards are
/// rejected until prompt semantics exist. Composite is suppressed until
/// transaction rollback / pause continuations are implemented.
pub fn is_ability_cost_supported_for_morph(cost: &AbilityCost) -> bool {
    match cost {
        AbilityCost::ReturnToHand { .. } => true,
        // CR 107.3d: a morph cost's X is chosen immediately before paying it, but
        // variable non-mana morph costs are not supported yet, so only fixed
        // counts are accepted.
        AbilityCost::Discard {
            count,
            selection,
            self_scope,
            ..
        } => {
            matches!(count, QuantityExpr::Fixed { .. })
                && !self_scope.is_source_card()
                && *selection != CardSelectionMode::Random
        }
        AbilityCost::PayLife { amount } => matches!(amount, QuantityExpr::Fixed { .. }),
        // CR 107.3d: variable non-mana morph costs are not supported yet (the
        // turn-face-up flow has no X choice for non-mana counts), so a symbolic
        // reveal count is unsupported rather than read as 0.
        AbilityCost::Reveal { count, .. } => matches!(count, QuantityExpr::Fixed { .. }),
        AbilityCost::Sacrifice(cost) => cost.requirement.fixed_count().is_some(),
        AbilityCost::Mana { .. } => true,
        AbilityCost::ManaDynamic { .. }
        | AbilityCost::Tap
        | AbilityCost::Untap
        | AbilityCost::Loyalty { .. }
        | AbilityCost::Exile { .. }
        | AbilityCost::ExileMaterials { .. }
        | AbilityCost::CollectEvidence { .. }
        | AbilityCost::ExileWithAggregate { .. }
        | AbilityCost::TapCreatures { .. }
        | AbilityCost::RemoveCounter { .. }
        | AbilityCost::PayEnergy { .. }
        | AbilityCost::PaySpeed { .. }
        | AbilityCost::Unattach
        | AbilityCost::UnattachFrom { .. }
        | AbilityCost::Mill { .. }
        | AbilityCost::Exert
        | AbilityCost::Blight { .. }
        | AbilityCost::Behold { .. }
        | AbilityCost::Composite { .. }
        | AbilityCost::OneOf { .. }
        | AbilityCost::Waterbend { .. }
        | AbilityCost::NinjutsuFamily { .. }
        | AbilityCost::EffectCost { .. }
        | AbilityCost::PerCounter { .. }
        | AbilityCost::KeywordCostOfCastSpell { .. }
        | AbilityCost::GetPlayerCounters { .. }
        | AbilityCost::SayPhrase { .. }
        | AbilityCost::Unimplemented { .. } => false,
    }
}

/// CR 702.103a + CR 118.9: Bestow cost — the alternative cost paid to cast the
/// card as an Aura. Classic Theros bestow uses a pure mana cost (e.g. Boon Satyr
/// "Bestow {3}{G}{G}"). Murders at Karlov Manor reprints introduced compound
/// bestow costs with a non-mana rider ("Bestow—{R}, Collect evidence 6." on
/// Detective's Phoenix), where the residual non-mana sub-cost is paid alongside
/// the mana sub-cost. Mirrors `EvokeCost`/`FlashbackCost`/`CyclingCost` so the
/// non-mana portion composes through the existing `AbilityCost` /
/// `pay_additional_cost` pipeline. `split_bestow_cost_components` (casting.rs)
/// separates the mana sub-cost (paid via the normal mana flow, CR 601.2g) from
/// the residual non-mana sub-cost (paid via `pay_additional_cost`, CR 601.2h).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum BestowCost {
    Mana(ManaCost),
    NonMana(AbilityCost),
}

/// CR 702.152a + CR 118.9: Blitz cost — the alternative cost paid to cast the
/// card with blitz. The Streets of New Capenna cycle uses a pure mana cost
/// ("Blitz {1}{R}" on Caldaia Guardian), delivered via MTGJSON's keywords array.
/// Later printings introduced compound blitz costs with a non-mana rider
/// ("Blitz—{2}{B}{B}, Pay 2 life." on Tenacious Underdog; "Blitz—{2}{R}{R},
/// Discard a card." on Sabin, Master Monk), where the residual non-mana sub-cost
/// is paid alongside the mana sub-cost. Mirrors `BestowCost`/`EvokeCost`/
/// `FlashbackCost` so the non-mana portion composes through the existing
/// `AbilityCost` / `pay_additional_cost` pipeline.
/// `split_blitz_cost_components` (casting.rs) separates the mana sub-cost (paid
/// via the normal mana flow, CR 601.2g) from the residual non-mana sub-cost
/// (paid via `pay_additional_cost`, CR 601.2h).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum BlitzCost {
    Mana(ManaCost),
    NonMana(AbilityCost),
}

/// CR 702.119a-b: Emerge's mana cost and the permanent quality required for
/// its sacrifice cost. Ordinary emerge sacrifices a creature; "emerge from
/// [quality]" uses the printed permanent filter instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmergeCost {
    pub mana_cost: ManaCost,
    pub sacrifice_filter: TargetFilter,
}

impl EmergeCost {
    pub fn creature(mana_cost: ManaCost) -> Self {
        Self {
            mana_cost,
            sacrifice_filter: TargetFilter::Typed(TypedFilter::creature()),
        }
    }

    pub fn from_quality(mana_cost: ManaCost, sacrifice_filter: TargetFilter) -> Self {
        Self {
            mana_cost,
            sacrifice_filter,
        }
    }
}

impl Default for EmergeCost {
    fn default() -> Self {
        Self::creature(ManaCost::default())
    }
}

/// CR 702.138a + CR 118.9 + CR 601.2f-h: Escape cost — an alternative cost paid
/// to cast a card from the graveyard (CR 702.138a). Almost always a compound
/// cost: a mana sub-cost plus "Exile N other cards from your graveyard". A few
/// cards add further sub-costs (e.g. Lunar Hatchling: "Exile a land you control,
/// Exile five other cards from your graveyard"). Mirrors
/// `EvokeCost`/`FlashbackCost`/`BestowCost` so the compound cost composes through
/// `AbilityCost::Composite` and is split at runtime by `split_escape_cost_components`
/// (casting.rs): the mana sub-cost is paid via the normal mana flow (CR 601.2g)
/// and the residual exile sub-cost(s) via `pay_additional_cost` (CR 601.2h).
/// Exiling permanents/cards as a cost is CR 701.13 (exile), NOT CR 701.21
/// (sacrifice) — no sacrifice/death triggers fire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum EscapeCost {
    Mana(ManaCost),
    NonMana(AbilityCost),
}

/// Discriminant-level keyword identity used when the Oracle text refers to a keyword class
/// without caring about its parameter payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum KeywordKind {
    Flying,
    FirstStrike,
    DoubleStrike,
    Trample,
    TrampleOverPlaneswalkers,
    Deathtouch,
    Lifelink,
    Vigilance,
    Haste,
    Reach,
    Defender,
    Menace,
    Indestructible,
    Hexproof,
    Shroud,
    Flash,
    Fear,
    Intimidate,
    Skulk,
    Shadow,
    Horsemanship,
    Wither,
    Infect,
    Afflict,
    Prowess,
    Undying,
    Persist,
    Cascade,
    Exalted,
    Flanking,
    Evolve,
    Extort,
    Exploit,
    Explore,
    Ascend,
    Storied,
    StartYourEngines,
    Dredge,
    Modular,
    Renown,
    Fabricate,
    /// CR 702.58a: Graft N — see `Keyword::Graft`.
    Graft,
    Annihilator,
    Bushido,
    Frenzy,
    Tribute,
    Soulbond,
    Unearth,
    Convoke,
    Waterbend,
    Delve,
    Devoid,
    Changeling,
    Phasing,
    Battlecry,
    Decayed,
    Unleash,
    Riot,
    Afterlife,
    Enchant,
    EtbCounter,
    Reconfigure,
    LivingWeapon,
    JobSelect,
    TotemArmor,
    Bestow,
    Embalm,
    Eternalize,
    Fading,
    Vanishing,
    Protection,
    Kicker,
    Cycling,
    Typecycling,
    Flashback,
    Retrace,
    Ward,
    Equip,
    Landwalk,
    Rampage,
    Absorb,
    Crew,
    Partner,
    Companion,
    Doctor,
    Background,
    CommanderNinjutsu,
    Ninjutsu,
    Sneak,
    Mutate,
    Escape,
    Morph,
    Megamorph,
    /// CR 702.35a: Madness — see `Keyword::Madness`.
    Madness,
    /// CR 702.168: Disguise — see `Keyword::Disguise`. A discriminant-level kind
    /// (like Morph/Mutate) so `FilterProp::HasKeywordKind { Disguise }` can name
    /// the class regardless of the `Disguise(DisguiseCost)` parameter payload.
    Disguise,
    /// CR 702.187: Mayhem — see `Keyword::Mayhem`.
    Mayhem,
    Suspend,
    Blitz,
    Disturb,
    UnearthAlt,
    Foretell,
    Plot,
    Gift,
    Outlast,
    Dash,
    Craft,
    Harmonize,
    Warp,
    Devour,
    Offspring,
    Splice,
    Bargain,
    Sunburst,
    Champion,
    Training,
    Assist,
    /// Acorn/Un-set keyword: Augment. Not present in the main Comprehensive
    /// Rules file, but it is still a keyword characteristic for card filters.
    Augment,
    /// CR 702.127: Aftermath — see `Keyword::Aftermath`.
    Aftermath,
    JumpStart,
    Cipher,
    Transmute,
    /// CR 702.71: Transfigure — see `Keyword::Transfigure`.
    Transfigure,
    Cleave,
    Undaunted,
    Station,
    /// CR 702.xxx: Paradigm (Strixhaven) — see `Keyword::Paradigm`.
    Paradigm,
    /// CR 702.94: Miracle — see `Keyword::Miracle`.
    Miracle,
    /// CR 702.56: Replicate — see `Keyword::Replicate`.
    Replicate,
    /// CR 702.113: Awaken — see `Keyword::Awaken`.
    Awaken,
    /// CR 702.163: For Mirrodin! — see `Keyword::ForMirrodin`.
    ForMirrodin,
    /// CR 702.162: More Than Meets the Eye — see `Keyword::MoreThanMeetsTheEye`.
    MoreThanMeetsTheEye,
    /// CR 702.173: Freerunning — see `Keyword::Freerunning`.
    Freerunning,
    /// CR 702.191: Increment — see `Keyword::Increment`.
    Increment,
    /// CR 702.189: Firebending — see `Keyword::Firebending`.
    Firebending,
    /// CR ???: Specialize — not in CR text (needs manual verification).
    /// See `Keyword::Specialize`.
    Specialize,
    /// CR 702.48: Offering — see `Keyword::Offering`.
    Offering,
    /// CR 702.120: Escalate — see `Keyword::Escalate`.
    Escalate,
    /// CR 702.59: Recover — see `Keyword::Recover`.
    Recover,
    /// CR 702.102: Fuse — see `Keyword::Fuse`.
    Fuse,
    /// CR 702.22: Bands with other [quality] — see `Keyword::BandsWithOther`.
    BandsWithOther,
    Unknown,
}

/// Keywords that accept a dynamic numeric parameter via "where X is [quantity]".
/// Used by `ContinuousModification::AddDynamicKeyword` to construct the runtime keyword.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DynamicKeywordKind {
    Annihilator,
    Modular,
    // CR 702.181a: Mobilize N — a granted mobilize whose count is a "where X is
    // [quantity]" value (Infantry Shield: "Equipped creature has … mobilize X,
    // where X is its power"). Resolves to `Keyword::Mobilize(Fixed { value })`.
    Mobilize,
}

impl DynamicKeywordKind {
    /// Construct the concrete `Keyword` from a resolved parameter value.
    pub fn with_value(&self, value: u32) -> Keyword {
        match self {
            Self::Annihilator => Keyword::Annihilator(value),
            Self::Modular => Keyword::Modular(value),
            // CR 702.181a: the resolved count is applied as a fixed value; the
            // continuous layer pass re-resolves it whenever the source's power
            // changes, so the mobilize count tracks "its power".
            Self::Mobilize => Keyword::Mobilize(QuantityExpr::Fixed {
                value: value as i32,
            }),
        }
    }

    /// Parse a keyword name into a `DynamicKeywordKind`, if it supports dynamic parameters.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "annihilator" => Some(Self::Annihilator),
            "modular" => Some(Self::Modular),
            "mobilize" => Some(Self::Mobilize),
            _ => None,
        }
    }
}

/// CR 702 cast-from-off-zone-for-alternative-cost keyword family whose cost is a
/// plain `ManaCost`. Used by `ContinuousModification::AddKeywordWithDerivedCost`
/// to construct the runtime keyword from a per-recipient DERIVED cost — the
/// derived-cost mirror of `DynamicKeywordKind` (numeric-parameter grants).
///
/// The compound-cost members Flashback/Escape/Evoke/Bestow carry their own cost
/// types (`FlashbackCost`/`EscapeCost`/`EvokeCost`/`BestowCost`), so they are out
/// of this constructor's domain; they would belong to a future richer-cost kind
/// if a card ever grants them a derived cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CostBearingKeywordKind {
    Foretell,
    Madness,
    Disturb,
    Mayhem,
    Dash,
    Unearth,
}

impl CostBearingKeywordKind {
    /// Parallel to `DynamicKeywordKind::with_value(u32)`: construct the concrete
    /// `Keyword` from a per-recipient DERIVED `ManaCost`. Infallible — every
    /// variant maps to a `Keyword::X(ManaCost)`.
    pub fn with_cost(&self, cost: ManaCost) -> Keyword {
        match self {
            Self::Foretell => Keyword::Foretell(cost),
            Self::Madness => Keyword::Madness(cost),
            Self::Disturb => Keyword::Disturb(cost),
            Self::Mayhem => Keyword::Mayhem(cost),
            Self::Dash => Keyword::Dash(cost),
            Self::Unearth => Keyword::Unearth(cost),
        }
    }

    /// True when `kw` is a keyword of this family (regardless of its cost). Used
    /// by the off-zone applier's per-recipient "without <kw>" dedup check.
    /// Compares by concrete `Keyword` shape rather than `KeywordKind` because
    /// several of these families (e.g. Madness) share `KeywordKind::Unknown`,
    /// which would over-match under a `kind()` comparison.
    pub fn matches_keyword(&self, kw: &Keyword) -> bool {
        matches!(
            (self, kw),
            (Self::Foretell, Keyword::Foretell(_))
                | (Self::Madness, Keyword::Madness(_))
                | (Self::Disturb, Keyword::Disturb(_))
                | (Self::Mayhem, Keyword::Mayhem(_))
                | (Self::Dash, Keyword::Dash(_))
                | (Self::Unearth, Keyword::Unearth(_))
        )
    }

    /// Parse a keyword name into a `CostBearingKeywordKind`, if it is one of the
    /// plain-`ManaCost` cast-from-off-zone family. Lets a single parser branch
    /// select the family from the granted keyword's name.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "foretell" => Some(Self::Foretell),
            "madness" => Some(Self::Madness),
            "disturb" => Some(Self::Disturb),
            "mayhem" => Some(Self::Mayhem),
            "dash" => Some(Self::Dash),
            "unearth" => Some(Self::Unearth),
            _ => None,
        }
    }
}

/// CR 702.124: Partner variant keywords for co-commander deckbuilding.
/// Each variant specifies which other partner types it can legally pair with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum PartnerType {
    /// CR 702.124a: Generic "Partner" — pairs with any other generic Partner.
    Generic,
    /// CR 702.124c: "Partner with [Name]" — pairs only with the named card.
    With(String),
    /// CR 702.124f: "Friends forever" — pairs with any other Friends Forever card.
    FriendsForever,
    /// CR 702.124: "Partner—Character select" — pairs with any other Character Select card.
    CharacterSelect,
    /// CR 702.124: "Doctor's companion" — pairs with any creature with the Doctor subtype.
    DoctorsCompanion,
    /// CR 702.124: "Choose a Background" — pairs with any enchantment with Background subtype.
    ChooseABackground,
}

/// CR 702.139: Companion deckbuilding conditions.
/// Each of the 10 companion cards has a unique condition the starting deck must satisfy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum CompanionCondition {
    /// Gyruda: Each nonland card in your starting deck has an even mana value.
    EvenManaValues,
    /// Jegantha: No card in your starting deck has more than one of the same mana symbol in its cost.
    NoRepeatedManaSymbols,
    /// Kaheera: Each creature card in your starting deck is of one of the listed types.
    CreatureTypeRestriction(Vec<String>),
    /// Keruga: Each nonland card in your starting deck has mana value 3 or greater.
    MinManaValue(u32),
    /// Lurrus: Each permanent card in your starting deck has mana value 2 or less.
    MaxPermanentManaValue(u32),
    /// Lutri: No nonland card in your starting deck has the same name as another.
    Singleton,
    /// Obosh: Each nonland card in your starting deck has an odd mana value.
    OddManaValues,
    /// Umori: Each nonland card in your starting deck shares a card type.
    SharedCardType,
    /// Yorion: Your starting deck has at least 80 cards (20 over the minimum).
    MinDeckSizeOver(u32),
    /// Zirda: Each permanent card in your starting deck has an activated ability.
    PermanentsHaveActivatedAbilities,
}

/// The type of gift promised by the Gift keyword.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum GiftKind {
    /// Opponent draws a card.
    Card,
    /// Opponent creates a Treasure token.
    Treasure,
    /// Opponent creates a Food token.
    Food,
    /// Opponent creates a tapped 1/1 blue Fish creature token.
    TappedFish,
    /// CR 702.174g: "Gift an extra turn" means "The chosen player takes an extra
    /// turn after this one." The only promised gift that is not an object, which
    /// is why it sits outside the token family rather than inside it.
    ///
    /// Perch Protection is the only shipped card in this class. CR 702.174i's
    /// Octopus is still missing (#5975); it belongs to the token family
    /// (Treasure / Food / tapped Fish), which is a parameterization those three
    /// already want and this variant deliberately does not join.
    ExtraTurn,
}

/// CR 702.11d: What a hexproof-from keyword protects against.
/// Mirrors ProtectionTarget but only applies to targeting (not DEBT).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum HexproofFilter {
    Color(ManaColor),
    /// "hexproof from artifacts", "hexproof from instants", "hexproof from planeswalkers"
    CardType(String),
    /// "hexproof from monocolored", "hexproof from multicolored"
    Quality(String),
    /// CR 702.11d + CR 105.4 + CR 609.6: "Hexproof from that color" / "from the
    /// chosen color" — resolved at runtime from the source permanent's
    /// `chosen_attributes`. Parallels `ProtectionTarget::ChosenColor`.
    ChosenColor,
}

/// What a Protection keyword protects from (CR 702.16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProtectionTarget {
    Color(ManaColor),
    CardType(String),
    Quality(String),
    Multicolored,
    /// CR 702.16: Protection from the chosen color — resolved at runtime from the
    /// source permanent's `chosen_attributes`.
    ChosenColor,
    /// CR 702.16 + CR 205.2: "Protection from the chosen card type" —
    /// resolved at runtime from the source permanent's `chosen_attributes`
    /// (the `CardType` chosen as the permanent entered). Parallels `ChosenColor`.
    ChosenCardType,
    /// CR 702.16a + CR 201.2: "Protection from the chosen card name" —
    /// resolved at runtime from the source permanent's `chosen_attributes`
    /// (the `CardName` chosen as the permanent entered). Parallels `ChosenColor`,
    /// `ChosenCardType`, and `ChosenPlayer`.
    ChosenCardName,
    /// CR 702.16k: "Protection from the chosen player" — resolved at runtime
    /// from the protected permanent's persisted player choice. Covers objects
    /// the chosen player controls and objects they own that no other player
    /// controls.
    ChosenPlayer,
    /// CR 702.16j: "Protection from everything" — protection from each object
    /// regardless of that object's characteristic values. Matches every source
    /// in `source_matches_protection_target`.
    Everything,
    /// CR 702.16a: "Protection from [quality]" where the quality is a
    /// characteristic-value predicate expressible as a `TargetFilter`.
    /// Covers "protection from mana value N or less/greater" and any future
    /// filter-based protection (e.g., "protection from power 2 or less").
    /// Evaluated by testing the source object's characteristics against the
    /// filter's properties — only `FilterProp` predicates that can be resolved
    /// from the object alone (without game state) are valid here.
    Filter(super::ability::TargetFilter),
    /// CR 702.16k: "Protection from [a player]" — protection from each object
    /// controlled by the scoped player(s), relative to the protected object's
    /// controller, regardless of the source's characteristic values. Covers
    /// "protection from each of your opponents" (Figure of Fable's Avatar form)
    /// via `ControllerRef::Opponent`. CR 702.16i makes "each of your opponents"
    /// behave as protection from every opponent, which the Opponent scope
    /// captures in one variant.
    FromPlayer(super::ability::ControllerRef),
    /// CR 702.16i: "protection from each [color in set]" — one separate protection
    /// ability per member color, expanded when the grant is applied
    /// (`game::keywords::resolve_granted_protection`).
    EachColor(ProtectionColorSet),
    /// CR 702.16a + CR 701.54b: "protection from Ring-bearers" — the quality is
    /// the Ring-bearer designation, which a permanent holds for a player
    /// (`GameState::ring_bearer`), not one of its characteristics. Matched
    /// against game state when protection is checked, so it follows the
    /// designation as it moves (CR 701.54a).
    RingBearers,
}

/// CR 702.16i: a set of colors that "protection from each [set]" expands over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProtectionColorSet {
    /// CR 903.4 + CR 903.4f + CR 702.124c: colors of `ManaColor::ALL` outside the combined
    /// color identity of the granting effect's controller's commander(s); undefined
    /// (no colors) when that player has no commander.
    OutsideCommanderColorIdentity,
    /// CR 702.16i + CR 611.3a + CR 109.5: current colors of permanents
    /// controlled by the granting static ability's current controller.
    AmongPermanentsYouControl,
    /// CR 702.16i + CR 608.2h: the colors of the object a resolving effect
    /// refers to ("each of that creature's colors"). The referent is read once,
    /// when the effect is applied, from its last known information if it has
    /// left the zone it was in; a grant outside a resolving effect has no
    /// referent and protects from nothing.
    ColorsOf(TargetFilter),
}

/// CR 105.2 + CR 105.4 (Matt R8-F1): the resolved color-count quality of a
/// matched `ProtectionTarget::Quality`. Only the three spellings the matcher
/// accepts can appear here — every other quality string fails to match, so it
/// never resolves. Kept distinct from [`MatchedProtectionQuality::Multicolored`]
/// (the dedicated variant): two abilities spelled differently stay two
/// applications even when they match the same sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ProtectionColorlessness {
    Colorless,
    Monocolored,
    Multicolored,
}

/// CR 702.16k (Matt R8-F1): the resolved player scope of a matched
/// `ProtectionTarget::FromPlayer`. The statically-scoped arms resolve
/// directly; `SpecificPlayer` resolves relative to the bearer controller.
/// Other target/chosen refs fail closed in the gate, so they never resolve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ProtectionPlayerScope {
    Opponent,
    You,
}

/// CR 702.16g + CR 615.13 (Matt R8-F1): the resolved quality of the
/// protection ability that matched one damage event. The damage gate claims
/// each event for the FIRST matching ability (short-circuit), and the batch
/// tally keys protection prevention by this quality plus the recipient — so
/// simultaneous events claimed by different abilities publish as separate
/// prevention applications, while events claimed by same-quality abilities
/// still aggregate.
///
/// Every payload is the match-time resolution, never the printed spelling:
/// `ChosenColor`/`ChosenCardType` resolve to the chosen value (merging with
/// the same quality printed literally), `ChosenPlayer` to the chosen player,
/// card-type names to the matched [`CoreType`] (case/plural-insensitive, the
/// same seven types the matcher accepts) or — for the creature-subtype
/// fallback the parser also stores as `CardType` — to an FNV-1a fingerprint
/// of the lowercased spelling, and filter predicates to an FNV-1a fingerprint
/// over their ordered effective `(comparator, threshold)` pairs. Fingerprints
/// are spelling-sensitive on purpose: textually different abilities split
/// rather than merge, which is the correct direction — same ability, same
/// value, same key, always.
///
/// All discriminants below are explicit and every payload encodes losslessly,
/// so keys stay save-stable across builds: pause records serialize them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum MatchedProtectionQuality {
    Color(ManaColor),
    CardType(CoreType),
    CardSubtype(u64),
    Colorlessness(ProtectionColorlessness),
    Multicolored,
    Player(PlayerId),
    Everything,
    Filter(u64),
    FromPlayer(ProtectionPlayerScope),
    /// CR 702.16a + CR 201.2: "protection from the chosen card name" (Runed
    /// Halo) — FNV-1a fingerprint of the chosen name, mirroring the
    /// `CardSubtype`/`Filter` fingerprint precedent. The discriminant keeps
    /// the name domain disjoint from every other fingerprint domain.
    ChosenName(u64),
    /// CR 702.16a + CR 701.54b: "protection from Ring-bearers".
    RingBearers,
}

impl MatchedProtectionQuality {
    /// Deterministic sort words for the batch-drain rank: the variant
    /// discriminant plus a minor word that distinguishes every two qualities
    /// of the same variant (filter fingerprints ride whole). Explicit
    /// discriminants, never `as` casts, so record order is build-stable.
    pub fn sort_words(self) -> (u64, u8) {
        match self {
            MatchedProtectionQuality::Color(color) => (
                match color {
                    ManaColor::White => 0,
                    ManaColor::Blue => 1,
                    ManaColor::Black => 2,
                    ManaColor::Red => 3,
                    ManaColor::Green => 4,
                },
                0,
            ),
            MatchedProtectionQuality::CardType(core) => (
                match core {
                    CoreType::Artifact => 0,
                    CoreType::Creature => 1,
                    CoreType::Enchantment => 2,
                    CoreType::Instant => 3,
                    CoreType::Land => 4,
                    CoreType::Planeswalker => 5,
                    CoreType::Sorcery => 6,
                    CoreType::Tribal => 7,
                    CoreType::Battle => 8,
                    CoreType::Kindred => 9,
                    CoreType::Dungeon => 10,
                    CoreType::Plane => 11,
                    CoreType::Phenomenon => 12,
                    CoreType::Scheme => 13,
                    CoreType::Conspiracy => 14,
                    CoreType::Boss => 15,
                    CoreType::Event => 16,
                    CoreType::Vanguard => 17,
                },
                1,
            ),
            MatchedProtectionQuality::CardSubtype(fingerprint) => (fingerprint, 2),
            MatchedProtectionQuality::Colorlessness(colorlessness) => (
                match colorlessness {
                    ProtectionColorlessness::Colorless => 0,
                    ProtectionColorlessness::Monocolored => 1,
                    ProtectionColorlessness::Multicolored => 2,
                },
                3,
            ),
            MatchedProtectionQuality::Multicolored => (0, 4),
            MatchedProtectionQuality::Player(player) => (u64::from(player.0), 5),
            MatchedProtectionQuality::Everything => (0, 6),
            MatchedProtectionQuality::Filter(fingerprint) => (fingerprint, 7),
            MatchedProtectionQuality::FromPlayer(scope) => (
                match scope {
                    ProtectionPlayerScope::Opponent => 0,
                    ProtectionPlayerScope::You => 1,
                },
                8,
            ),
            MatchedProtectionQuality::ChosenName(fingerprint) => (fingerprint, 9),
            MatchedProtectionQuality::RingBearers => (0, 10),
        }
    }

    /// CR 616.1 (Matt R10-F1): the virtual-candidate rid parts for this
    /// quality — the variant discriminant (selects one of the eleven
    /// `PROTECTION_REPLACEMENT_SOURCE_*` sentinels) plus the minor word
    /// (rides whole in the rid index). Shares the ordinal table with
    /// [`sort_words`](Self::sort_words) so the two can never disagree.
    pub fn replacement_rid_parts(self) -> (u8, u64) {
        let (minor, discriminant) = self.sort_words();
        (discriminant, minor)
    }

    /// CR 616.1 (Matt R10-F1): inverse of
    /// [`replacement_rid_parts`](Self::replacement_rid_parts). Total over
    /// packed values but partial over arbitrary input: unknown discriminants
    /// or out-of-range minor ordinals (only reachable from corrupt or
    /// foreign rids, never our own writes) return `None` so callers can fail
    /// contained. Explicit matches, never `as` casts — rids persist in
    /// pause records, so the codec must be build-stable.
    pub fn from_replacement_parts(discriminant: u8, minor: u64) -> Option<Self> {
        match discriminant {
            0 => match minor {
                0 => Some(MatchedProtectionQuality::Color(ManaColor::White)),
                1 => Some(MatchedProtectionQuality::Color(ManaColor::Blue)),
                2 => Some(MatchedProtectionQuality::Color(ManaColor::Black)),
                3 => Some(MatchedProtectionQuality::Color(ManaColor::Red)),
                4 => Some(MatchedProtectionQuality::Color(ManaColor::Green)),
                _ => None,
            },
            1 => match minor {
                0 => Some(MatchedProtectionQuality::CardType(CoreType::Artifact)),
                1 => Some(MatchedProtectionQuality::CardType(CoreType::Creature)),
                2 => Some(MatchedProtectionQuality::CardType(CoreType::Enchantment)),
                3 => Some(MatchedProtectionQuality::CardType(CoreType::Instant)),
                4 => Some(MatchedProtectionQuality::CardType(CoreType::Land)),
                5 => Some(MatchedProtectionQuality::CardType(CoreType::Planeswalker)),
                6 => Some(MatchedProtectionQuality::CardType(CoreType::Sorcery)),
                7 => Some(MatchedProtectionQuality::CardType(CoreType::Tribal)),
                8 => Some(MatchedProtectionQuality::CardType(CoreType::Battle)),
                9 => Some(MatchedProtectionQuality::CardType(CoreType::Kindred)),
                10 => Some(MatchedProtectionQuality::CardType(CoreType::Dungeon)),
                11 => Some(MatchedProtectionQuality::CardType(CoreType::Plane)),
                12 => Some(MatchedProtectionQuality::CardType(CoreType::Phenomenon)),
                13 => Some(MatchedProtectionQuality::CardType(CoreType::Scheme)),
                14 => Some(MatchedProtectionQuality::CardType(CoreType::Conspiracy)),
                15 => Some(MatchedProtectionQuality::CardType(CoreType::Boss)),
                16 => Some(MatchedProtectionQuality::CardType(CoreType::Event)),
                17 => Some(MatchedProtectionQuality::CardType(CoreType::Vanguard)),
                _ => None,
            },
            2 => Some(MatchedProtectionQuality::CardSubtype(minor)),
            3 => match minor {
                0 => Some(MatchedProtectionQuality::Colorlessness(
                    ProtectionColorlessness::Colorless,
                )),
                1 => Some(MatchedProtectionQuality::Colorlessness(
                    ProtectionColorlessness::Monocolored,
                )),
                2 => Some(MatchedProtectionQuality::Colorlessness(
                    ProtectionColorlessness::Multicolored,
                )),
                _ => None,
            },
            4 if minor == 0 => Some(MatchedProtectionQuality::Multicolored),
            5 => u8::try_from(minor)
                .ok()
                .map(|id| MatchedProtectionQuality::Player(PlayerId(id))),
            6 if minor == 0 => Some(MatchedProtectionQuality::Everything),
            7 => Some(MatchedProtectionQuality::Filter(minor)),
            8 => match minor {
                0 => Some(MatchedProtectionQuality::FromPlayer(
                    ProtectionPlayerScope::Opponent,
                )),
                1 => Some(MatchedProtectionQuality::FromPlayer(
                    ProtectionPlayerScope::You,
                )),
                _ => None,
            },
            9 => Some(MatchedProtectionQuality::ChosenName(minor)),
            10 if minor == 0 => Some(MatchedProtectionQuality::RingBearers),
            _ => None,
        }
    }
}

/// CR 702.21a: Ward cost — what the targeting player must pay.
///
/// Decoded through a normalizing `Deserialize` (`remote = "Self"`): payloads
/// written before the discard cost carried its axes (`{"type":"DiscardCard"}`)
/// still load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", tag = "type", content = "data")]
pub enum WardCost {
    Mana(ManaCost),
    Blight(u32),
    PayLife(i32),
    /// CR 702.21a: Ward whose life payment is the warded creature's power at resolution.
    PayLifeEqualToPower,
    /// CR 702.21a + CR 701.9a + CR 701.9b: Discard `count` cards from the paying
    /// player's hand, restricted to cards matching `filter` when present
    /// ("Ward—Discard an enchantment, instant, or sorcery card."), chosen by the
    /// payer or at random ("Ward—Discard a card at random."). Mirrors
    /// `AbilityCost::Discard`'s axes minus `self_scope`: a ward cost is always
    /// paid from the payer's hand.
    Discard {
        count: u32,
        filter: Option<TargetFilter>,
        selection: CardSelectionMode,
    },
    /// CR 702.21a: Sacrifice N permanents matching a filter as ward cost.
    Sacrifice {
        count: u32,
        filter: crate::types::ability::TargetFilter,
    },
    /// CR 702.21a: Ward cost paid via waterbend — tap artifacts/creatures to help pay.
    /// Distinct from Mana because waterbend has unique payment semantics (CR 701.67).
    Waterbend(ManaCost),
    /// CR 702.21a: Compound ward cost — multiple costs that must all be paid.
    /// Used for "Ward—{2}, Pay 2 life" where comma-separated sub-costs are conjoined.
    Compound(Vec<WardCost>),
    /// CR 702.21a + CR 122.1 + CR 104.3d: Ward cost paid by giving the paying
    /// player counters of a kind (The Serpent Society: "Ward—Get five poison
    /// counters."). Parameterized over `PlayerCounterKind` rather than a
    /// poison-only variant so a future Ward cost of a different
    /// player-counter kind reuses this shape instead of adding a sibling.
    GetPlayerCounters {
        counter_kind: crate::types::player::PlayerCounterKind,
        count: u32,
    },
}

impl Serialize for WardCost {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        WardCost::serialize(self, serializer)
    }
}

/// Decode-only staging for `WardCost` payloads that predate the reshaped
/// discard variant; never constructed.
/// Pre-reshape payloads stored the one-chosen-card discard as the unit form
/// `{"type":"DiscardCard"}`.
#[derive(Deserialize)]
#[serde(tag = "type")]
enum LegacyWardCost {
    DiscardCard,
}

impl<'de> Deserialize<'de> for WardCost {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = serde_json::Value::deserialize(deserializer)?;
        match WardCost::deserialize(raw.clone()) {
            Ok(cost) => Ok(cost),
            Err(current_err) => match serde_json::from_value::<LegacyWardCost>(raw) {
                Ok(LegacyWardCost::DiscardCard) => Ok(WardCost::Discard {
                    count: 1,
                    filter: None,
                    selection: CardSelectionMode::Chosen,
                }),
                Err(_) => Err(serde::de::Error::custom(current_err)),
            },
        }
    }
}

/// CR 702.54a + CR 702.54b: Bloodthirst has fixed-N and X-count forms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum BloodthirstValue {
    Fixed(u32),
    X,
}

/// CR 702.62a: The N of "Suspend N—[cost]", the number of time counters the card
/// is exiled with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum SuspendCount {
    /// "Suspend 4—{U}". `Fixed(0)` is the count of a card that gains suspend with no
    /// N or cost (Jhoira of the Ghitu) and of a bare MTGJSON keyword name: no card
    /// prints it, and it gives no special action.
    Fixed(u32),
    /// CR 107.3d: "Suspend X—{X}{3}{R}". The player taking the special action chooses
    /// X immediately before paying the cost. `min` is the lowest X the card lets
    /// them choose ("X can't be 0.").
    X { min: u32 },
}

impl SuspendCount {
    /// CR 702.62a: the time counters the hand special action puts on the card, or
    /// `None` when there is no such action to take.
    pub fn time_counters(self) -> Option<QuantityExpr> {
        match self {
            Self::Fixed(0) => None,
            Self::Fixed(count) => Some(QuantityExpr::Fixed {
                value: i32::try_from(count).unwrap_or(i32::MAX),
            }),
            Self::X { .. } => Some(QuantityExpr::Ref {
                qty: QuantityRef::Variable {
                    name: "X".to_string(),
                },
            }),
        }
    }
}

/// CR 702.168d + CR 118.7a: A disguise cost can be fixed or carry its own
/// dynamic generic reduction (Fugitive Codebreaker). The untagged mana form
/// preserves the existing card-data representation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DisguiseCost {
    Mana(ManaCost),
    Reduced {
        cost: ManaCost,
        reduction: Box<CostReduction>,
    },
}

impl From<ManaCost> for DisguiseCost {
    fn from(cost: ManaCost) -> Self {
        Self::Mana(cost)
    }
}

/// All MTG keywords as typed enum variants.
/// Simple (unit) variants for keywords with no parameters.
/// Parameterized variants carry associated data (ManaCost for costs, amounts, etc.).
/// Unknown captures any unrecognized keyword string for forward compatibility.
///
/// Custom Deserialize: accepts both the typed externally-tagged format (new)
/// and plain "Name:Param" strings (legacy card-data.json).
///
/// `EnumCount` is derived so the payload round-trip guard in this module's tests
/// can assert its variant coverage against a compiler-generated total instead of
/// a hand-maintained constant. Without it, adding a payload-bearing variant can
/// silently escape the round-trip guard — the drift class behind issue #7234.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, strum::EnumCount)]
pub enum Keyword {
    // Evasion / Combat
    Flying,
    FirstStrike,
    DoubleStrike,
    Trample,
    /// CR 702.19c: Trample over planeswalkers — excess damage can spill to PW controller.
    TrampleOverPlaneswalkers,
    Deathtouch,
    Lifelink,
    Vigilance,
    Haste,
    Reach,
    Defender,
    Menace,
    Indestructible,
    Hexproof,
    /// CR 702.11d: "Hexproof from [quality]" — prevents targeting by sources with the quality.
    HexproofFrom(HexproofFilter),
    Shroud,
    Flash,
    Fear,
    Intimidate,
    Skulk,
    Shadow,
    Horsemanship,

    // Damage modification
    Wither,
    Infect,
    /// CR 702.130a: "Afflict N" — when blocked, defending player loses N life.
    Afflict(u32),
    /// Digital-only Alchemy (no CR entry): "Starting intensity N" — the card's
    /// initial intensity value, stamped onto the object at creation.
    StartingIntensity(u32),

    // Triggered abilities
    Prowess,
    Undying,
    Persist,
    Cascade,
    Exalted,
    Flanking,
    Evolve,
    Extort,
    Exploit,
    Explore,
    Ascend,
    Storied,
    /// CR 702.179: Grants the player a speed value via SBA and enables the inherent speed trigger.
    StartYourEngines,
    Dredge(u32),
    Modular(u32),
    Renown(u32),
    Fabricate(u32),
    Annihilator(u32),
    Bushido(u32),
    /// CR 702.68a: Frenzy N — "Whenever this creature attacks and isn't blocked, it gets +N/+0 until end of turn." CR 702.68b: each instance triggers separately.
    Frenzy(u32),
    Tribute(u32),
    Soulbond,
    Unearth(ManaCost),

    // Cost reduction / alternative costs
    Convoke,
    /// Waterbend: tap-to-pay keyword for Avatar waterbending abilities.
    Waterbend,
    Delve,
    Devoid,

    // Creature type / characteristics
    Changeling,

    // Phase / zone
    Phasing,

    // Combat triggers
    Battlecry,
    Decayed,
    Unleash,
    Riot,
    Afterlife(u32),

    // Enchantment
    Enchant(TargetFilter),

    // ETB counter (e.g., P1P1:1)
    EtbCounter {
        counter_type: CounterType,
        count: u32,
    },

    // Equipment / attachment
    Reconfigure(ManaCost),
    LivingWeapon,
    /// CR 702.182a: Job select — "When this Equipment enters, create a 1/1
    /// colorless Hero creature token, then attach this Equipment to it."
    JobSelect,
    TotemArmor,
    Bestow(BestowCost),

    // Graveyard
    Embalm(EmbalmCost),
    Eternalize(EternalizeCost),

    // Token / counter
    Fading(u32),
    Vanishing(u32),

    // Parameterized keywords with ManaCost
    Protection(ProtectionTarget),
    Kicker(ManaCost),
    Cycling(CyclingCost),
    Flashback(FlashbackCost),
    Ward(WardCost),
    Equip(ManaCost),
    Landwalk(String),
    Rampage(u32),
    Absorb(u32),
    /// CR 702.122 (Crew) + CR 602.5b: `power` is the total power required to
    /// crew; `once_per_turn` carries an optional "Activate only once each turn"
    /// restriction (`Some(ActivationRestriction::OnlyOnceEachTurn)`), or `None`
    /// for the unrestricted default. Boxed to break the
    /// `Keyword → ActivationRestriction → ParsedCondition → Keyword` size cycle
    /// (`ParsedCondition::SourceLacksKeyword` holds a `Keyword` by value).
    Crew {
        power: u32,
        once_per_turn: Option<Box<ActivationRestriction>>,
    },
    /// CR 702.124: Partner and its variant keywords for co-commander pairing.
    Partner(PartnerType),
    /// CR 702.139: Companion — deckbuilding restriction that allows this card
    /// to be declared as a companion from outside the game.
    Companion(CompanionCondition),
    Ninjutsu(ManaCost),
    /// CR 702.49d: Commander ninjutsu — activate from hand or command zone.
    CommanderNinjutsu(ManaCost),

    // Additional common keywords with ManaCost
    Prowl(ManaCost),
    Morph(MorphCost),
    Megamorph(ManaCost),
    /// CR 702.187b: Mayhem {cost} — cast from graveyard if you discarded this
    /// card this turn, paying the mayhem cost rather than its mana cost.
    Mayhem(ManaCost),
    Madness(ManaCost),
    /// CR 702.94a: Miracle {cost} — static ability linked (CR 603.11) to a
    /// triggered ability. Static: "You may reveal this card from your hand as
    /// you draw it if it's the first card you've drawn this turn." Linked
    /// trigger: "When you reveal this card this way, you may cast it by paying
    /// [cost] rather than its mana cost." Runtime support: draw event populates
    /// `first_card_drawn_this_turn`; on that event a `WaitingFor::MiracleReveal`
    /// prompt is offered for miracle-keyworded cards. Casting uses
    /// `CastingVariant::Miracle` with the miracle mana cost.
    Miracle(ManaCost),
    Dash(ManaCost),
    /// CR 702.119a-b: Emerge is an alternative cost paid by sacrificing the
    /// specified permanent quality and reducing the emerge cost by that
    /// permanent's mana value.
    Emerge(EmergeCost),
    /// CR 702.138a: Escape — cast from graveyard for an alternative cost. The
    /// compound escape cost (mana sub-cost plus one or more exile sub-costs) is
    /// modeled by `EscapeCost` and split at runtime by
    /// `split_escape_cost_components` (casting.rs): the mana portion is paid via
    /// the normal mana flow and the residual exile sub-cost(s) via
    /// `pay_additional_cost`.
    Escape(EscapeCost),
    /// CR 702.180: Harmonize {cost} — cast from graveyard for harmonize cost,
    /// tap up to one creature to reduce cost by its power, exile on resolution.
    Harmonize(ManaCost),
    /// CR 702.74a + CR 118.9: see `EvokeCost` for the mana / non-mana split.
    /// Pure-mana evoke (Lorwyn cycle) is `EvokeCost::Mana`; MH2 Incarnations
    /// (Solitude et al.) carry `EvokeCost::NonMana(AbilityCost::Exile { .. })`.
    Evoke(EvokeCost),
    Foretell(ManaCost),
    Mutate(ManaCost),
    Disturb(ManaCost),
    Disguise(DisguiseCost),
    Blitz(BlitzCost),
    Overload(ManaCost),
    Spectacle(ManaCost),
    Surge(ManaCost),
    Encore(ManaCost),
    /// CR 702.27a: Buyback — optional additional cost; if paid, the spell returns
    /// to its owner's hand instead of the graveyard as it resolves.
    Buyback(BuybackCost),
    /// CR 702.153a: Casualty N — as an additional cost, you may sacrifice a creature
    /// with power N or greater. When you do, copy this spell.
    Casualty(u32),
    /// CR 702.30a: see `EchoCost` for the mana / non-mana split. Urza-block /
    /// errata cards (e.g. Orcish Hellraiser "Echo {R}") use `EchoCost::Mana`;
    /// "Echo—Discard a card" cards (Rakdos Headliner, Deepcavern Imp) carry
    /// `EchoCost::NonMana(AbilityCost::Discard { .. })`.
    Echo(EchoCost),
    /// CR 702.42a: Entwine — pay additional cost to choose all modes of a modal spell.
    Entwine(EntwineCost),
    Outlast(ManaCost),
    Scavenge(ManaCost),
    /// CR 702.77a: Reinforce N—[cost] means "[Cost], Discard this card:
    /// Put N +1/+1 counters on target creature."
    Reinforce {
        count: u32,
        cost: ManaCost,
    },
    Fortify(ManaCost),
    /// CR 702.160a: Prototype — a player may cast this spell prototyped; if
    /// they do, the alternative power, toughness, and mana cost characteristics
    /// are used.
    Prototype {
        cost: ManaCost,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        power: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        toughness: Option<i32>,
    },
    Plot(ManaCost),
    /// CR 702.167a/b: Craft with [materials] [cost] — an activated ability
    /// "[Cost], Exile this permanent, Exile [materials] from among permanents
    /// you control and/or cards in your graveyard: Return this card to the
    /// battlefield transformed under its owner's control. Activate only as a
    /// sorcery." `materials` is the typed object class to exile (CR 702.167b:
    /// a bare type/subtype matches permanents on the battlefield OR cards in a
    /// graveyard); `count` is the exact/minimum material-count requirement.
    Craft {
        cost: ManaCost,
        materials: TargetFilter,
        #[serde(default)]
        count: CostObjectCount,
    },
    Offspring(ManaCost),
    /// CR 702.176a: Impending N—{cost} — alternative cast that enters with
    /// `counters` time counters and is not a creature until the last is removed.
    /// At the beginning of your end step the permanent loses one time counter.
    Impending {
        cost: ManaCost,
        counters: u32,
    },
    /// CR 702.87a: Level up is an activated ability that puts a level counter
    /// on this permanent. Activate only as a sorcery.
    LevelUp(ManaCost),

    /// CR 702.41a: Affinity for [type] — this spell costs {1} less for each [type] you control.
    Affinity(TypedFilter),

    /// CR 702.24a: cost paid per age counter on this permanent at the
    /// start of the controller's upkeep, or sacrifice. The typed
    /// `AbilityCost` lets the synthesis pipeline wire the
    /// cumulative-upkeep trigger uniformly across mana / life /
    /// sacrifice / disjunctive cost shapes.
    CumulativeUpkeep(AbilityCost),

    // Simple keywords (no params)
    Banding,
    /// CR 702.22: "Bands with other [quality]". The payload is the normalized
    /// quality text, currently used for subtype qualities such as "Wolf" and
    /// the historical "Legend" / "Legends" shape.
    BandsWithOther(String),
    Epic,
    Fuse,
    Gravestorm,
    Haunt,
    /// CR 702.75a: Hideaway N — look at top N cards, exile one face down, rest on bottom.
    Hideaway(u32),
    Improvise,
    Ingest,
    Melee,
    Mentor,
    Myriad,
    /// CR 702.39a: Provoke — "Whenever this creature attacks, you may have
    /// target creature defending player controls untap and block it this turn
    /// if able." Synthesized into an optional Attacks trigger (untap + the
    /// source-referential `Effect::ForceBlock`) in `database::synthesis`.
    Provoke,
    Rebound,
    Retrace,
    /// CR 702.60a: Ripple N — when you cast this spell, reveal the top N cards and
    /// cast same-named cards for free. `u32` is N.
    Ripple(u32),
    SplitSecond,
    Storm,
    /// CR 702.62a: Suspend N—{cost} — exile from hand with N time counters,
    /// remove one each upkeep, cast without paying when last removed.
    Suspend {
        count: SuspendCount,
        cost: ManaCost,
    },
    Totem,
    /// Warp {cost}: alternative casting cost. Cast from hand for warp cost,
    /// exile at next end step, then may cast from exile later.
    Warp(ManaCost),
    /// CR 702.190a: Sneak {cost} — alternative cost to cast this card from
    /// graveyard during the declare-blockers step by returning an unblocked
    /// attacker. CR 702.190b: the resulting permanent enters tapped and
    /// attacking the same defender.
    Sneak(ManaCost),
    /// CR 702.49 variant: Web-slinging — return a tapped creature to cast.
    WebSlinging(ManaCost),
    /// Mobilize N — when this creature attacks, create N 1/1 red Warrior tokens
    /// tapped and attacking, sacrifice them at end of combat.
    Mobilize(QuantityExpr),
    /// Gift — optional casting-time promise. If promised, opponent receives the gift
    /// at resolution before the spell's other effects.
    Gift(GiftKind),
    /// CR 701.57a: Discover N — exile from top until nonland card with MV ≤ N.
    Discover(u32),
    Spree,
    /// CR 702.183a: Tiered is a static ability found on some modal spells that
    /// applies while the spell is on the stack: "Choose one. As an additional
    /// cost to cast this spell, pay the cost associated with that mode."
    /// RUNTIME: no independent handler — the choose-exactly-one shape and the
    /// per-mode additional cost (CR 700.2h) are carried by the spell's
    /// `ModalChoice` (`min_choices = max_choices = 1`) plus `mode_costs`, composed
    /// into the total cost by `game/casting_targets.rs::compute_modal_total_cost`.
    /// This variant is the typed tag for that structure (the Spree precedent,
    /// CR 702.172). It is not a stub.
    Tiered,
    Ravenous,
    Daybound,
    Nightbound,
    Enlist,
    ReadAhead,
    Compleated,
    Conspire,
    Demonstrate,
    Dethrone,
    DoubleTeam,
    LivingMetal,
    Poisonous(u32),
    Bloodthirst(BloodthirstValue),
    Amplify(u32),
    Graft(u32),
    /// RUNTIME: synthesized as-enters replacement by
    /// `database/synthesis.rs::synthesize_devour` — a `ReplacementEvent::Moved`
    /// replacement on `SelfRef` whose execute chain is a ranged `Effect::Sacrifice`
    /// over the controller's permanents matching `quality` + a per-sacrifice
    /// `PutCounter(+1/+1)` sub-ability.
    ///
    /// CR 702.82a: "Devour N" — as it enters, you may sacrifice any number of
    /// creatures; it enters with N +1/+1 counters per sacrifice. This is the
    /// default and corresponds to `quality: TypeFilter::Creature`.
    ///
    /// CR 702.82c: "Devour [quality] N" — the quality-qualified variant sacrifices
    /// [quality] permanents instead (e.g. Land for Famished Worldsire, Artifact for
    /// Caprichrome, Subtype("Food") for Feasting Hobbit). Per CR 702.82c the counter
    /// math (N +1/+1 counters per permanent sacrificed, CR 122.1a) is identical to
    /// the plain form and independent of `quality` — only the sacrifice pool changes.
    Devour {
        n: u32,
        quality: TypeFilter,
    },

    /// CR 702.164: Toxic N — when this creature deals combat damage to a player,
    /// that player gets N poison counters.
    Toxic(u32),
    /// CR 702.171a: Saddle N — tap creatures with total power N+ to saddle this Mount.
    Saddle(u32),
    /// CR 702.194a: Teamwork N — "As an additional cost to cast this spell, you
    /// may tap any number of creatures you control with total power N or more."
    /// The spell's body then references whether this optional cost was paid —
    /// "if this spell was cast using teamwork, ..." (CR 702.194b).
    ///
    /// Added to the printed Comprehensive Rules in the June 19, 2026 update
    /// (Marvel Super Heroes set keyword). Its tap-any-number-with-total-power-N
    /// cost is structurally identical to Crew (CR 702.122a) and Saddle
    /// (CR 702.171a); paying it follows the additional-cost rules CR 601.2b and
    /// CR 601.2f–h (CR 702.194a).
    ///
    /// Runtime: `database::synthesis::synthesize_teamwork` builds an
    /// `AdditionalCost::Optional { cost: TapCreatures { requirement:
    /// Aggregate { TotalPower, GE, N }, .. } }`. Paying it sets the spell's
    /// `additional_cost_paid` flag, which the body's `AdditionalCostPaid`
    /// condition reads (mirrors Conspire).
    Teamwork(u32),
    /// CR 702.46: Soulshift N — when this creature dies, return target Spirit card
    /// with mana value N or less from your graveyard to your hand.
    Soulshift(u32),
    /// CR 702.165: Backup N — when this creature enters, put N +1/+1 counters
    /// on target creature, which gains this creature's other abilities until EOT.
    Backup(u32),

    /// CR 702.157a: Squad {cost} — "As an additional cost to cast this spell,
    /// you may pay {cost} any number of times." "When this creature enters, if
    /// its squad cost was paid, create a token that's a copy of it for each time
    /// its squad cost was paid." (CR 702.157b: each instance triggers separately.)
    ///
    /// Runtime: `database::synthesis::synthesize_squad` builds a
    /// `AdditionalCost::Optional { repeatability: Repeatable }` additional-cost
    /// instance (origin: `AdditionalCostOrigin::Squad`) and an ETB copy trigger
    /// keyed on `QuantityRef::AdditionalCostPaymentCountFor { origin: Squad }`.
    /// `casting_costs::effective_squad_additional_cost_instances` surfaces the
    /// per-instance additional costs during casting. Fully wired.
    Squad(ManaCost),

    /// CR 702.29e: Typecycling — "[Type]cycling [cost]": "[Cost], Discard this card:
    /// Search your library for a [type] card, reveal it, and put it into your hand.
    /// Then shuffle your library." `subtype` holds the [type]: usually one subtype
    /// ("Plains"), or a title-cased combination of card types and/or a supertype
    /// ("Basic Land", "Artifact Land").
    Typecycling {
        cost: ManaCost,
        subtype: String,
    },

    /// Firebending N — produces N {R} when this creature attacks (Avatar crossover).
    Firebending(QuantityExpr),

    /// CR 702.47a: Splice onto [type] [cost] — reveal this card from hand and pay
    /// its splice cost as you cast a spell of the specified type to copy this
    /// card's text box onto that spell.
    Splice {
        subtype: String,
        cost: ManaCost,
    },
    /// CR 702.166a: Bargain — you may sacrifice an artifact, enchantment, or token
    /// as an additional cost to cast this spell.
    Bargain,
    /// CR 702.44a: Sunburst — as an object enters the battlefield as a resolving
    /// spell, it enters with a +1/+1 counter (if entering as a creature) or a
    /// charge counter (otherwise) for each color of mana spent to cast it. Wired
    /// at runtime by `synthesize_sunburst` as an ETB-counter replacement whose
    /// count is the distinct-colors-spent metric. Per CR 702.44d each instance
    /// works separately.
    Sunburst,
    /// CR 702.72a: Champion a [type] — exile another object of the specified
    /// type you control or sacrifice this permanent when it enters; return the
    /// exiled card when this leaves. Wired at build time by
    /// `synthesize_champion`; CR 702.72b makes the two abilities linked.
    Champion(String),
    /// CR 702.149a: Training — whenever this creature attacks with another creature
    /// with greater power, put a +1/+1 counter on this creature.
    Training,
    /// CR 702.132a: Assist — another player can help pay the generic mana cost of this spell.
    Assist,
    /// Acorn/Un-set keyword: Augment. Runtime host-combine semantics are not
    /// implemented; the keyword identity is used for characteristic filters
    /// such as "a card with augment".
    Augment,
    /// CR 702.127a: Aftermath allows casting this half of a split card only
    /// from a graveyard, and exiles the spell any time it leaves the stack if
    /// it was cast from a graveyard.
    Aftermath,
    /// CR 702.133a: Jump-start — cast from graveyard by discarding a card, then exile.
    JumpStart,
    /// CR 702.99a: Cipher — exile this spell encoded on a creature you control;
    /// whenever that creature deals combat damage to a player, cast a copy.
    Cipher,
    /// CR 702.53a: Transmute {cost} — "[Cost], Discard this card: Search your
    /// library for a card with the same mana value as the discarded card, reveal
    /// it, put it into your hand, then shuffle. Activate only as a sorcery."
    /// Runtime: `synthesize_transmute` (database/synthesis.rs).
    Transmute(ManaCost),
    /// CR 702.71a: Transfigure {cost} — "[Cost], Sacrifice this permanent: Search
    /// your library for a creature card with the same mana value as this permanent
    /// and put it onto the battlefield. Then shuffle your library. Activate only as
    /// a sorcery." Runtime: `synthesize_transfigure` (database/synthesis.rs).
    Transfigure(ManaCost),
    /// CR 702.120a: Escalate [cost] — additional cost for each mode chosen beyond the first
    /// on a modal spell.
    Escalate(AbilityCost),
    /// CR 702.59a: Recover {cost} — triggered ability: when a creature is put into your
    /// graveyard from the battlefield, you may pay {cost} to return this card from your
    /// graveyard to your hand; otherwise exile it.
    Recover(ManaCost),
    /// CR 702.148a: Cleave — alternative cost that removes bracketed text from Oracle text.
    Cleave(ManaCost),
    /// CR 702.125a: Undaunted — costs {1} less for each opponent.
    Undaunted,
    /// CR 702.xxx: Paradigm (Strixhaven) — a keyword on instants/sorceries.
    /// Reminder: "Then exile this spell. After you first resolve a spell with
    /// this name, you may cast a copy of it from exile without paying its
    /// mana cost at the beginning of each of your first main phases."
    /// Runtime hooks in `stack.rs` (first-resolution arming) and `turns.rs`
    /// (first-main-phase offer) carry the semantics. Assign when WotC
    /// publishes SOS CR update.
    Paradigm,

    /// CR 702.184a: Station — "Tap another untapped creature you control:
    /// Put a number of charge counters on this permanent equal to the tapped
    /// creature's power. Activate only as a sorcery." The keyword is fixed
    /// (no parameter) — the full semantics come from the rule text. Runtime
    /// activation is handled via `GameAction::ActivateStation`, not through
    /// the generic activated-ability dispatch.
    Station,

    /// RUNTIME: `database::synthesis::synthesize_replicate` — repeatable
    /// optional additional cost (`AdditionalCost::Optional { repeatability: Repeatable }`)
    /// plus a `SpellCast` trigger whose execute is
    /// `replicate_copy_ability_definition()` (a `CopySpell` with
    /// `repeat_for = AdditionalCostPaymentCount`).
    /// CR 702.56a: Replicate {cost} — additional-cost-on-cast copy
    /// mechanic. "As an additional cost to cast this spell, you may pay
    /// [cost] any number of times" + "When you cast this spell, if a
    /// replicate cost was paid for it, copy it for each time its
    /// replicate cost was paid. If the spell has any targets, you may
    /// choose new targets for any of the copies." Carries the per-copy
    /// mana cost.
    Replicate(ReplicateCost),

    /// CR 702.113a: Awaken N—{cost} — alternative cost that also puts N +1/+1
    /// counters on target land you control, animating it as a 0/0 Elemental
    /// creature with haste (it's still a land). Casting with awaken follows
    /// CR 601.2b and CR 601.2f–h. CR 702.113b: the land target exists only
    /// when the awaken cost was paid.
    ///
    /// Runtime: `CastingVariant::Awaken` + `casting::handle_awaken_cost_choice`
    /// substitutes the awaken mana cost for the printed cost and calls
    /// `effects::awaken::append_awaken_rider` to append the resolution rider
    /// (`PutCounter{N, land you control}` → `Animate{0/0 Elemental, Haste,
    /// Permanent}`) at the tail of the spell's ability tree. Fully wired.
    Awaken {
        count: u32,
        cost: ManaCost,
    },

    /// CR 702.163a: For Mirrodin! — Equipment-only triggered ability.
    /// "When this Equipment enters, create a 2/2 red Rebel creature
    /// token, then attach this Equipment to it." Bare keyword; ETB
    /// trigger semantics are synthesized in `database::synthesis`.
    ForMirrodin,

    /// CR 702.162a: More Than Meets the Eye {cost} — alternative cost
    /// (Transformers crossover). "You may cast this card converted by paying
    /// [cost] rather than its mana cost." Follows CR 701.28 (Convert) —
    /// the permanent enters the battlefield transformed (back face up).
    /// Alternative cost rules: CR 601.2b, CR 601.2f–h, CR 118.9.
    ///
    /// Runtime: `CastingVariant::MoreThanMeetsTheEye` + `casting::handle_mtmte_cost_choice`
    /// substitutes the MTMTE mana cost for the printed cost and routes through
    /// `continue_cast_with_alternative_spell_face`, which sets the stack spell
    /// to use back-face characteristics. On resolution, `enter_transformed`
    /// ZoneChange seed ensures the permanent enters back face up.
    /// `CastingVariant::restores_front_face_after_stack_exit` handles cleanup
    /// if the spell leaves the stack without resolving. Fully wired.
    MoreThanMeetsTheEye(ManaCost),

    /// CR 702.173a: Freerunning {cost} — alternative cost. "You may pay [cost]
    /// rather than pay this spell's mana cost if a player was dealt combat damage
    /// this turn by a creature that, at the time it dealt that damage, was an
    /// Assassin creature or a commander under your control." Follows CR 601.2b
    /// and CR 601.2f–h. A pure cost substitution — no resolution rider.
    ///
    /// Runtime: The eligibility predicate is tracked in
    /// `GameState::assassin_or_commander_dealt_combat_damage_this_turn`
    /// (a `HashSet<PlayerId>` seeded by `triggers::collect_pending_triggers`
    /// when an Assassin or commander deals combat damage, per CR 702.173a).
    /// The ledger is cleared at cleanup (CR 514) by `turns::run_cleanup`.
    /// `casting::casting_variant_candidates` checks the ledger to surface
    /// `CastingVariant::Freerunning`; `casting_costs` substitutes the
    /// Freerunning cost for the printed cost. Fully wired.
    Freerunning(ManaCost),

    /// CR 702.191a: Increment — spell-cast trigger synthesized in
    /// `database::synthesis::synthesize_increment`.
    Increment,

    /// Digital-only Specialize (Alchemy Horizons: Baldur's Gate) — not in the
    /// Comprehensive Rules; behavior follows MTG Arena. "{cost}, Discard a
    /// colored card or a card with a basic land subtype: This permanent becomes
    /// the matching color-specialized face permanently." Activated ability,
    /// sorcery speed. The keyword carries only the activation mana cost; the
    /// discard filter and color selection are built at synthesis time.
    ///
    /// Runtime: `database::synthesis::synthesize_specialize` builds a sorcery-
    /// speed `AbilityKind::Activated` with `Effect::Specialize` and
    /// `AbilityCost::Composite { Mana + Discard { filter: specialize_discard_filter } }`.
    /// `effects::specialize::resolve` reads the discarded card's LKI snapshot to
    /// determine eligible colors via `game::specialize::eligible_specialize_colors`,
    /// then either calls `specialize_permanent` directly (one option) or sets
    /// `WaitingFor::SpecializeColor` for the player to choose.
    /// `engine_resolution_choices` dispatches `GameAction::ChooseSpecializeColor`
    /// to complete the transformation. Fully wired.
    Specialize(ManaCost),

    /// CR 702.48a: "[Quality] offering" — as an additional cost to cast this
    /// spell, you may sacrifice a [Quality] permanent. If you do, this spell's
    /// total cost is reduced by the sacrificed permanent's mana cost (CR 702.48c),
    /// and you may cast this spell any time you could cast an instant. Carries
    /// the canonical subtype string (e.g. "Spirit", "Dragon"). Runtime behavior
    /// is fully wired: timing unlock, sacrifice selection, and cost reduction in
    /// `casting_costs.rs`.
    Offering(String),

    /// Fallback for unrecognized keywords.
    Unknown(String),
}

/// The engine's keyword-list representation policy for a newly granted keyword
/// instance, shared by the battlefield (layer 6) and off-zone keyword paths so
/// they cannot diverge. It preserves existing battlefield behaviour; the order in
/// which grants are applied (CR 613.7 timestamps) is the caller's effect
/// ordering, not decided here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeywordGrantPolicy {
    /// Identical instances are kept, each as its own entry (see
    /// [`Keyword::instances_must_coexist`]): Toxic's total sums them
    /// (CR 702.164b); Sunburst and Bloodthirst count them per instance.
    Accumulate,
    /// The latest applied grant replaces every earlier entry of the same variant
    /// (see [`Keyword::overrides_same_kind_on_grant`]): Crew, Saddle and Enchant
    /// are single-value representations.
    ReplaceSameVariant,
    /// Distinct keyword values coexist. Preserve the existing representation's
    /// exact-value deduplication; this does not determine companion-trigger
    /// multiplicity.
    DedupeIdentical,
}

impl Keyword {
    /// CR 702.37a/e: Construct a Morph keyword from either a ManaCost or AbilityCost.
    pub fn morph(cost: impl Into<MorphCost>) -> Self {
        Self::Morph(cost.into())
    }

    /// Whether this keyword should appear in the battlefield card's compact
    /// badge strip. The strip communicates abilities that remain relevant to
    /// the object as a permanent: combat, protection, live characteristics,
    /// activated abilities, and triggers sourced from the battlefield.
    ///
    /// This is an engine-owned presentation classification. It intentionally
    /// omits cast-, hand-, graveyard-, and enters-only keywords (for example,
    /// Evoke and Ravenous) while preserving the complete `keywords` list for
    /// card previews and all rules processing.
    pub fn is_battlefield_display_relevant(&self) -> bool {
        match self {
            // Combat, damage, and evasion
            Keyword::Flying
            | Keyword::FirstStrike
            | Keyword::DoubleStrike
            | Keyword::Trample
            | Keyword::TrampleOverPlaneswalkers
            | Keyword::Deathtouch
            | Keyword::Lifelink
            | Keyword::Vigilance
            | Keyword::Haste
            | Keyword::Reach
            | Keyword::Defender
            | Keyword::Menace
            | Keyword::Fear
            | Keyword::Intimidate
            | Keyword::Skulk
            | Keyword::Shadow
            | Keyword::Horsemanship
            | Keyword::Wither
            | Keyword::Infect
            | Keyword::Afflict(_)
            | Keyword::Landwalk(_)
            | Keyword::Rampage(_)
            | Keyword::Absorb(_)
            | Keyword::Banding
            | Keyword::BandsWithOther(_)
            | Keyword::Decayed
            | Keyword::Unleash
            | Keyword::Poisonous(_)
            | Keyword::Toxic(_) => true,

            // Live characteristics, protection, and attachment constraints
            Keyword::Indestructible
            | Keyword::Hexproof
            | Keyword::HexproofFrom(_)
            | Keyword::Shroud
            | Keyword::Devoid
            | Keyword::Changeling
            | Keyword::Phasing
            | Keyword::Protection(_)
            | Keyword::Ward(_)
            | Keyword::Enchant(_)
            | Keyword::TotemArmor
            | Keyword::LivingMetal
            | Keyword::Daybound
            | Keyword::Nightbound => true,

            // Activated abilities available from the battlefield
            Keyword::Reconfigure(_)
            | Keyword::Equip(_)
            | Keyword::Crew { .. }
            | Keyword::Outlast(_)
            | Keyword::Fortify(_)
            | Keyword::Craft { .. }
            | Keyword::LevelUp(_)
            | Keyword::Saddle(_)
            | Keyword::Transfigure(_)
            | Keyword::Station
            | Keyword::Specialize(_) => true,

            // Triggered and ongoing abilities sourced from the battlefield
            Keyword::Prowess
            | Keyword::Undying
            | Keyword::Persist
            | Keyword::Exalted
            | Keyword::Flanking
            | Keyword::Evolve
            | Keyword::Extort
            | Keyword::Ascend
            | Keyword::Storied
            | Keyword::StartYourEngines
            | Keyword::Modular(_)
            | Keyword::Renown(_)
            | Keyword::Annihilator(_)
            | Keyword::Bushido(_)
            | Keyword::Frenzy(_)
            | Keyword::Soulbond
            | Keyword::Battlecry
            | Keyword::Afterlife(_)
            | Keyword::Fading(_)
            | Keyword::Vanishing(_)
            | Keyword::Echo(_)
            | Keyword::Impending { .. }
            | Keyword::CumulativeUpkeep(_)
            | Keyword::Haunt
            | Keyword::Ingest
            | Keyword::Melee
            | Keyword::Mentor
            | Keyword::Myriad
            | Keyword::Provoke
            | Keyword::Mobilize(_)
            | Keyword::Dethrone
            | Keyword::DoubleTeam
            | Keyword::Graft(_)
            | Keyword::Soulshift(_)
            | Keyword::Firebending(_)
            | Keyword::Champion(_)
            | Keyword::Training => true,

            // Cast-, zone-, deckbuilding-, or enters-only keywords; they are
            // deliberately hidden from the battlefield badge strip.
            Keyword::Flash
            | Keyword::StartingIntensity(_)
            | Keyword::Cascade
            | Keyword::Exploit
            | Keyword::Explore
            | Keyword::Dredge(_)
            | Keyword::Fabricate(_)
            | Keyword::Tribute(_)
            | Keyword::Unearth(_)
            | Keyword::Convoke
            | Keyword::Waterbend
            | Keyword::Delve
            | Keyword::Riot
            | Keyword::EtbCounter { .. }
            | Keyword::LivingWeapon
            | Keyword::JobSelect
            | Keyword::Bestow(_)
            | Keyword::Embalm(_)
            | Keyword::Eternalize(_)
            | Keyword::Kicker(_)
            | Keyword::Cycling(_)
            | Keyword::Flashback(_)
            | Keyword::Partner(_)
            | Keyword::Companion(_)
            | Keyword::Ninjutsu(_)
            | Keyword::CommanderNinjutsu(_)
            | Keyword::Prowl(_)
            | Keyword::Morph(_)
            | Keyword::Megamorph(_)
            | Keyword::Mayhem(_)
            | Keyword::Madness(_)
            | Keyword::Miracle(_)
            | Keyword::Dash(_)
            | Keyword::Emerge(_)
            | Keyword::Escape(_)
            | Keyword::Harmonize(_)
            | Keyword::Evoke(_)
            | Keyword::Foretell(_)
            | Keyword::Mutate(_)
            | Keyword::Disturb(_)
            | Keyword::Disguise(_)
            | Keyword::Blitz(_)
            | Keyword::Overload(_)
            | Keyword::Spectacle(_)
            | Keyword::Surge(_)
            | Keyword::Encore(_)
            | Keyword::Buyback(_)
            | Keyword::Casualty(_)
            | Keyword::Entwine(_)
            | Keyword::Scavenge(_)
            | Keyword::Reinforce { .. }
            | Keyword::Prototype { .. }
            | Keyword::Plot(_)
            | Keyword::Offspring(_)
            | Keyword::Affinity(_)
            | Keyword::Epic
            | Keyword::Fuse
            | Keyword::Gravestorm
            | Keyword::Hideaway(_)
            | Keyword::Improvise
            | Keyword::Rebound
            | Keyword::Retrace
            | Keyword::Ripple(_)
            | Keyword::SplitSecond
            | Keyword::Storm
            | Keyword::Suspend { .. }
            | Keyword::Totem
            | Keyword::Warp(_)
            | Keyword::Sneak(_)
            | Keyword::WebSlinging(_)
            | Keyword::Gift(_)
            | Keyword::Discover(_)
            | Keyword::Spree
            | Keyword::Tiered
            | Keyword::Ravenous
            | Keyword::Enlist
            | Keyword::ReadAhead
            | Keyword::Compleated
            | Keyword::Conspire
            | Keyword::Demonstrate
            | Keyword::Bloodthirst(_)
            | Keyword::Amplify(_)
            | Keyword::Devour { .. }
            | Keyword::Teamwork(_)
            | Keyword::Backup(_)
            | Keyword::Squad(_)
            | Keyword::Typecycling { .. }
            | Keyword::Splice { .. }
            | Keyword::Bargain
            | Keyword::Sunburst
            | Keyword::Assist
            | Keyword::Augment
            | Keyword::Aftermath
            | Keyword::JumpStart
            | Keyword::Cipher
            | Keyword::Transmute(_)
            | Keyword::Escalate(_)
            | Keyword::Recover(_)
            | Keyword::Cleave(_)
            | Keyword::Undaunted
            | Keyword::Paradigm
            | Keyword::Replicate(_)
            | Keyword::Awaken { .. }
            | Keyword::ForMirrodin
            | Keyword::MoreThanMeetsTheEye(_)
            | Keyword::Freerunning(_)
            | Keyword::Increment
            | Keyword::Offering(_)
            | Keyword::Unknown(_) => false,
        }
    }

    /// CR 122.1b: Promote a bare `KeywordKind` (as stored on `CounterType::Keyword`)
    /// to the full `Keyword` enum for insertion into an object's keyword list.
    /// Every enumerated keyword-counter kind maps to a parameterless Keyword
    /// variant (keyword counters never carry parameters like Ward N or Afflict N),
    /// so this is lossless for the CR-enumerated set. Returns `None` for any
    /// `KeywordKind` whose full `Keyword` variant requires parameters we cannot
    /// synthesize from a bare counter.
    pub fn promote_keyword_kind(kind: KeywordKind) -> Option<Self> {
        Some(match kind {
            KeywordKind::Flying => Keyword::Flying,
            KeywordKind::FirstStrike => Keyword::FirstStrike,
            KeywordKind::DoubleStrike => Keyword::DoubleStrike,
            KeywordKind::Deathtouch => Keyword::Deathtouch,
            KeywordKind::Decayed => Keyword::Decayed,
            KeywordKind::Exalted => Keyword::Exalted,
            KeywordKind::Haste => Keyword::Haste,
            KeywordKind::Hexproof => Keyword::Hexproof,
            KeywordKind::Indestructible => Keyword::Indestructible,
            KeywordKind::Lifelink => Keyword::Lifelink,
            KeywordKind::Menace => Keyword::Menace,
            KeywordKind::Reach => Keyword::Reach,
            KeywordKind::Shadow => Keyword::Shadow,
            KeywordKind::Trample => Keyword::Trample,
            KeywordKind::Vigilance => Keyword::Vigilance,
            _ => return None,
        })
    }

    pub fn kind(&self) -> KeywordKind {
        match self {
            Keyword::Flying => KeywordKind::Flying,
            Keyword::FirstStrike => KeywordKind::FirstStrike,
            Keyword::DoubleStrike => KeywordKind::DoubleStrike,
            Keyword::Trample => KeywordKind::Trample,
            Keyword::TrampleOverPlaneswalkers => KeywordKind::TrampleOverPlaneswalkers,
            Keyword::Deathtouch => KeywordKind::Deathtouch,
            Keyword::Lifelink => KeywordKind::Lifelink,
            Keyword::Vigilance => KeywordKind::Vigilance,
            Keyword::Haste => KeywordKind::Haste,
            Keyword::Reach => KeywordKind::Reach,
            Keyword::Defender => KeywordKind::Defender,
            Keyword::Menace => KeywordKind::Menace,
            Keyword::Indestructible => KeywordKind::Indestructible,
            Keyword::Hexproof | Keyword::HexproofFrom(_) => KeywordKind::Hexproof,
            Keyword::Shroud => KeywordKind::Shroud,
            Keyword::Flash => KeywordKind::Flash,
            Keyword::Fear => KeywordKind::Fear,
            Keyword::Intimidate => KeywordKind::Intimidate,
            Keyword::Skulk => KeywordKind::Skulk,
            Keyword::Shadow => KeywordKind::Shadow,
            Keyword::Horsemanship => KeywordKind::Horsemanship,
            Keyword::Wither => KeywordKind::Wither,
            Keyword::Infect => KeywordKind::Infect,
            Keyword::Afflict(_) => KeywordKind::Afflict,
            Keyword::StartingIntensity(_) => KeywordKind::Unknown,
            Keyword::Prowess => KeywordKind::Prowess,
            Keyword::Undying => KeywordKind::Undying,
            Keyword::Persist => KeywordKind::Persist,
            Keyword::Cascade => KeywordKind::Cascade,
            Keyword::Exalted => KeywordKind::Exalted,
            Keyword::Flanking => KeywordKind::Flanking,
            Keyword::Evolve => KeywordKind::Evolve,
            Keyword::Extort => KeywordKind::Extort,
            Keyword::Exploit => KeywordKind::Exploit,
            Keyword::Explore => KeywordKind::Explore,
            Keyword::Ascend => KeywordKind::Ascend,
            Keyword::Storied => KeywordKind::Storied,
            Keyword::StartYourEngines => KeywordKind::StartYourEngines,
            Keyword::Dredge(_) => KeywordKind::Dredge,
            Keyword::Modular(_) => KeywordKind::Modular,
            Keyword::Renown(_) => KeywordKind::Renown,
            Keyword::Graft(_) => KeywordKind::Graft,
            Keyword::Fabricate(_) => KeywordKind::Fabricate,
            Keyword::Annihilator(_) => KeywordKind::Annihilator,
            Keyword::Bushido(_) => KeywordKind::Bushido,
            Keyword::Frenzy(_) => KeywordKind::Frenzy,
            Keyword::Tribute(_) => KeywordKind::Tribute,
            Keyword::Soulbond => KeywordKind::Soulbond,
            Keyword::BandsWithOther(_) => KeywordKind::BandsWithOther,
            Keyword::Unearth(_) => KeywordKind::Unearth,
            Keyword::Convoke => KeywordKind::Convoke,
            Keyword::Waterbend => KeywordKind::Waterbend,
            Keyword::Delve => KeywordKind::Delve,
            Keyword::Devoid => KeywordKind::Devoid,
            Keyword::Changeling => KeywordKind::Changeling,
            Keyword::Phasing => KeywordKind::Phasing,
            Keyword::Battlecry => KeywordKind::Battlecry,
            Keyword::Decayed => KeywordKind::Decayed,
            Keyword::Unleash => KeywordKind::Unleash,
            Keyword::Riot => KeywordKind::Riot,
            Keyword::Afterlife(_) => KeywordKind::Afterlife,
            Keyword::Enchant(_) => KeywordKind::Enchant,
            Keyword::EtbCounter { .. } => KeywordKind::EtbCounter,
            Keyword::Reconfigure(_) => KeywordKind::Reconfigure,
            Keyword::LivingWeapon => KeywordKind::LivingWeapon,
            Keyword::JobSelect => KeywordKind::JobSelect,
            Keyword::TotemArmor => KeywordKind::TotemArmor,
            Keyword::Bestow(_) => KeywordKind::Bestow,
            Keyword::Embalm(_) => KeywordKind::Embalm,
            Keyword::Eternalize(_) => KeywordKind::Eternalize,
            Keyword::Fading(_) => KeywordKind::Fading,
            Keyword::Vanishing(_) => KeywordKind::Vanishing,
            Keyword::Protection(_) => KeywordKind::Protection,
            Keyword::Kicker(_) => KeywordKind::Kicker,
            Keyword::Cycling(_) => KeywordKind::Cycling,
            Keyword::Typecycling { .. } => KeywordKind::Typecycling,
            Keyword::Flashback(_) => KeywordKind::Flashback,
            Keyword::Retrace => KeywordKind::Retrace,
            Keyword::Ward(_) => KeywordKind::Ward,
            Keyword::Equip(_) => KeywordKind::Equip,
            Keyword::Landwalk(_) => KeywordKind::Landwalk,
            Keyword::Rampage(_) => KeywordKind::Rampage,
            Keyword::Absorb(_) => KeywordKind::Absorb,
            Keyword::Crew { .. } => KeywordKind::Crew,
            Keyword::Partner(PartnerType::DoctorsCompanion) => KeywordKind::Doctor,
            Keyword::Partner(PartnerType::ChooseABackground) => KeywordKind::Background,
            Keyword::Partner(_) => KeywordKind::Partner,
            Keyword::Companion(_) => KeywordKind::Companion,
            Keyword::CommanderNinjutsu(_) => KeywordKind::CommanderNinjutsu,
            Keyword::Ninjutsu(_) => KeywordKind::Ninjutsu,
            Keyword::Sneak(_) => KeywordKind::Sneak,
            Keyword::Mutate(_) => KeywordKind::Mutate,
            Keyword::Escape(_) => KeywordKind::Escape,
            Keyword::Morph(_) => KeywordKind::Morph,
            Keyword::Megamorph(_) => KeywordKind::Megamorph,
            Keyword::Madness(_) => KeywordKind::Madness,
            // CR 702.168: Disguise — its own discriminant kind (mirrors Morph)
            // so `HasKeywordKind { Disguise }` selects face-up disguise creatures
            // rather than being folded into the shared `Unknown` catch-all.
            Keyword::Disguise(_) => KeywordKind::Disguise,
            Keyword::Mayhem(_) => KeywordKind::Mayhem,
            Keyword::Suspend { .. } => KeywordKind::Suspend,
            Keyword::Blitz(_) => KeywordKind::Blitz,
            Keyword::Disturb(_) => KeywordKind::Disturb,
            Keyword::Foretell(_) => KeywordKind::Foretell,
            Keyword::Miracle(_) => KeywordKind::Miracle,
            Keyword::Plot(_) => KeywordKind::Plot,
            Keyword::Gift(_) => KeywordKind::Gift,
            Keyword::Outlast(_) => KeywordKind::Outlast,
            Keyword::Dash(_) => KeywordKind::Dash,
            Keyword::Craft { .. } => KeywordKind::Craft,
            Keyword::Harmonize(_) => KeywordKind::Harmonize,
            Keyword::Warp(_) => KeywordKind::Warp,
            Keyword::Devour { .. } => KeywordKind::Devour,
            Keyword::Offspring(_) => KeywordKind::Offspring,
            Keyword::Splice { .. } => KeywordKind::Splice,
            Keyword::Bargain => KeywordKind::Bargain,
            Keyword::Sunburst => KeywordKind::Sunburst,
            Keyword::Champion(_) => KeywordKind::Champion,
            Keyword::Training => KeywordKind::Training,
            Keyword::Assist => KeywordKind::Assist,
            Keyword::Augment => KeywordKind::Augment,
            Keyword::Aftermath => KeywordKind::Aftermath,
            Keyword::JumpStart => KeywordKind::JumpStart,
            Keyword::Cipher => KeywordKind::Cipher,
            Keyword::Transmute(_) => KeywordKind::Transmute,
            Keyword::Transfigure(_) => KeywordKind::Transfigure,
            Keyword::Cleave(_) => KeywordKind::Cleave,
            Keyword::Undaunted => KeywordKind::Undaunted,
            Keyword::Station => KeywordKind::Station,
            Keyword::Paradigm => KeywordKind::Paradigm,
            Keyword::Replicate(_) => KeywordKind::Replicate,
            Keyword::Awaken { .. } => KeywordKind::Awaken,
            Keyword::ForMirrodin => KeywordKind::ForMirrodin,
            Keyword::MoreThanMeetsTheEye(_) => KeywordKind::MoreThanMeetsTheEye,
            Keyword::Freerunning(_) => KeywordKind::Freerunning,
            Keyword::Increment => KeywordKind::Increment,
            Keyword::Firebending(_) => KeywordKind::Firebending,
            Keyword::Specialize(_) => KeywordKind::Specialize,
            Keyword::Offering(_) => KeywordKind::Offering,
            Keyword::Escalate(_) => KeywordKind::Escalate,
            Keyword::Recover(_) => KeywordKind::Recover,
            // CR 702.102: Fuse — the runtime cast layer reads this kind to offer
            // the fuse casting variant for split cards in hand.
            Keyword::Fuse => KeywordKind::Fuse,
            Keyword::Unknown(_) => KeywordKind::Unknown,
            // Variants whose KeywordKind axis is currently the catch-all `Unknown`
            // because the AI/coverage layer that consumes `KeywordKind` does not
            // need to distinguish them yet. Listed exhaustively so that adding a
            // new `Keyword::*` variant is a compile error here — at which point
            // the author either adds a matching `KeywordKind::*` variant or maps
            // the new arm to `Unknown` explicitly. Do NOT replace this list with
            // a `_ => Unknown` wildcard; that defeats the whole point.
            Keyword::Affinity(_)
            | Keyword::Amplify(_)
            | Keyword::Backup(_)
            | Keyword::Banding
            | Keyword::Bloodthirst(_)
            | Keyword::Buyback(_)
            | Keyword::Casualty(_)
            | Keyword::Compleated
            | Keyword::Conspire
            | Keyword::CumulativeUpkeep(_)
            | Keyword::Daybound
            | Keyword::Demonstrate
            | Keyword::Dethrone
            | Keyword::Discover(_)
            | Keyword::DoubleTeam
            | Keyword::Echo(_)
            | Keyword::Emerge(_)
            | Keyword::Encore(_)
            | Keyword::Enlist
            | Keyword::Entwine(_)
            | Keyword::Epic
            | Keyword::Evoke(_)
            | Keyword::Fortify(_)
            | Keyword::Gravestorm
            | Keyword::Haunt
            | Keyword::Hideaway(_)
            | Keyword::Impending { .. }
            | Keyword::Improvise
            | Keyword::Ingest
            | Keyword::LevelUp(_)
            | Keyword::LivingMetal
            | Keyword::Melee
            | Keyword::Mentor
            | Keyword::Mobilize(_)
            | Keyword::Myriad
            | Keyword::Nightbound
            | Keyword::Overload(_)
            | Keyword::Poisonous(_)
            | Keyword::Prototype { .. }
            | Keyword::Provoke
            | Keyword::Prowl(_)
            | Keyword::Ravenous
            | Keyword::ReadAhead
            | Keyword::Rebound
            | Keyword::Reinforce { .. }
            | Keyword::Ripple(_)
            | Keyword::Saddle(_)
            | Keyword::Teamwork(_)
            | Keyword::Scavenge(_)
            | Keyword::Soulshift(_)
            | Keyword::Spectacle(_)
            | Keyword::SplitSecond
            | Keyword::Spree
            | Keyword::Tiered
            | Keyword::Squad(_)
            | Keyword::Storm
            | Keyword::Surge(_)
            | Keyword::Totem
            | Keyword::Toxic(_)
            | Keyword::WebSlinging(_) => KeywordKind::Unknown,
        }
    }

    /// True when [`Keyword::kind`] IDENTIFIES this keyword ability — the
    /// returned `KeywordKind` names this ability and no other, so a kind-level
    /// presence test ("does it have suspend?", CR 702.62a) asks exactly the
    /// question the Oracle text asks.
    ///
    /// False in exactly two situations, each of which makes a kind-level test
    /// answer a DIFFERENT question than the printed text:
    ///
    ///   * `KeywordKind::Unknown` — the catch-all bucket the `kind()` match
    ///     above assigns to ~60 unrelated keywords (`Banding`, `Melee`,
    ///     `Storm`, `Toxic`, `Echo`, `StartingIntensity`, …). "Has an
    ///     Unknown-kind keyword" is TRUE for a creature with banding when the
    ///     text asked about storm. The off-zone keyword ledger
    ///     (`game::off_zone_characteristics`) is kind-indexed as well, so these
    ///     keywords have no per-ability presence answer off the battlefield at
    ///     all.
    ///   * the families whose PRINTED keyword name varies with the parameter:
    ///     "protection from red" (CR 702.16a), "hexproof from black"
    ///     (CR 702.11d — which shares `KeywordKind::Hexproof` with plain
    ///     hexproof), "islandwalk" (CR 702.14a), "landcycling" (CR 702.29e),
    ///     and the partner family (CR 702.124a). Each parameter value is its
    ///     own keyword ability, and they all share one kind.
    ///
    /// A `false` answer means "no exact presence test exists", NOT "use
    /// `FilterProp::WithKeyword`/`WithoutKeyword` instead": those props are
    /// discriminant-matched on the live-object path
    /// (`game::keywords::has_keyword`) and value-matched on the snapshot paths
    /// (`game::filter::spell_record_matches_property`), so neither is a
    /// per-ability test either — the first cannot separate protection from red
    /// from protection from blue, and the second cannot separate `Suspend 4—{U}`
    /// from `Suspend 0—{}`. Callers should strict-fail so coverage stays honest.
    ///
    /// Deliberately conservative: `Partner(DoctorsCompanion)` and
    /// `Partner(ChooseABackground)` do get their own kinds, but the whole
    /// partner family answers `false` because under-reporting injectivity only
    /// costs a strict failure, while over-reporting it ships a wrong guard.
    ///
    /// Maintenance: this is a hand-derived property of the `kind()` match above,
    /// so the census below is exhaustive for the same reason that one is — adding
    /// a `Keyword` variant fails compilation here until the author makes the
    /// injectivity call.
    ///
    /// Do NOT collapse the `true` arm back into an `other => other.kind() !=
    /// KeywordKind::Unknown` fallback. That derivation is only sound while every
    /// non-`Unknown` kind has exactly one `Keyword` variant producing it, which is
    /// a property of the *current* `kind()` match rather than a guarantee: a new
    /// variant that aliases an existing non-`Unknown` kind (the
    /// `Hexproof`/`HexproofFrom` shape) would silently answer `true` and ship the
    /// wrong guard. A new parameterized family whose parameter renames the printed
    /// keyword belongs in the first `false` arm.
    pub fn kind_identifies_ability(&self) -> bool {
        match self {
            // CR 702.11d + CR 702.14a + CR 702.16a + CR 702.29e + CR 702.124a:
            // the PRINTED keyword ability name varies with the parameter, so a
            // single kind spans several distinct abilities and no kind-level test
            // can separate them.
            Keyword::Hexproof
            | Keyword::HexproofFrom(_)
            | Keyword::Landwalk(_)
            | Keyword::Partner(_)
            | Keyword::Protection(_)
            | Keyword::Typecycling { .. } => false,

            // The `KeywordKind::Unknown` catch-all bucket — "has an Unknown-kind
            // keyword" is true for a creature with banding when the text asked
            // about storm, and the kind-indexed off-zone ledger has no per-ability
            // answer for these at all.
            Keyword::Affinity(_)
            | Keyword::Amplify(_)
            | Keyword::Backup(_)
            | Keyword::Banding
            | Keyword::Bloodthirst(_)
            | Keyword::Buyback(_)
            | Keyword::Casualty(_)
            | Keyword::Compleated
            | Keyword::Conspire
            | Keyword::CumulativeUpkeep(_)
            | Keyword::Daybound
            | Keyword::Demonstrate
            | Keyword::Dethrone
            | Keyword::Discover(_)
            | Keyword::DoubleTeam
            | Keyword::Echo(_)
            | Keyword::Emerge(_)
            | Keyword::Encore(_)
            | Keyword::Enlist
            | Keyword::Entwine(_)
            | Keyword::Epic
            | Keyword::Evoke(_)
            | Keyword::Fortify(_)
            | Keyword::Gravestorm
            | Keyword::Haunt
            | Keyword::Hideaway(_)
            | Keyword::Impending { .. }
            | Keyword::Improvise
            | Keyword::Ingest
            | Keyword::LevelUp(_)
            | Keyword::LivingMetal
            | Keyword::Melee
            | Keyword::Mentor
            | Keyword::Mobilize(_)
            | Keyword::Myriad
            | Keyword::Nightbound
            | Keyword::Overload(_)
            | Keyword::Poisonous(_)
            | Keyword::Prototype { .. }
            | Keyword::Provoke
            | Keyword::Prowl(_)
            | Keyword::Ravenous
            | Keyword::ReadAhead
            | Keyword::Rebound
            | Keyword::Reinforce { .. }
            | Keyword::Ripple(_)
            | Keyword::Saddle(_)
            | Keyword::Scavenge(_)
            | Keyword::Soulshift(_)
            | Keyword::Spectacle(_)
            | Keyword::SplitSecond
            | Keyword::Spree
            | Keyword::Tiered
            | Keyword::Squad(_)
            | Keyword::StartingIntensity(_)
            | Keyword::Storm
            | Keyword::Surge(_)
            | Keyword::Teamwork(_)
            | Keyword::Totem
            | Keyword::Toxic(_)
            | Keyword::Unknown(_)
            | Keyword::WebSlinging(_) => false,

            // 1:1 with their kind: the kind names this ability and no other, so a
            // kind-level presence test asks exactly what the Oracle text asks.
            Keyword::Absorb(_)
            | Keyword::Afflict(_)
            | Keyword::Afterlife(_)
            | Keyword::Aftermath
            | Keyword::Annihilator(_)
            | Keyword::Ascend
            | Keyword::Assist
            | Keyword::Augment
            | Keyword::Awaken { .. }
            | Keyword::BandsWithOther(_)
            | Keyword::Bargain
            | Keyword::Battlecry
            | Keyword::Bestow(_)
            | Keyword::Blitz(_)
            | Keyword::Bushido(_)
            | Keyword::Cascade
            | Keyword::Champion(_)
            | Keyword::Changeling
            | Keyword::Cipher
            | Keyword::Cleave(_)
            | Keyword::CommanderNinjutsu(_)
            | Keyword::Companion(_)
            | Keyword::Convoke
            | Keyword::Craft { .. }
            | Keyword::Crew { .. }
            | Keyword::Cycling(_)
            | Keyword::Dash(_)
            | Keyword::Deathtouch
            | Keyword::Decayed
            | Keyword::Defender
            | Keyword::Delve
            | Keyword::Devoid
            | Keyword::Devour { .. }
            | Keyword::Disguise(_)
            | Keyword::Disturb(_)
            | Keyword::DoubleStrike
            | Keyword::Dredge(_)
            | Keyword::Embalm(_)
            | Keyword::Enchant(_)
            | Keyword::Equip(_)
            | Keyword::Escalate(_)
            | Keyword::Escape(_)
            | Keyword::EtbCounter { .. }
            | Keyword::Eternalize(_)
            | Keyword::Evolve
            | Keyword::Exalted
            | Keyword::Exploit
            | Keyword::Explore
            | Keyword::Extort
            | Keyword::Fabricate(_)
            | Keyword::Fading(_)
            | Keyword::Fear
            | Keyword::Firebending(_)
            | Keyword::FirstStrike
            | Keyword::Flanking
            | Keyword::Flash
            | Keyword::Flashback(_)
            | Keyword::Flying
            | Keyword::ForMirrodin
            | Keyword::Foretell(_)
            | Keyword::Freerunning(_)
            | Keyword::Frenzy(_)
            | Keyword::Fuse
            | Keyword::Gift(_)
            | Keyword::Graft(_)
            | Keyword::Harmonize(_)
            | Keyword::Haste
            | Keyword::Horsemanship
            | Keyword::Increment
            | Keyword::Indestructible
            | Keyword::Infect
            | Keyword::Intimidate
            | Keyword::JobSelect
            | Keyword::JumpStart
            | Keyword::Kicker(_)
            | Keyword::Lifelink
            | Keyword::LivingWeapon
            | Keyword::Madness(_)
            | Keyword::Mayhem(_)
            | Keyword::Megamorph(_)
            | Keyword::Menace
            | Keyword::Miracle(_)
            | Keyword::Modular(_)
            | Keyword::MoreThanMeetsTheEye(_)
            | Keyword::Morph(_)
            | Keyword::Mutate(_)
            | Keyword::Ninjutsu(_)
            | Keyword::Offering(_)
            | Keyword::Offspring(_)
            | Keyword::Outlast(_)
            | Keyword::Paradigm
            | Keyword::Persist
            | Keyword::Phasing
            | Keyword::Plot(_)
            | Keyword::Prowess
            | Keyword::Rampage(_)
            | Keyword::Reach
            | Keyword::Reconfigure(_)
            | Keyword::Recover(_)
            | Keyword::Renown(_)
            | Keyword::Replicate(_)
            | Keyword::Retrace
            | Keyword::Riot
            | Keyword::Shadow
            | Keyword::Shroud
            | Keyword::Skulk
            | Keyword::Sneak(_)
            | Keyword::Soulbond
            | Keyword::Specialize(_)
            | Keyword::Splice { .. }
            | Keyword::StartYourEngines
            | Keyword::Station
            | Keyword::Storied
            | Keyword::Sunburst
            | Keyword::Suspend { .. }
            | Keyword::TotemArmor
            | Keyword::Training
            | Keyword::Trample
            | Keyword::TrampleOverPlaneswalkers
            | Keyword::Transfigure(_)
            | Keyword::Transmute(_)
            | Keyword::Tribute(_)
            | Keyword::Undaunted
            | Keyword::Undying
            | Keyword::Unearth(_)
            | Keyword::Unleash
            | Keyword::Vanishing(_)
            | Keyword::Vigilance
            | Keyword::Ward(_)
            | Keyword::Warp(_)
            | Keyword::Waterbend
            | Keyword::Wither => {
                // The census above is hand-derived, so it can disagree with
                // `kind()` in a way the compiler cannot see: a variant listed
                // here but mapped to the catch-all would hand a kind-level
                // presence test the shared `Unknown` bucket — the exact
                // over-report this predicate exists to prevent. Only this arm
                // can be wrong that way (the other two answer `false`, which is
                // always safe), and the predicate runs at parse time, so pin the
                // invariant rather than deriving it.
                debug_assert_ne!(
                    self.kind(),
                    KeywordKind::Unknown,
                    "{self:?} is censused as kind-identifying but maps to the Unknown bucket",
                );
                true
            }
        }
    }

    /// CR 702.1d: "with [keyword ability]" means "with a [keyword ability]
    /// ability", so "creature you control with modular" names a modular ability of
    /// any number. Looks up the engine kind for a bare parameterized keyword through
    /// the same parameter table as `FromStr`. The lookup returns one kind and does
    /// not combine separate kinds such as `Cycling` and `Typecycling` (CR 702.29e).
    ///
    /// `None` when the parameter table does not read `name` with an empty
    /// parameter (not a parameterized keyword, or one such as awaken or enchant
    /// that needs its parameter), or when no kind-level test is exact for it (see
    /// [`Keyword::kind_identifies_ability`]). Morph and ninjutsu are also `None`:
    /// megamorph (CR 702.37b) and commander ninjutsu (CR 702.49d) are variants of
    /// them with a kind of their own, which a test for one kind would leave out.
    ///
    /// Companion is the exception: its parameter is a deckbuilding condition that
    /// never parses empty (CR 702.139a), so its bare name is answered before the
    /// table lookup.
    pub fn bare_parameterized_kind(name: &str) -> Option<KeywordKind> {
        if name.eq_ignore_ascii_case("companion") {
            return Some(KeywordKind::Companion);
        }
        let Ok(keyword) = Keyword::from_str(&format!("{name}:"));
        let has_separate_variant = matches!(keyword, Keyword::Morph(_) | Keyword::Ninjutsu(_));
        (keyword.kind_identifies_ability() && !has_separate_variant).then(|| keyword.kind())
    }

    /// CR 601.2f + CR 707.2: Keywords that only function while a player is
    /// casting a spell. A token created by `CopyTokenOf` was not cast, so these
    /// keywords are inert on the copy and are stripped at creation time so the
    /// token does not display cast-only reminders (Offspring, Kicker, etc.).
    ///
    /// Maintenance note: every new alternative-cost or additional-cost casting
    /// keyword added to `Keyword` must also be added here, or token copies of
    /// permanents carrying it re-introduce the inert-reminder display bug.
    ///
    /// Deliberately excluded: `Prototype` — CR 719.2a makes the alternative
    /// characteristics part of the object's copiable values and CR 719.3d
    /// treats a copy of a prototyped permanent as itself prototyped, so the
    /// keyword must survive copying.
    pub fn is_spell_casting_only(&self) -> bool {
        matches!(
            self,
            Keyword::Offspring(_)
                | Keyword::Kicker(_)
                | Keyword::Buyback(_)
                | Keyword::Flashback(_)
                | Keyword::Retrace
                | Keyword::Blitz(_)
                | Keyword::Dash(_)
                | Keyword::Sneak(_)
                | Keyword::Ninjutsu(_)
                | Keyword::Mutate(_)
                | Keyword::Escape(_)
                | Keyword::Foretell(_)
                | Keyword::Plot(_)
                | Keyword::Miracle(_)
                | Keyword::Gift(_)
                | Keyword::Bargain
                | Keyword::Replicate(_)
                | Keyword::Squad(_)
                | Keyword::Conspire
                | Keyword::Harmonize(_)
                | Keyword::Casualty(_)
                | Keyword::Aftermath
                | Keyword::Disturb(_)
                | Keyword::JumpStart
                | Keyword::Cipher
                | Keyword::Evoke(_)
                | Keyword::Emerge(_)
                | Keyword::Bestow(_)
                | Keyword::Madness(_)
                | Keyword::Suspend { .. }
                | Keyword::Morph(_)
                | Keyword::Megamorph(_)
                | Keyword::Disguise(_)
                | Keyword::Spectacle(_)
                | Keyword::Surge(_)
                | Keyword::Overload(_)
                | Keyword::Splice { .. }
                | Keyword::Escalate(_)
                | Keyword::Prowl(_)
                | Keyword::Impending { .. }
                | Keyword::MoreThanMeetsTheEye(_)
                | Keyword::Freerunning(_)
                // CR 601.2b/f: Teamwork is an optional additional cast cost; it
                // is inert on a non-cast token copy.
                | Keyword::Teamwork(_)
        )
    }

    /// CR 113.2c: keywords whose multiple instances each function separately AND
    /// are printed in Oracle text as repeated bare words, so every printed
    /// occurrence must survive as a distinct `Keyword` on the card face (MTGJSON
    /// dedupes them to one). Two distinct runtime consumption shapes both rely on
    /// the surviving instance count:
    ///
    /// - Cascade (CR 702.85c: each instance triggers separately) / Storm
    ///   (CR 702.40b: each instance triggers separately) — stack-functioning
    ///   triggered abilities whose instance count is consumed by `for _ in 0..count`
    ///   loops in `game/triggers.rs`.
    /// - Prowess (CR 702.108b: each instance triggers separately) — a
    ///   battlefield triggered ability counted by the spell-cast collector.
    /// - Myriad (CR 702.116a: a triggered ability; CR 702.116b: each instance
    ///   triggers separately) / Increment (CR 702.191a: a triggered ability;
    ///   CR 702.191b: each instance triggers separately) / Provoke (CR 702.39b:
    ///   each instance triggers separately) / Exalted (CR 702.83a: a triggered ability;
    ///   per-instance multiplicity grounded in the general CR 113.2c rule, since
    ///   CR 702.83 has no card-specific multiplicity clause) — one trigger is
    ///   installed per face `Keyword` instance by
    ///   `KeywordTriggerInstaller::install_matching`, invoked from `synthesize_all`.
    ///
    /// Returns `false` for everything else, including:
    /// - CR 702.44d Sunburst — also "works separately" per instance, but it is
    ///   an as-enters STATIC ability, so its per-instance multiplicity is
    ///   realized by `synthesize_sunburst` (one ETB-counter replacement per
    ///   `Keyword::Sunburst`), not by the runtime trigger installer this
    ///   predicate gates. Out of this class for that reason.
    pub fn instances_function_separately(&self) -> bool {
        matches!(
            self,
            Keyword::Cascade
                | Keyword::Storm
                | Keyword::Prowess
                | Keyword::Myriad
                | Keyword::Increment
                | Keyword::Provoke
                | Keyword::Exalted
                | Keyword::DoubleTeam
        )
    }

    /// Keywords whose identical instances must coexist when granted. Each
    /// occurrence contributes to the keyword's effect in one of these ways:
    ///
    /// - **Parameter-value summation** (CR 702.164b): the aggregate reader sums
    ///   each instance's parameter (a creature's total toxic value). Only Toxic
    ///   sums today. Protection (CR 702.16g), Ward, Annihilator, Afflict, Frenzy do
    ///   NOT sum — they keep deduping identical instances.
    /// - **As-enters multiplicity** (CR 702.44d + CR 702.54c): an as-enters
    ///   static ability where "each instance works separately" — Sunburst places
    ///   its as-enters counters once per instance (CR 702.44a), and Bloodthirst
    ///   likewise places its counters once per instance (CR 702.54a). A GRANTED
    ///   Sunburst ("that spell gains sunburst": Solar Array / Lux Artillery) or
    ///   GRANTED Bloodthirst ("it gains bloodthirst 3": Bloodlord of Vaasgoth) on
    ///   top of an identical printed one must coexist so both the printed
    ///   object-carried replacement AND the granted virtual replacement (counting
    ///   the base-subtracted surplus) fire. Without coexistence the layer-6 grant
    ///   dedups against the identical printed instance and the granted instance is
    ///   silently lost. (Bloodthirst carries a `BloodthirstValue`, so the
    ///   granted-count is per DISTINCT value — a granted `bloodthirst 3` and a
    ///   printed `bloodthirst 1` never dedup regardless.)
    /// - **Triggered-ability multiplicity** (CR 702.108b): each instance of
    ///   Prowess supplies its own trigger when its controller casts a
    ///   noncreature spell.
    ///
    /// `instances_function_separately` preserves repeated printed keyword
    /// occurrences for their trigger paths. This policy preserves identical
    /// instances added by grants.
    ///
    /// Out of scope (intentionally not gated by this predicate): cast-time spell
    /// keyword merge (`casting.rs` `upsert_keyword_by_kind`/`merge_spell_keyword` —
    /// Toxic is inert at cast time) and the layers `AddDynamicKeyword` arm
    /// (`DynamicKeywordKind` is only Annihilator/Modular, never Toxic/Sunburst).
    pub fn instances_must_coexist(&self) -> bool {
        matches!(
            self,
            Keyword::Toxic(_) | Keyword::Sunburst | Keyword::Bloodthirst(_) | Keyword::Prowess
        )
    }

    /// CR 613.7: When multiple effects grant the same single-authoritative-value
    /// keyword (one whose payload is the *current* effective value, not an
    /// accumulating count), the most recently applied grant must replace any
    /// earlier instance of the same kind rather than coexist with it — otherwise
    /// readers that pick "the first match" (e.g. `find_map`) can read a stale
    /// value while a different one is intended to be authoritative. Crew/Saddle
    /// (CR 702.122/702.171, vehicle/mount crew-power) and Enchant (CR 702.5a,
    /// an Aura's current legal-attachment filter, reachable via
    /// `AddKeyword{Enchant(_)}` from `install_aura_continuous_effect`) are the
    /// currently known members. Contrast `instances_must_coexist` (Toxic, which
    /// accumulates) and the default (Protection/Ward/Annihilator, which coexist
    /// as separate instances per CR 702.16g).
    pub fn overrides_same_kind_on_grant(&self) -> bool {
        matches!(
            self,
            Keyword::Crew { .. } | Keyword::Enchant(_) | Keyword::Saddle(_)
        )
    }

    /// The single authority for how a newly granted instance of this keyword
    /// combines with the instances already on a keyword list.
    pub fn grant_policy(&self) -> KeywordGrantPolicy {
        if self.instances_must_coexist() {
            KeywordGrantPolicy::Accumulate
        } else if self.overrides_same_kind_on_grant() {
            KeywordGrantPolicy::ReplaceSameVariant
        } else {
            KeywordGrantPolicy::DedupeIdentical
        }
    }

    /// CR 113.2c: The runtime-REALIZED subset of [`Self::instances_function_separately`]
    /// for cast-time spell-keyword grants — keywords whose multiple instances the
    /// cast-time merge (`casting.rs::merge_spell_keyword`) must PRESERVE rather than
    /// coalesce by kind, because a downstream path actually consumes the surviving
    /// count. This is the single authority shared by that merge gate
    /// (`casting.rs::requires_per_instance_keyword`) and the quoted keyword-list
    /// parser (`parse_spells_have_quoted_keyword_list`), so the two cannot diverge:
    /// the parser must not emit a duplicate `CastWithKeyword` grant the merge would
    /// silently drop.
    ///
    /// - Cascade (CR 702.85c), Storm (CR 702.40b), and Ripple (CR 702.60b): each granted instance
    ///   triggers separately, counted via `cast_spell_keywords` in
    ///   `game/triggers.rs`.
    /// - Casualty (CR 702.153b) / Squad (CR 702.157b): each instance is paid and
    ///   triggers separately.
    ///
    /// Deliberately NARROWER than [`Self::instances_function_separately`]: Myriad,
    /// Increment, Provoke, Exalted, and DoubleTeam function separately by their
    /// own rules, but their cast-GRANT consumption still reads the kind-deduped
    /// keyword list, so preserving duplicate grants would be inert.
    /// When such a keyword IS admitted by the quoted-list grammar (of these, only
    /// Exalted is in `parse_keyword_name`'s KEYWORDS today), the parser declines a
    /// duplicate of it rather than lower it to a single silently-deduped grant.
    /// Promote a keyword here only once its granted instance count is genuinely
    /// consumed end-to-end (with a discriminating runtime regression).
    pub fn cast_merge_preserves_instances(&self) -> bool {
        matches!(
            self,
            // CR 113.2c + CR 702.60b: multiple instances of Ripple function
            // independently, so a spell's cast-time snapshot must retain each
            // static grant for trigger synthesis.
            Keyword::Cascade
                | Keyword::Storm
                | Keyword::Ripple(_)
                | Keyword::Casualty(_)
                | Keyword::Squad(_)
        )
    }
}

/// Capitalize the first character of a string (for type name normalization).
fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

/// Strip a single trailing parenthetical reminder clause (e.g.
/// `"(If this card is your chosen companion, ...)"`) so companion condition
/// grammars can match with `all_consuming`.
fn strip_trailing_reminder(text: &str) -> &str {
    let trimmed = text.trim_end();
    let Some(without_close) = trimmed.strip_suffix(')') else {
        return trimmed;
    };
    let mut depth = 1usize;
    for (idx, ch) in without_close.char_indices().rev() {
        match ch {
            ')' => depth += 1,
            '(' => {
                depth -= 1;
                if depth == 0 {
                    return without_close[..idx].trim_end();
                }
            }
            _ => {}
        }
    }
    trimmed
}

/// CR 702.139: Parse a companion condition string from Oracle text into a typed enum.
fn parse_companion_condition(text: &str) -> Option<CompanionCondition> {
    let lower = strip_trailing_reminder(text).to_lowercase();
    let (condition, ()) = companion_condition_lead(&lower).ok()?;
    parse_companion_condition_body(condition)
}

fn parse_companion_condition_body(condition: &str) -> Option<CompanionCondition> {
    match parse_companion_creature_restriction(condition) {
        Ok((_, subtypes)) => return Some(CompanionCondition::CreatureTypeRestriction(subtypes)),
        Err(nom::Err::Failure(_) | nom::Err::Incomplete(_)) => return None,
        Err(nom::Err::Error(_)) => {}
    }

    all_consuming(terminated(
        alt((
            parse_companion_deck_size_over.map(CompanionCondition::MinDeckSizeOver),
            value(CompanionCondition::Singleton, parse_companion_singleton),
            preceded(
                tag("your starting deck contains only cards with "),
                alt((
                    value(
                        CompanionCondition::EvenManaValues,
                        terminated(
                            alt((tag("even mana value"), tag("even converted mana cost"))),
                            (opt(tag("s")), opt(tag(" and land cards"))),
                        ),
                    ),
                    value(
                        CompanionCondition::OddManaValues,
                        terminated(
                            alt((tag("odd mana value"), tag("odd converted mana cost"))),
                            (opt(tag("s")), opt(tag(" and land cards"))),
                        ),
                    ),
                    delimited(
                        tag("mana value "),
                        parse_number,
                        (tag(" or greater"), opt(tag(" and land cards"))),
                    )
                    .map(CompanionCondition::MinManaValue),
                )),
            ),
            preceded(
                tag("each permanent card in your starting deck has "),
                alt((
                    delimited(tag("mana value "), parse_number, tag(" or less"))
                        .map(CompanionCondition::MaxPermanentManaValue),
                    value(
                        CompanionCondition::PermanentsHaveActivatedAbilities,
                        tag("an activated ability"),
                    ),
                )),
            ),
            value(
                CompanionCondition::SharedCardType,
                tag("each nonland card in your starting deck shares a card type"),
            ),
            value(
                CompanionCondition::NoRepeatedManaSymbols,
                terminated(
                    tag("no card in your starting deck has more than one of the same mana symbol"),
                    opt(alt((tag(" in its mana cost"), tag(" in its cost")))),
                ),
            ),
        )),
        (opt(char('.')), multispace0),
    ))
    .parse(condition)
    .ok()
    .map(|(_, parsed)| parsed)
}

/// CR 702.139a + CR 702.139b: the deck-size companion condition, written
/// "Your starting deck contains at least N cards more than the minimum deck size"
/// (Yorion, Sky Nomad). Expects `companion_condition_lead` to already be
/// stripped by the caller. Yields the surplus `N` over the format's minimum
/// (the runtime supplies the minimum, so the same parse covers 60-card
/// Constructed and 40-card Limited).
fn parse_companion_deck_size_over(input: &str) -> super::text_grammar::OracleResult<'_, u32> {
    preceded(
        tag("your starting deck contains at least "),
        terminated(parse_number, tag(" cards more than the minimum deck size")),
    )
    .parse(input)
}

/// CR 702.139a: the `Companion` keyword's separator (em dash, en dash or hyphen)
/// and its surrounding whitespace, ahead of the condition proper.
fn companion_condition_lead(input: &str) -> super::text_grammar::OracleResult<'_, ()> {
    value(
        (),
        (
            multispace0,
            opt(alt((
                tag::<_, _, OracleError<'_>>("\u{2014}"),
                tag("\u{2013}"),
                tag("-"),
            ))),
            multispace0,
        ),
    )
    .parse(input)
}

/// CR 702.139a + CR 702.139b: the singleton companion condition, as Lutri, the
/// Spellchaser prints it: "Each nonland card in your starting deck has a
/// different name." The "no two nonland cards ... have the same name" phrasing
/// names the same condition. Expects `companion_condition_lead` to already be
/// stripped by the caller. The nonland scope is part of the printed condition,
/// so lands never count toward a repeat (the runtime evaluation skips them).
fn parse_companion_singleton(input: &str) -> super::text_grammar::OracleResult<'_, ()> {
    alt((
        value(
            (),
            (
                tag("each nonland card in your starting deck "),
                tag("has a different name"),
            ),
        ),
        value(
            (),
            (
                tag("no two nonland cards in your starting deck "),
                tag("have the same name"),
            ),
        ),
    ))
    .parse(input)
}

/// Read a complete braced cost or a legacy compact spelling such as `1W`.
/// For compatibility, an empty parameter yields zero, including for bare kind lookup.
/// Printed costs are required to supply at least one symbol, including `{0}`.
fn parse_keyword_mana_cost(text: &str) -> Option<ManaCost> {
    if text.is_empty() {
        return Some(ManaCost::zero());
    }

    let uppercase = text.trim().to_ascii_uppercase();
    let (_, symbols) = all_consuming(alt((
        many1(delimited(
            char::<_, OracleError<'_>>('{'),
            take_till1(|c| c == '}'),
            char('}'),
        )),
        many1(alt((digit1, recognize(one_of("WUBRGCX"))))),
    )))
    .parse(uppercase.as_str())
    .ok()?;
    let mut shards = Vec::new();
    let mut generic = 0u32;
    for symbol in symbols {
        match symbol.parse() {
            Ok(shard) => shards.push(shard),
            Err(_) => {
                let (_, amount) = all_consuming(map_res(digit1::<_, OracleError<'_>>, str::parse))
                    .parse(symbol)
                    .ok()?;
                generic = generic.checked_add(amount)?;
            }
        }
    }
    Some(ManaCost::Cost { shards, generic })
}

fn parse_affinity_type(s: &str) -> TypedFilter {
    let s = s.strip_prefix("for ").unwrap_or(s);
    if let Ok((rest, filter)) = super::text_grammar::parse_affinity_payload(&s.to_lowercase()) {
        if rest.trim().is_empty() {
            return filter;
        }
    }

    // The direct FromStr API retains its legacy open-ended subtype payload.
    // Oracle routes call the grammar directly and check the remainder.
    let subtype = super::text_grammar::parse_subtype(s)
        .filter(|(_, consumed)| *consumed == s.len())
        .map(|(subtype, _)| subtype)
        .unwrap_or_else(|| {
            let capitalized = capitalize_first(s);
            if capitalized.ends_with('s') && capitalized != "Plains" {
                capitalized[..capitalized.len() - 1].to_string()
            } else {
                capitalized
            }
        });
    TypedFilter::default().subtype(subtype)
}

/// CR 303.4a + CR 702.5a: Parse an `Enchant <text>` MTGJSON parameter into the
/// typed `TargetFilter` that scopes the Aura's legal target set. Zone phrases
/// like "in a graveyard" / "in your hand" resolve to `FilterProp::InZone` so
/// cast-time targeting (`game/casting.rs` Aura branch → `find_legal_targets`)
/// and the Aura SBA (`game/sba.rs::is_valid_attachment_target`) enumerate and
/// validate against the same predicate.
///
/// Class shape: `Enchant <type>? card? <zone>? <controller>?` plus the
/// `Enchant <player-base> <controller>?` (CR 702.5d) branch. All four object-
/// branch legs are independently optional — admits "creature card in a
/// graveyard" (Animate Dead), "instant card in a graveyard" (Spellweaver
/// Volute), and "card in your hand" (Don't Worry About It, no type leg).
///
/// Returns `None` for degenerate input (empty / unrecognized) so the
/// `FromStr` call site at the `Enchant:` arm can route through the existing
/// `Keyword::Unknown` fallthrough rather than silently dumping the raw text
/// into a `TypeFilter::Subtype` (the bug fixed by issue #537).
fn parse_enchant_target(s: &str) -> Option<TargetFilter> {
    use super::text_grammar::parse_zone_filter;
    use super::text_grammar::OracleResult;
    use super::text_grammar::{
        parse_enchant_attachment_qualifier, parse_enchant_controller_suffix,
        parse_enchant_player_base, parse_enchant_qualified_type_leg,
    };
    use nom::bytes::complete::tag;
    use nom::combinator::opt;
    use nom::sequence::preceded;
    use nom::Parser;

    // Typed sub-combinator: optional " card" word with optional leading space
    // (the space is only required when a preceding type leg was consumed).
    fn parse_card_word(input: &str) -> OracleResult<'_, ()> {
        let (rest, _) =
            opt(tag::<&str, &str, super::text_grammar::OracleError<'_>>(" ")).parse(input)?;
        let (rest, _) =
            tag::<&str, &str, super::text_grammar::OracleError<'_>>("card").parse(rest)?;
        Ok((rest, ()))
    }

    // Typed sub-combinator: " " + zone phrase.
    fn parse_leading_zone(input: &str) -> OracleResult<'_, crate::types::zones::Zone> {
        preceded(
            tag::<&str, &str, super::text_grammar::OracleError<'_>>(" "),
            parse_zone_filter,
        )
        .parse(input)
    }

    let lower = s.trim().to_ascii_lowercase();
    let input = lower.as_str();

    // CR 702.5d: Player-axis Aura. The player-base combinator yields the
    // typed `TargetFilter` directly; an optional `you control` clause folds
    // onto the typed-filter branch (`Enchant player you control`).
    if let Ok((rest, base)) = parse_enchant_player_base(input) {
        let (rest, controller) = opt(parse_enchant_controller_suffix).parse(rest).ok()?;
        if !rest.trim().is_empty() {
            return None;
        }
        return Some(match (base, controller) {
            // "Enchant player you control" / "Enchant player an opponent controls"
            // narrows the player axis via the controller-on-typed branch.
            (TargetFilter::Player, Some(c)) => {
                TargetFilter::Typed(TypedFilter::default().controller(c))
            }
            // Bare "Enchant player" → any player at the table.
            (TargetFilter::Player, None) => TargetFilter::Player,
            // "Enchant opponent" already encodes the opponent-controller
            // restriction in its typed filter; an explicit controller suffix
            // here is grammatically odd, but defer to the more specific
            // clause if present.
            (_, Some(c)) => TargetFilter::Typed(TypedFilter::default().controller(c)),
            (base, None) => base,
        });
    }

    // CR 303.4a + CR 702.5a: Object-axis Aura.
    //   <type>? <" card">? <" <zone>">? <controller>?
    // Each leg is independently optional so the class covers:
    //   "creature"                      (Pacifism)
    //   "creature you control"          (Lifelink etc.)
    //   "creature card in a graveyard"  (Animate Dead, Dance of the Dead)
    //   "instant card in a graveyard"   (Spellweaver Volute)
    //   "card in your hand"             (Don't Worry About It — no type leg)
    let (rest, type_leg) = opt(parse_enchant_qualified_type_leg).parse(input).ok()?;
    let (rest, _card_word) = opt(parse_card_word).parse(rest).ok()?;
    let (rest, zone) = opt(parse_leading_zone).parse(rest).ok()?;
    let (rest, controller) = opt(parse_enchant_controller_suffix).parse(rest).ok()?;
    // CR 303.4 + CR 702.5a: Optional trailing attachment qualifier — "with
    // another Aura attached to it" (Daybreak Coronet) narrows the legal target
    // set to objects that already carry an attachment of the named kind.
    let (rest, attachment) = opt(parse_enchant_attachment_qualifier).parse(rest).ok()?;
    let (rest, without_keyword) = match super::text_grammar::parse_without_keyword_suffix(rest) {
        Some((props, consumed)) => (&rest[consumed..], props),
        None => (rest, Vec::new()),
    };
    if !rest.trim().is_empty() {
        return None;
    }
    // Reject fully empty input — every other degenerate variant lacks a type
    // word AND a zone word AND a controller, so it cannot be a meaningful
    // enchant clause. (An attachment qualifier cannot stand alone: its leading
    // space requires a preceding type leg, so it never reaches this guard.)
    if type_leg.is_none() && zone.is_none() && controller.is_none() {
        return None;
    }

    // CR 303.4a: When the type leg is absent (Don't Worry About It), the
    // class is "any card", encoded as `TypeFilter::Card`.
    let mut filter = type_leg.unwrap_or_else(TypedFilter::card);
    if let Some(z) = zone {
        filter.properties.push(FilterProp::InZone { zone: z });
    }
    if let Some(prop) = attachment {
        filter.properties.push(prop);
    }
    filter.properties.extend(without_keyword);
    if let Some(c) = controller {
        filter = filter.controller(c);
    }
    Some(TargetFilter::Typed(filter))
}

/// Parse an EtbCounter parameter string (e.g., "P1P1:1") into counter_type and count.
fn parse_etb_counter(s: &str) -> (CounterType, u32) {
    if let Some(idx) = s.rfind(':') {
        let counter_type = parse_counter_type(&s[..idx]);
        let count = s[idx + 1..].parse::<u32>().unwrap_or(1);
        (counter_type, count)
    } else {
        (parse_counter_type(s), 1)
    }
}

fn parse_bloodthirst_value(s: &str) -> BloodthirstValue {
    if s.trim().eq_ignore_ascii_case("x") {
        BloodthirstValue::X
    } else {
        BloodthirstValue::Fixed(s.trim().parse().unwrap_or(1))
    }
}

/// CR 608.2d: User-facing label for a `Keyword` option in a
/// `ChoiceType::Keyword` prompt, and the canonical Display rendering for any
/// engine-side string format that surfaces a keyword to the player.
///
/// Typed match per the workspace's "no string-matching dispatch" rule; the
/// engine owns this rendering because the frontend must not derive game
/// text from raw enum names. Only the keyword shapes that today's
/// `Action::ChooseACheckableAbility` emission can produce are enumerated
/// explicitly; every other variant falls through to the catch-all
/// `Debug`-derived form below. That fallback is unambiguous (no two
/// `Keyword` variants share Debug output) but not necessarily pretty —
/// new variants surfaced through a choice prompt or any other Display
/// site should get an explicit arm here so the rendered label matches
/// the canonical Oracle spelling.
impl fmt::Display for Keyword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Keyword::FirstStrike => write!(f, "First Strike"),
            Keyword::DoubleStrike => write!(f, "Double Strike"),
            // CR 702.14a: Landwalk surfaces in Oracle text as "[type]walk" when
            // [type] is a land subtype (Plainswalk, Desertwalk, Gatewalk, ...).
            // When [type] is a supertype or non-land card type, the canonical
            // phrasing is "[type] landwalk" (Legendary landwalk, Nonbasic landwalk,
            // Snow landwalk, artifact landwalk). Capitalize "Landwalk" in the
            // composed form so the rendered label matches the title-case style
            // used by the rest of this Display impl (e.g. "First Strike").
            Keyword::Landwalk(subtype) => match subtype.as_str() {
                "Plains" => write!(f, "Plainswalk"),
                "Island" => write!(f, "Islandwalk"),
                "Swamp" => write!(f, "Swampwalk"),
                "Mountain" => write!(f, "Mountainwalk"),
                "Forest" => write!(f, "Forestwalk"),
                "Legendary" | "Nonbasic" | "Snow" | "Artifact" => {
                    write!(f, "{subtype} Landwalk")
                }
                other => write!(f, "{other}walk"),
            },
            Keyword::Flying => write!(f, "Flying"),
            Keyword::Trample => write!(f, "Trample"),
            Keyword::Vigilance => write!(f, "Vigilance"),
            Keyword::Haste => write!(f, "Haste"),
            Keyword::Lifelink => write!(f, "Lifelink"),
            Keyword::Deathtouch => write!(f, "Deathtouch"),
            Keyword::Reach => write!(f, "Reach"),
            Keyword::Menace => write!(f, "Menace"),
            Keyword::Defender => write!(f, "Defender"),
            Keyword::Flash => write!(f, "Flash"),
            Keyword::Hexproof => write!(f, "Hexproof"),
            Keyword::Indestructible => write!(f, "Indestructible"),
            Keyword::Shroud => write!(f, "Shroud"),
            Keyword::Skulk => write!(f, "Skulk"),
            Keyword::Shadow => write!(f, "Shadow"),
            Keyword::Fear => write!(f, "Fear"),
            Keyword::Horsemanship => write!(f, "Horsemanship"),
            Keyword::Infect => write!(f, "Infect"),
            Keyword::BandsWithOther(quality) => write!(f, "Bands with other {quality}"),
            // Debug-fallback for variants that don't have an explicit
            // user-facing label yet. Unambiguous (no two `Keyword`
            // variants share Debug output) but not necessarily pretty —
            // add an explicit arm above when a new variant surfaces
            // through a Display site (choice prompt, log line, etc.).
            _ => write!(f, "{self:?}"),
        }
    }
}

fn parse_counted_mana_separator(input: &str) -> nom::IResult<&str, (), OracleError<'_>> {
    terminated(alt((parse_dash_separator, value((), space1))), not(eof)).parse(input)
}

fn parse_parameterized(name: &str, p: &str) -> Option<Keyword> {
    Some(match name {
        "protection" => Keyword::Protection(parse_protection_target(p)),
        "kicker" => Keyword::Kicker(parse_keyword_mana_cost(p)?),
        "cycling" => Keyword::Cycling(CyclingCost::Mana(parse_keyword_mana_cost(p)?)),
        "flashback" => Keyword::Flashback(FlashbackCost::Mana(parse_keyword_mana_cost(p)?)),
        "ward" => {
            if let Ok((_, count)) = all_consuming(delimited(
                (
                    multispace0,
                    tag_no_case::<_, _, OracleError<'_>>("blight"),
                    multispace1,
                ),
                map_res(recognize((opt(char('+')), digit1)), str::parse),
                multispace0,
            ))
            .parse(p)
            {
                Keyword::Ward(WardCost::Blight(count))
            } else {
                Keyword::Ward(WardCost::Mana(parse_keyword_mana_cost(p)?))
            }
        }
        "equip" => Keyword::Equip(parse_keyword_mana_cost(p)?),
        "landwalk" => Keyword::Landwalk(p.to_owned()),
        "rampage" => Keyword::Rampage(p.parse().unwrap_or(1)),
        "bushido" => Keyword::Bushido(p.parse().unwrap_or(1)),
        "frenzy" => Keyword::Frenzy(p.parse().unwrap_or(1)),
        "absorb" => Keyword::Absorb(p.parse().unwrap_or(1)),
        "fading" => Keyword::Fading(p.parse().unwrap_or(0)),
        "vanishing" => Keyword::Vanishing(p.parse().unwrap_or(0)),
        "crew" => Keyword::Crew {
            power: p.parse().unwrap_or(1),
            once_per_turn: None,
        },
        "partner" => Keyword::Partner(PartnerType::With(p.to_owned())),
        "companion" => Keyword::Companion(parse_companion_condition(p)?),
        "commanderninjutsu" | "commander ninjutsu" => {
            Keyword::CommanderNinjutsu(parse_keyword_mana_cost(p)?)
        }
        "ninjutsu" => Keyword::Ninjutsu(parse_keyword_mana_cost(p)?),
        "dredge" => Keyword::Dredge(p.parse().unwrap_or(1)),
        "modular" => Keyword::Modular(p.parse().unwrap_or(1)),
        "renown" => Keyword::Renown(p.parse().unwrap_or(1)),
        "fabricate" => Keyword::Fabricate(p.parse().unwrap_or(1)),
        "annihilator" => Keyword::Annihilator(p.parse().unwrap_or(1)),
        "tribute" => Keyword::Tribute(p.parse().unwrap_or(1)),
        "afterlife" => Keyword::Afterlife(p.parse().unwrap_or(1)),
        "reconfigure" => Keyword::Reconfigure(parse_keyword_mana_cost(p)?),
        "bestow" => Keyword::Bestow(BestowCost::Mana(parse_keyword_mana_cost(p)?)),
        "embalm" => Keyword::Embalm(EmbalmCost::Mana(parse_keyword_mana_cost(p)?)),
        "eternalize" => Keyword::Eternalize(EternalizeCost::Mana(parse_keyword_mana_cost(p)?)),
        "unearth" => Keyword::Unearth(parse_keyword_mana_cost(p)?),
        "prowl" => Keyword::Prowl(parse_keyword_mana_cost(p)?),
        "morph" => Keyword::Morph(MorphCost::Mana(parse_keyword_mana_cost(p)?)),
        "megamorph" => Keyword::Megamorph(parse_keyword_mana_cost(p)?),
        "mayhem" => Keyword::Mayhem(parse_keyword_mana_cost(p)?),
        "madness" => Keyword::Madness(parse_keyword_mana_cost(p)?),
        "miracle" => Keyword::Miracle(parse_keyword_mana_cost(p)?),
        "dash" => Keyword::Dash(parse_keyword_mana_cost(p)?),
        // CR 702.119a: Bare Emerge defaults to sacrificing a creature.
        "emerge" => Keyword::Emerge(EmergeCost::creature(parse_keyword_mana_cost(p)?)),
        "harmonize" => Keyword::Harmonize(parse_keyword_mana_cost(p)?),
        "escape" => {
            // CR 702.138a: The legacy text form supplies the mana component.
            // Oracle parsing supplies the exile cost. `effective_escape_data`
            // requires that component before the cost can be offered.
            Keyword::Escape(EscapeCost::Mana(parse_keyword_mana_cost(p)?))
        }
        "evoke" => Keyword::Evoke(EvokeCost::Mana(parse_keyword_mana_cost(p)?)),
        "foretell" => Keyword::Foretell(parse_keyword_mana_cost(p)?),
        "mutate" => Keyword::Mutate(parse_keyword_mana_cost(p)?),
        "disturb" => Keyword::Disturb(parse_keyword_mana_cost(p)?),
        "disguise" => Keyword::Disguise(parse_keyword_mana_cost(p)?.into()),
        "blitz" => Keyword::Blitz(BlitzCost::Mana(parse_keyword_mana_cost(p)?)),
        "overload" => Keyword::Overload(parse_keyword_mana_cost(p)?),
        // CR 702.162a: More Than Meets the Eye {cost} — alternative cost to cast converted.
        "more than meets the eye" => Keyword::MoreThanMeetsTheEye(parse_keyword_mana_cost(p)?),
        "spectacle" => Keyword::Spectacle(parse_keyword_mana_cost(p)?),
        // CR 702.173a: Freerunning alternative cost.
        "freerunning" => Keyword::Freerunning(parse_keyword_mana_cost(p)?),
        "surge" => Keyword::Surge(parse_keyword_mana_cost(p)?),
        "encore" => Keyword::Encore(parse_keyword_mana_cost(p)?),
        "buyback" => Keyword::Buyback(BuybackCost::Mana(parse_keyword_mana_cost(p)?)),
        "casualty" => Keyword::Casualty(p.parse().unwrap_or(1)),
        "entwine" => Keyword::Entwine(EntwineCost::Mana(parse_keyword_mana_cost(p)?)),
        "affinity" => Keyword::Affinity(parse_affinity_type(p)),
        "echo" => Keyword::Echo(EchoCost::Mana(parse_keyword_mana_cost(p)?)),
        "outlast" => Keyword::Outlast(parse_keyword_mana_cost(p)?),
        "scavenge" => Keyword::Scavenge(parse_keyword_mana_cost(p)?),
        // CR 702.77a: Reinforce N—[cost]. X uses the variable-count sentinel.
        "reinforce" => {
            let (rest, count) = alt((
                map_res(digit1::<_, OracleError<'_>>, str::parse),
                value(0, one_of("xX")),
            ))
            .parse(p.trim())
            .ok()?;
            let (cost_str, _) = parse_counted_mana_separator(rest).ok()?;
            Keyword::Reinforce {
                count,
                cost: parse_keyword_mana_cost(cost_str)?,
            }
        }
        // CR 702.113a: Awaken N—[cost].
        "awaken" => {
            let (rest, count) = map_res(digit1::<_, OracleError<'_>>, str::parse)
                .parse(p.trim())
                .ok()?;
            let (cost_str, _) = parse_counted_mana_separator(rest).ok()?;
            Keyword::Awaken {
                count,
                cost: parse_keyword_mana_cost(cost_str)?,
            }
        }
        "fortify" => Keyword::Fortify(parse_keyword_mana_cost(p)?),
        "prototype" => Keyword::Prototype {
            cost: parse_keyword_mana_cost(p)?,
            power: None,
            toughness: None,
        },
        "plot" => Keyword::Plot(parse_keyword_mana_cost(p)?),
        // CR 702.167a/b: The legacy name-and-cost form uses creature materials.
        // The Oracle-line parser supplies the printed materials and count.
        "craft" => Keyword::Craft {
            cost: parse_keyword_mana_cost(p)?,
            materials: craft_materials_default(),
            count: CostObjectCount::exactly(1),
        },
        "offspring" => Keyword::Offspring(parse_keyword_mana_cost(p)?),
        "impending" => {
            // CR 702.176a: Impending N—[cost]. Compact legacy costs omit N.
            let (cost_str, counters) = opt(terminated(
                map_res(digit1::<_, OracleError<'_>>, str::parse),
                (parse_dash_separator, not(eof)),
            ))
            .parse(p.trim())
            .ok()?;
            Keyword::Impending {
                cost: parse_keyword_mana_cost(cost_str)?,
                counters: counters.unwrap_or(0),
            }
        }
        "levelup" | "level up" => Keyword::LevelUp(parse_keyword_mana_cost(p)?),
        "specialize" => Keyword::Specialize(parse_keyword_mana_cost(p)?),
        "warp" => Keyword::Warp(parse_keyword_mana_cost(p)?),
        "sneak" => Keyword::Sneak(parse_keyword_mana_cost(p)?),
        "web-slinging" | "webslinging" => Keyword::WebSlinging(parse_keyword_mana_cost(p)?),
        "mobilize" => {
            let n: i32 = p.parse().unwrap_or(1);
            Keyword::Mobilize(QuantityExpr::Fixed { value: n })
        }
        "poisonous" => Keyword::Poisonous(p.parse().unwrap_or(1)),
        "bloodthirst" => Keyword::Bloodthirst(parse_bloodthirst_value(p)),
        "amplify" => Keyword::Amplify(p.parse().unwrap_or(1)),
        "graft" => Keyword::Graft(p.parse().unwrap_or(1)),
        // CR 702.82a: the colon-form `FromStr` path carries only the count;
        // the quality qualifier (CR 702.82c) is captured upstream by the
        // dedicated `parse_devour_keyword_line` combinator, so this fallback
        // builds the CR 702.82a creature default.
        "devour" => Keyword::Devour {
            n: p.parse().unwrap_or(1),
            quality: TypeFilter::Creature,
        },
        // CR 702.164
        "toxic" => Keyword::Toxic(p.parse().unwrap_or(1)),
        // CR 702.171a
        "saddle" => Keyword::Saddle(p.parse().unwrap_or(1)),
        // Teamwork N — optional additional cast cost (CR 601.2b/f);
        // tap-any-number-with-total-power-N mirrors Crew/Saddle.
        "teamwork" => Keyword::Teamwork(p.parse().unwrap_or(1)),
        // CR 702.46
        "soulshift" => Keyword::Soulshift(p.parse().unwrap_or(1)),
        // CR 702.165
        "backup" => Keyword::Backup(p.parse().unwrap_or(1)),
        // CR 702.157
        "squad" => Keyword::Squad(parse_keyword_mana_cost(p)?),
        // CR 702.56a: Replicate {cost} — repeatable optional additional
        // cost paid at cast; copy the spell once per payment.
        "replicate" => {
            if p.is_empty() {
                return None;
            }
            Keyword::Replicate(ReplicateCost::Mana(parse_keyword_mana_cost(p)?))
        }
        // CR 702.29: Typecycling — "typecycling:{subtype}:{cost}"
        "typecycling" => {
            let (cost_str, subtype) =
                terminated(take_till::<_, _, OracleError<'_>>(|c| c == ':'), char(':'))
                    .parse(p)
                    .ok()?;
            if cost_str.is_empty() {
                return None;
            }
            Keyword::Typecycling {
                cost: parse_keyword_mana_cost(cost_str)?,
                subtype: capitalize_first(subtype),
            }
        }
        "firebending" => {
            let n: i32 = p.parse().unwrap_or(1);
            Keyword::Firebending(QuantityExpr::Fixed { value: n })
        }
        // CR 702.47a: Splice onto [type] [cost]
        "splice" => {
            let after_onto = opt(tag::<_, _, OracleError<'_>>("onto ")).parse(p).ok()?.0;
            let (cost_str, type_str) = if p.is_empty() {
                ("", "")
            } else {
                terminated(
                    take_till1::<_, _, OracleError<'_>>(|c| matches!(c, '{' | '—')),
                    peek(char('{')),
                )
                .parse(after_onto)
                .ok()?
            };
            Keyword::Splice {
                subtype: capitalize_first(type_str.trim()),
                cost: parse_keyword_mana_cost(cost_str)?,
            }
        }
        // CR 702.72a: Champion a [type]
        "champion" => {
            // Strip "a " or "an " prefix (e.g., "a kithkin" → "Kithkin")
            let type_str = p
                .strip_prefix("a ")
                .or_else(|| p.strip_prefix("an "))
                .unwrap_or(p);
            let capitalized = capitalize_first(type_str);
            Keyword::Champion(capitalized)
        }
        // CR 702.53a: Transmute {cost}
        "transmute" => Keyword::Transmute(parse_keyword_mana_cost(p)?),
        // CR 702.71a: Transfigure {cost}
        "transfigure" => Keyword::Transfigure(parse_keyword_mana_cost(p)?),
        // CR 702.120a: Escalate [cost]
        "escalate" => Keyword::Escalate(AbilityCost::Mana {
            cost: parse_keyword_mana_cost(p)?,
        }),
        // CR 702.59a: Recover {cost}
        "recover" => Keyword::Recover(parse_keyword_mana_cost(p)?),
        // CR 702.148a: Cleave {cost}
        "cleave" => Keyword::Cleave(parse_keyword_mana_cost(p)?),
        // CR 702.75a; the 4 default is CR 702.75b's errata for pre-errata
        // cards printed as bare "Hideaway".
        "hideaway" => Keyword::Hideaway(p.parse().unwrap_or(4)),
        "afflict" => Keyword::Afflict(p.parse().unwrap_or(1)),
        // CR 303.4a + CR 702.5a: When the enchant clause is unrecognized
        // (degenerate / unmodeled grammar), route through `Keyword::Unknown`
        // rather than dumping the raw text as a free-text Subtype, which
        // matches no real game object and silently breaks Aura targeting.
        "enchant" => Keyword::Enchant(parse_enchant_target(p)?),
        "etbcounter" => {
            let (counter_type, count) = parse_etb_counter(p);
            Keyword::EtbCounter {
                counter_type,
                count,
            }
        }
        _ => return None,
    })
}

impl FromStr for Keyword {
    type Err = Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Ok((param, name)) =
            terminated(take_till::<_, _, OracleError<'_>>(|c| c == ':'), char(':')).parse(s)
        {
            let name = name.to_ascii_lowercase();
            return Ok(
                parse_parameterized(&name, param).unwrap_or_else(|| Keyword::Unknown(s.to_owned()))
            );
        }

        let name_lower = s.to_ascii_lowercase();
        if let Ok((param, name)) =
            terminated(take_till::<_, _, OracleError<'_>>(|c| c == ' '), char(' '))
                .parse(name_lower.as_str())
        {
            // CR 702.41a, CR 702.56a, CR 702.176a: these keywords also have
            // space-separated spellings in grants or legacy plain strings.
            if name == "affinity"
                || (matches!(name, "replicate" | "impending") && !param.is_empty())
            {
                return Ok(parse_parameterized(name, param)
                    .unwrap_or_else(|| Keyword::Unknown(s.to_owned())));
            }
        }

        // CR 702.11d: "hexproof from [quality]" — must be checked before unit matching
        // since "hexproof from red" has no colon and would otherwise fall to Unknown.
        if let Some(quality) = name_lower.strip_prefix("hexproof from ") {
            return Ok(Keyword::HexproofFrom(parse_hexproof_filter(quality)));
        }

        // Simple (unit) keywords -- case-insensitive, space-normalized match
        // Stripping spaces lets PascalCase ("FirstStrike") and Oracle text ("first strike") both match.
        let name_nospace = name_lower.replace(' ', "");
        match name_nospace.as_str() {
            "flying" => Ok(Keyword::Flying),
            "firststrike" => Ok(Keyword::FirstStrike),
            "doublestrike" => Ok(Keyword::DoubleStrike),
            "trampleoverplaneswalkers" => Ok(Keyword::TrampleOverPlaneswalkers),
            "trample" => Ok(Keyword::Trample),
            "deathtouch" => Ok(Keyword::Deathtouch),
            "lifelink" => Ok(Keyword::Lifelink),
            "vigilance" => Ok(Keyword::Vigilance),
            "haste" => Ok(Keyword::Haste),
            "reach" => Ok(Keyword::Reach),
            "defender" => Ok(Keyword::Defender),
            "menace" => Ok(Keyword::Menace),
            "indestructible" => Ok(Keyword::Indestructible),
            "hexproof" => Ok(Keyword::Hexproof),
            "shroud" => Ok(Keyword::Shroud),
            "flash" => Ok(Keyword::Flash),
            "fear" => Ok(Keyword::Fear),
            "intimidate" => Ok(Keyword::Intimidate),
            "skulk" => Ok(Keyword::Skulk),
            "shadow" => Ok(Keyword::Shadow),
            "horsemanship" => Ok(Keyword::Horsemanship),
            "wither" => Ok(Keyword::Wither),
            "infect" => Ok(Keyword::Infect),
            "afflict" => Ok(Keyword::Afflict(1)),
            "frenzy" => Ok(Keyword::Frenzy(1)),
            // CR 702.164: Toxic N — bare "toxic" (grant text / "if that creature has toxic"
            // condition). Parameter defaults to 1; has_keyword matches by discriminant so N
            // is irrelevant for presence. The colon form ("Toxic:N") is handled above.
            "toxic" => Ok(Keyword::Toxic(1)),
            "prowess" => Ok(Keyword::Prowess),
            "undying" => Ok(Keyword::Undying),
            "persist" => Ok(Keyword::Persist),
            "cascade" => Ok(Keyword::Cascade),
            "convoke" => Ok(Keyword::Convoke),
            "waterbend" => Ok(Keyword::Waterbend),
            "delve" => Ok(Keyword::Delve),
            "devoid" => Ok(Keyword::Devoid),
            "exalted" => Ok(Keyword::Exalted),
            "flanking" => Ok(Keyword::Flanking),
            "changeling" => Ok(Keyword::Changeling),
            "phasing" => Ok(Keyword::Phasing),
            "battlecry" => Ok(Keyword::Battlecry),
            "decayed" => Ok(Keyword::Decayed),
            "unleash" => Ok(Keyword::Unleash),
            "riot" => Ok(Keyword::Riot),
            "livingweapon" => Ok(Keyword::LivingWeapon),
            "jobselect" => Ok(Keyword::JobSelect),
            // Accept both the Oracle spelling ("For Mirrodin!") and the
            // serialized variant name ("ForMirrodin"). `Serialize` emits the
            // bare variant name (no "!"), so card-data.json round-trips through
            // this path as "formirrodin"; without the second spelling it would
            // fall to `Keyword::Unknown` and drop the keyword on reload.
            "formirrodin!" | "formirrodin" => Ok(Keyword::ForMirrodin),
            // CR 702.89a/b: "umbra armor" is the current name; "totem armor" is the
            // obsolete printing both Oracle text and MTGJSON may still carry.
            "totemarmor" | "totem armor" | "umbra armor" | "umbraarmor" => Ok(Keyword::TotemArmor),
            "evolve" => Ok(Keyword::Evolve),
            "extort" => Ok(Keyword::Extort),
            "increment" => Ok(Keyword::Increment),
            "exploit" => Ok(Keyword::Exploit),
            "explore" => Ok(Keyword::Explore),
            "ascend" => Ok(Keyword::Ascend),
            "storied" => Ok(Keyword::Storied),
            "startyourengines" => Ok(Keyword::StartYourEngines),
            "startyourengines!" => Ok(Keyword::StartYourEngines),
            "soulbond" => Ok(Keyword::Soulbond),
            "partner" => Ok(Keyword::Partner(PartnerType::Generic)),
            "chooseabackground" => Ok(Keyword::Partner(PartnerType::ChooseABackground)),
            "doctor'scompanion" => Ok(Keyword::Partner(PartnerType::DoctorsCompanion)),
            "friendsforever" => Ok(Keyword::Partner(PartnerType::FriendsForever)),
            "characterselect" => Ok(Keyword::Partner(PartnerType::CharacterSelect)),
            "banding" => Ok(Keyword::Banding),
            s if s.starts_with("bandswithother:") => {
                let quality = &s["bandswithother:".len()..];
                Ok(Keyword::BandsWithOther(normalize_bands_with_other_quality(
                    quality,
                )))
            }
            s if s.starts_with("bandswithother") && s.len() > "bandswithother".len() => {
                let quality = &s["bandswithother".len()..];
                Ok(Keyword::BandsWithOther(normalize_bands_with_other_quality(
                    quality,
                )))
            }
            "epic" => Ok(Keyword::Epic),
            "fuse" => Ok(Keyword::Fuse),
            "gravestorm" => Ok(Keyword::Gravestorm),
            "haunt" => Ok(Keyword::Haunt),
            "improvise" => Ok(Keyword::Improvise),
            "ingest" => Ok(Keyword::Ingest),
            "melee" => Ok(Keyword::Melee),
            "mentor" => Ok(Keyword::Mentor),
            "myriad" => Ok(Keyword::Myriad),
            "provoke" => Ok(Keyword::Provoke),
            "rebound" => Ok(Keyword::Rebound),
            "retrace" => Ok(Keyword::Retrace),
            "splitsecond" => Ok(Keyword::SplitSecond),
            "storm" => Ok(Keyword::Storm),
            "suspend" => Ok(Keyword::Suspend {
                count: SuspendCount::Fixed(0),
                cost: ManaCost::default(),
            }),
            "gift" => Ok(Keyword::Gift(GiftKind::Card)),
            s if s.starts_with("gift:") => {
                let kind = match &s["gift:".len()..] {
                    "card" => GiftKind::Card,
                    "treasure" => GiftKind::Treasure,
                    "food" => GiftKind::Food,
                    "tappedfish" => GiftKind::TappedFish,
                    _ => GiftKind::Card,
                };
                Ok(Keyword::Gift(kind))
            }
            s if s.starts_with("discover:") => {
                let n = s["discover:".len()..].parse::<u32>().unwrap_or(1);
                Ok(Keyword::Discover(n))
            }
            "spree" => Ok(Keyword::Spree),
            "tiered" => Ok(Keyword::Tiered),
            "ravenous" => Ok(Keyword::Ravenous),
            "daybound" => Ok(Keyword::Daybound),
            "nightbound" => Ok(Keyword::Nightbound),
            "enlist" => Ok(Keyword::Enlist),
            "readahead" => Ok(Keyword::ReadAhead),
            "compleated" => Ok(Keyword::Compleated),
            "conspire" => Ok(Keyword::Conspire),
            "demonstrate" => Ok(Keyword::Demonstrate),
            "dethrone" => Ok(Keyword::Dethrone),
            "doubleteam" => Ok(Keyword::DoubleTeam),
            "livingmetal" => Ok(Keyword::LivingMetal),
            "firebending" => Ok(Keyword::Firebending(QuantityExpr::Fixed { value: 1 })),
            "bloodthirst" => Ok(Keyword::Bloodthirst(BloodthirstValue::Fixed(1))),
            "hideaway" => Ok(Keyword::Hideaway(4)),
            "cumulative" => Ok(Keyword::CumulativeUpkeep(AbilityCost::Mana {
                cost: ManaCost::zero(),
            })),
            "ripple" => Ok(Keyword::Ripple(1)),
            "totem" => Ok(Keyword::Totem),
            // Unit keywords added for MTGJSON keyword name recognition
            "bargain" => Ok(Keyword::Bargain),
            "sunburst" => Ok(Keyword::Sunburst),
            "training" => Ok(Keyword::Training),
            "assist" => Ok(Keyword::Assist),
            "augment" => Ok(Keyword::Augment),
            "aftermath" => Ok(Keyword::Aftermath),
            "jump-start" | "jumpstart" => Ok(Keyword::JumpStart),
            "cipher" => Ok(Keyword::Cipher),
            "undaunted" => Ok(Keyword::Undaunted),
            // CR 702.184a: Station is a fixed activated ability — no parameter.
            "station" => Ok(Keyword::Station),
            // CR 702.xxx: Paradigm (Strixhaven) — bare keyword, no parameter.
            "paradigm" => Ok(Keyword::Paradigm),
            // CR 702.14: Landwalk variants — MTGJSON sends "Islandwalk" etc. as keyword names.
            "islandwalk" => Ok(Keyword::Landwalk("Island".to_string())),
            "swampwalk" => Ok(Keyword::Landwalk("Swamp".to_string())),
            "forestwalk" => Ok(Keyword::Landwalk("Forest".to_string())),
            "mountainwalk" => Ok(Keyword::Landwalk("Mountain".to_string())),
            "plainswalk" => Ok(Keyword::Landwalk("Plains".to_string())),
            // CR 702.14a: "[type]walk" names the land type qualified; Desert is
            // a land subtype (not one of the five basics), so the qualifier is
            // carried verbatim for `is_landwalk_unblockable` to match.
            "desertwalk" => Ok(Keyword::Landwalk("Desert".to_string())),
            // CR 702.14: Non-basic landwalk variants using supertypes/properties.
            "legendarylandwalk" => Ok(Keyword::Landwalk("Legendary".to_string())),
            "nonbasiclandwalk" => Ok(Keyword::Landwalk("Nonbasic".to_string())),
            "snowlandwalk" => Ok(Keyword::Landwalk("Snow".to_string())),
            _ => Ok(Keyword::Unknown(s.to_string())),
        }
    }
}

pub fn normalize_bands_with_other_quality(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_matches('.')
        .trim_start_matches("other ")
        .trim();
    let words: Vec<String> = trimmed
        .split_whitespace()
        .map(|word| {
            word.trim_matches(|c: char| !c.is_alphanumeric())
                .to_string()
        })
        .filter(|word| !word.is_empty())
        .collect();
    let joined = words.join(" ");
    let singular = match joined.to_ascii_lowercase().as_str() {
        "legends"
        | "legendary creatures"
        | "legendary creature"
        | "legendarycreatures"
        | "legendarycreature" => "Legend".to_string(),
        "wolves" => "Wolf".to_string(),
        "walls" => "Wall".to_string(),
        other if other.ends_with("ies") && other.len() > 3 => {
            format!("{}y", &joined[..joined.len() - 3])
        }
        other if other.ends_with('s') && other.len() > 1 => joined[..joined.len() - 1].to_string(),
        _ => joined,
    };
    singular
        .split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// CR 702.11d: Parse the quality after "hexproof from " into a HexproofFilter.
fn parse_hexproof_filter(s: &str) -> HexproofFilter {
    let lower = s.to_ascii_lowercase();
    match lower.as_str() {
        "white" => HexproofFilter::Color(ManaColor::White),
        "blue" => HexproofFilter::Color(ManaColor::Blue),
        "black" => HexproofFilter::Color(ManaColor::Black),
        "red" => HexproofFilter::Color(ManaColor::Red),
        "green" => HexproofFilter::Color(ManaColor::Green),
        "colorless" | "monocolored" | "multicolored" => HexproofFilter::Quality(lower),
        // CR 702.11d + CR 105.4 + CR 609.6: "that color" / "the chosen color"
        // anaphors after a preceding `Choose a color` instruction. Resolved at
        // runtime via `ChosenAttribute::Color` on the granting source. Mirrors
        // `ProtectionTarget::ChosenColor` (CR 702.16).
        "that color"
        | "the chosen color"
        | "chosen color"
        | "the color of your choice"
        | "color of your choice" => HexproofFilter::ChosenColor,
        _ => HexproofFilter::CardType(lower),
    }
}

/// CR 702.16a + CR 205.2 + CR 205.3: whether the engine can match a
/// `ProtectionTarget::CardType(quality)` string. The matcher
/// (`game::keywords::matching_card_type_quality`) accepts a core-type word or a
/// subtype that `parse_subtype` consumes fully, and nothing else; the parser's
/// lowering (`lower_protection_card_type`) and the coverage fence
/// (`keyword_is_inert_protection_grant`) read this one predicate so neither
/// drifts from the matcher's two acceptance paths.
pub fn protection_card_type_is_satisfiable(quality: &str) -> bool {
    const CORE_TYPE_WORDS: [&str; 14] = [
        "artifact",
        "artifacts",
        "creature",
        "creatures",
        "enchantment",
        "enchantments",
        "instant",
        "instants",
        "sorcery",
        "sorceries",
        "planeswalker",
        "planeswalkers",
        "land",
        "lands",
    ];
    if CORE_TYPE_WORDS
        .iter()
        .any(|word| quality.eq_ignore_ascii_case(word))
    {
        return true;
    }
    let lowered = quality.to_ascii_lowercase();
    super::text_grammar::parse_subtype(&lowered)
        .is_some_and(|(_, consumed)| consumed == lowered.len())
}

pub fn parse_protection_target(s: &str) -> ProtectionTarget {
    // Lookup table on an atomic quality string (not Oracle-text dispatch) — the
    // caller has already isolated the quality token from "protection from X".
    let lower = s.to_ascii_lowercase();
    match lower.as_str() {
        "white" => ProtectionTarget::Color(ManaColor::White),
        "blue" => ProtectionTarget::Color(ManaColor::Blue),
        "black" => ProtectionTarget::Color(ManaColor::Black),
        "red" => ProtectionTarget::Color(ManaColor::Red),
        "green" => ProtectionTarget::Color(ManaColor::Green),
        "multicolored" => ProtectionTarget::Multicolored,
        // CR 702.16a + CR 105.2a: "protection from monocolored" is a color-count
        // quality (exactly one color), NOT a card type. Route to the runtime
        // `source_matches_quality` arm (game/keywords.rs) which already evaluates
        // `source.color.len() == 1`. Multicolored keeps its dedicated variant;
        // monocolored reuses the existing Quality variant (no new variant / no game
        // change). Mirrors parse_hexproof_filter's monocolored→Quality handling.
        "colorless" | "monocolored" => ProtectionTarget::Quality(lower),
        // CR 702.16 + CR 105.4: "the chosen color" / "the color of your choice"
        // resolve at runtime from the granting source's `ChosenAttribute::Color`.
        // "color of your choice" is the as-resolved phrasing (Mother of Runes,
        // Apostle's Blessing, …); "the chosen color" is the anaphor after a
        // preceding "choose a color" instruction. Both land on the same variant.
        "the chosen color"
        | "chosen color"
        | "the color of your choice"
        | "color of your choice" => ProtectionTarget::ChosenColor,
        // CR 702.16 + CR 205.2: "the chosen card type" resolves at
        // runtime from the source permanent's chosen `CardType` attribute.
        "the chosen card type" | "chosen card type" => ProtectionTarget::ChosenCardType,
        // CR 702.16a + CR 201.2: "the chosen card name" resolves at runtime
        // from the source permanent's chosen `CardName` attribute.
        "the chosen card name" | "chosen card name" | "the chosen name" | "chosen name" => {
            ProtectionTarget::ChosenCardName
        }
        // CR 702.16: "the chosen player" resolves from the
        // protected permanent's persisted `ChosenAttribute::Player`.
        "the chosen player" | "chosen player" => ProtectionTarget::ChosenPlayer,
        // CR 702.16k + CR 608.2c: "protection from that player" — the
        // declared-target anaphor (Eon Frolicker). The quality is not a
        // characteristic; it names the player targeted by the enclosing
        // ability, so it carries a player reference and is fixed to that
        // player when the effect is applied.
        "that player" => ProtectionTarget::FromPlayer(super::ability::ControllerRef::TargetPlayer),
        // CR 702.16j: "protection from everything" — typed variant, not stringly-typed
        "everything" => ProtectionTarget::Everything,
        // CR 701.54b: "protection from Ring-bearers" names a designation.
        "ring-bearers" => ProtectionTarget::RingBearers,
        // CR 702.16k: "protection from each of your opponents" (Figure of
        // Fable's Avatar form) and its phrasings — protection from every
        // opponent of the protected permanent's controller.
        // CR 702.16i: "protection from each ... players" is shorthand for
        // separate protection from each; the Opponent scope captures all of them.
        "each of your opponents" | "your opponents" | "an opponent" | "opponents" => {
            ProtectionTarget::FromPlayer(super::ability::ControllerRef::Opponent)
        }
        // Lowercase the stored quality — `source_matches_card_type` only matches
        // lowercase, so the canonical stored form must be lowercase.
        _ if lower.starts_with("from ") => ProtectionTarget::Quality(lower),
        _ => {
            // CR 702.16i: "each color that's not in your commander's color identity"
            // — a dynamic color set, expanded into concrete colors at grant time.
            if let Some(set) = parse_protection_color_set(&lower) {
                return ProtectionTarget::EachColor(set);
            }
            // CR 702.16a + CR 202.3: "mana value N or less/greater" — protection
            // from objects whose mana value satisfies a comparator threshold.
            if let Some(filter) = parse_protection_mana_value_filter(&lower) {
                return ProtectionTarget::Filter(TargetFilter::Typed(filter));
            }
            ProtectionTarget::CardType(lower)
        }
    }
}

/// CR 702.16i: Parse a qualified color set, read live from the board or fixed at
/// game start (a commander's color identity, CR 903.4a). One trailing period is
/// tolerated because the keyword quality splitter can preserve punctuation.
fn parse_protection_color_set(s: &str) -> Option<ProtectionColorSet> {
    type E<'a> = nom::error::Error<&'a str>;

    all_consuming(terminated(
        preceded(
            tag::<_, _, E<'_>>("each color "),
            alt((
                value(
                    ProtectionColorSet::OutsideCommanderColorIdentity,
                    (
                        alt((
                            tag("that's not in "),
                            tag("that is not in "),
                            tag("not in "),
                        )),
                        super::text_grammar::parse_your_commanders_color_identity,
                    ),
                ),
                value(
                    ProtectionColorSet::AmongPermanentsYouControl,
                    (tag("among "), tag("permanents "), tag("you control")),
                ),
            )),
        ),
        opt(tag(".")),
    ))
    .parse(s)
    .ok()
    .map(|(_, set)| set)
    .or_else(|| parse_protection_referent_colors(s))
}

/// CR 702.16i + CR 608.2c: "each of that creature's colors" / "each of that
/// permanent's colors" — the colors of the object the enclosing ability
/// already refers to, bound to the parent target. "That spell" and "its" are
/// left untyped: they name a triggering spell or the protected object itself,
/// which this referent does not cover. The demonstrative names an object
/// an earlier instruction of the same ability chose, so the quality only
/// appears inside a resolving effect, where it is latched
/// (`effects::effect::snapshot_transient_modifications`); no printed static
/// has such an antecedent.
fn parse_protection_referent_colors(s: &str) -> Option<ProtectionColorSet> {
    type E<'a> = nom::error::Error<&'a str>;

    all_consuming(terminated(
        preceded(
            tag::<_, _, E<'_>>("each of that "),
            terminated(alt((tag("creature"), tag("permanent"))), tag("'s colors")),
        ),
        opt(tag(".")),
    ))
    .parse(s)
    .ok()
    .map(|_| ProtectionColorSet::ColorsOf(TargetFilter::ParentTarget))
}

/// CR 702.16a + CR 202.3: Parse "mana value N or less/greater" into a
/// `TypedFilter` with a `Cmc` property. Uses nom combinators for structured
/// extraction. Returns `None` if the input doesn't match.
fn parse_protection_mana_value_filter(s: &str) -> Option<TypedFilter> {
    type E<'a> = nom::error::Error<&'a str>;

    // "mana value N or less" / "mana value N or greater"
    let (rest, _) = tag::<_, _, E<'_>>("mana value ").parse(s).ok()?;
    let (rest, n) = super::text_grammar::parse_number(rest).ok()?;
    let (rest, comparator) = preceded(
        tag::<_, _, E<'_>>(" or "),
        alt((
            value(Comparator::LE, tag("less")),
            value(Comparator::GE, tag("greater")),
        )),
    )
    .parse(rest)
    .ok()?;
    if !rest.is_empty() {
        return None;
    }

    Some(TypedFilter::default().properties(vec![FilterProp::Cmc {
        comparator,
        value: QuantityExpr::Fixed { value: n as i32 },
    }]))
}

/// Custom Deserialize: accepts both the typed externally-tagged format (new)
/// and plain "Name:Param" strings (legacy card-data.json).
///
/// Plain strings such as "Flying" and "Equip:3" use `FromStr`. Source card
/// keyword lists carry bare names. Tagged keywords in saved games use the
/// stored payload directly, including any previously serialized zero cost.
impl<'de> Deserialize<'de> for Keyword {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;

        match &value {
            serde_json::Value::String(s) => {
                // Plain string: parse via FromStr (handles both "Flying" and "Equip:3")
                Ok(s.parse::<Keyword>().unwrap())
            }
            serde_json::Value::Object(map) => {
                // Externally-tagged enum: the key is the variant name
                // For unit variants serialized as strings this path won't be hit.
                // For parameterized variants: {"Kicker": {"Cost": ...}}
                if let Some((variant, data)) = map.iter().next() {
                    keyword_from_tagged(variant, data).map_err(serde::de::Error::custom)
                } else {
                    Err(serde::de::Error::custom("empty object for Keyword"))
                }
            }
            _ => Err(serde::de::Error::custom(
                "expected string or object for Keyword",
            )),
        }
    }
}

/// Reconstruct a Keyword from an externally-tagged JSON object.
fn keyword_from_tagged(variant: &str, data: &serde_json::Value) -> Result<Keyword, String> {
    // Helper to deserialize ManaCost from Value
    fn mana(v: &serde_json::Value) -> Result<ManaCost, String> {
        serde_json::from_value(v.clone()).map_err(|e| format!("ManaCost: {e}"))
    }
    fn uint(v: &serde_json::Value) -> u32 {
        v.as_u64().unwrap_or(0) as u32
    }
    // CR 602.5b: Crew's `once_per_turn` cadence. Accepts the current
    // `Option<ActivationRestriction>` shape (`null` / `{"type":"OnlyOnceEachTurn"}`)
    // and the legacy `ActivationCadence` tagged shape
    // (`{"type":"Unlimited"}` / `{"type":"OncePerTurn"}`), mapping both to
    // `Some(ActivationRestriction::OnlyOnceEachTurn)` for the once-each-turn case.
    fn crew_cadence_from_value(
        v: &serde_json::Value,
    ) -> Result<Option<Box<ActivationRestriction>>, String> {
        if v.is_null() {
            return Ok(None);
        }
        match v.get("type").and_then(|t| t.as_str()) {
            Some("Unlimited") => Ok(None),
            Some("OncePerTurn") => Ok(Some(Box::new(ActivationRestriction::OnlyOnceEachTurn))),
            _ => serde_json::from_value::<ActivationRestriction>(v.clone())
                .map(|r| Some(Box::new(r)))
                .map_err(|e| format!("Crew once_per_turn: {e}")),
        }
    }
    fn bloodthirst(v: &serde_json::Value) -> Result<BloodthirstValue, String> {
        if let Some(s) = v.as_str() {
            Ok(parse_bloodthirst_value(s))
        } else if v.is_number() {
            Ok(BloodthirstValue::Fixed(uint(v)))
        } else {
            serde_json::from_value(v.clone()).map_err(|e| format!("Bloodthirst: {e}"))
        }
    }
    // Card data and saves written before `SuspendCount` hold a bare number.
    fn suspend_count(v: &serde_json::Value) -> Result<SuspendCount, String> {
        match v.as_u64() {
            Some(count) => u32::try_from(count)
                .map(SuspendCount::Fixed)
                .map_err(|_| "Suspend: count exceeds u32".to_string()),
            None => serde_json::from_value(v.clone()).map_err(|e| format!("Suspend count: {e}")),
        }
    }

    match variant {
        "Flying" => Ok(Keyword::Flying),
        "FirstStrike" => Ok(Keyword::FirstStrike),
        "DoubleStrike" => Ok(Keyword::DoubleStrike),
        "Trample" => Ok(Keyword::Trample),
        "TrampleOverPlaneswalkers" => Ok(Keyword::TrampleOverPlaneswalkers),
        "Deathtouch" => Ok(Keyword::Deathtouch),
        "Lifelink" => Ok(Keyword::Lifelink),
        "Vigilance" => Ok(Keyword::Vigilance),
        "Haste" => Ok(Keyword::Haste),
        "Reach" => Ok(Keyword::Reach),
        "Defender" => Ok(Keyword::Defender),
        "Menace" => Ok(Keyword::Menace),
        "Indestructible" => Ok(Keyword::Indestructible),
        "Hexproof" => Ok(Keyword::Hexproof),
        "Shroud" => Ok(Keyword::Shroud),
        "Flash" => Ok(Keyword::Flash),
        "Fear" => Ok(Keyword::Fear),
        "Intimidate" => Ok(Keyword::Intimidate),
        "Skulk" => Ok(Keyword::Skulk),
        "Shadow" => Ok(Keyword::Shadow),
        "Horsemanship" => Ok(Keyword::Horsemanship),
        "Wither" => Ok(Keyword::Wither),
        "Infect" => Ok(Keyword::Infect),
        "Afflict" => Ok(Keyword::Afflict(uint(data).max(1))),
        "StartingIntensity" => Ok(Keyword::StartingIntensity(uint(data))),
        "Prowess" => Ok(Keyword::Prowess),
        "Undying" => Ok(Keyword::Undying),
        "Persist" => Ok(Keyword::Persist),
        "Cascade" => Ok(Keyword::Cascade),
        "Convoke" => Ok(Keyword::Convoke),
        "Waterbend" => Ok(Keyword::Waterbend),
        "Delve" => Ok(Keyword::Delve),
        "Devoid" => Ok(Keyword::Devoid),
        "Changeling" => Ok(Keyword::Changeling),
        "Phasing" => Ok(Keyword::Phasing),
        "Battlecry" => Ok(Keyword::Battlecry),
        "Decayed" => Ok(Keyword::Decayed),
        "Unleash" => Ok(Keyword::Unleash),
        "Riot" => Ok(Keyword::Riot),
        "LivingWeapon" => Ok(Keyword::LivingWeapon),
        "JobSelect" => Ok(Keyword::JobSelect),
        "ForMirrodin" => Ok(Keyword::ForMirrodin),
        "TotemArmor" => Ok(Keyword::TotemArmor),
        "Exalted" => Ok(Keyword::Exalted),
        "Flanking" => Ok(Keyword::Flanking),
        "Evolve" => Ok(Keyword::Evolve),
        "Extort" => Ok(Keyword::Extort),
        "Increment" => Ok(Keyword::Increment),
        "Exploit" => Ok(Keyword::Exploit),
        "Explore" => Ok(Keyword::Explore),
        "Ascend" => Ok(Keyword::Ascend),
        "Storied" => Ok(Keyword::Storied),
        "StartYourEngines" => Ok(Keyword::StartYourEngines),
        "Soulbond" => Ok(Keyword::Soulbond),
        "Banding" => Ok(Keyword::Banding),
        "BandsWithOther" => Ok(Keyword::BandsWithOther(
            data.as_str()
                .map(normalize_bands_with_other_quality)
                .unwrap_or_default(),
        )),
        "Epic" => Ok(Keyword::Epic),
        "Fuse" => Ok(Keyword::Fuse),
        "Gravestorm" => Ok(Keyword::Gravestorm),
        "Haunt" => Ok(Keyword::Haunt),
        "Hideaway" => {
            // Accept both unit (legacy null/string) and parameterized u32
            Ok(Keyword::Hideaway(data.as_u64().unwrap_or(4) as u32))
        }
        "Improvise" => Ok(Keyword::Improvise),
        "Ingest" => Ok(Keyword::Ingest),
        "Melee" => Ok(Keyword::Melee),
        "Mentor" => Ok(Keyword::Mentor),
        "Myriad" => Ok(Keyword::Myriad),
        "Provoke" => Ok(Keyword::Provoke),
        "Rebound" => Ok(Keyword::Rebound),
        "Retrace" => Ok(Keyword::Retrace),
        "SplitSecond" => Ok(Keyword::SplitSecond),
        "Storm" => Ok(Keyword::Storm),
        "Suspend" => {
            let object = data.as_object().ok_or("Suspend: expected object")?;
            let count = object.get("count").ok_or("Suspend: missing count")?;
            let cost = object.get("cost").ok_or("Suspend: missing cost")?;
            Ok(Keyword::Suspend {
                count: suspend_count(count)?,
                cost: mana(cost)?,
            })
        }
        "Gift" => serde_json::from_value(data.clone())
            .map(Keyword::Gift)
            .map_err(|error| format!("GiftKind: {error}")),
        "Discover" => serde_json::from_value(data.clone())
            .map(Keyword::Discover)
            .map_err(|error| format!("Discover: {error}")),
        "Spree" => Ok(Keyword::Spree),
        "Tiered" => Ok(Keyword::Tiered),
        "Ravenous" => Ok(Keyword::Ravenous),
        "Daybound" => Ok(Keyword::Daybound),
        "Nightbound" => Ok(Keyword::Nightbound),
        "Enlist" => Ok(Keyword::Enlist),
        "ReadAhead" => Ok(Keyword::ReadAhead),
        "Compleated" => Ok(Keyword::Compleated),
        "Conspire" => Ok(Keyword::Conspire),
        "Demonstrate" => Ok(Keyword::Demonstrate),
        "Aftermath" => Ok(Keyword::Aftermath),
        "Dethrone" => Ok(Keyword::Dethrone),
        "DoubleTeam" => Ok(Keyword::DoubleTeam),
        "LivingMetal" => Ok(Keyword::LivingMetal),
        // CR 702.24a: Current serialized keywords carry the typed
        // `AbilityCost` emitted by this engine. Preserve it faithfully; only
        // the historic raw-string form falls back because parsing Oracle mana
        // syntax is outside this deserialization boundary.
        "Cumulative" | "CumulativeUpkeep" => {
            let cost = if data.is_string() {
                AbilityCost::Mana {
                    cost: ManaCost::zero(),
                }
            } else {
                serde_json::from_value(data.clone())
                    .map_err(|error| format!("CumulativeUpkeep: {error}"))?
            };
            Ok(Keyword::CumulativeUpkeep(cost))
        }
        "Ripple" => serde_json::from_value(data.clone())
            .map(Keyword::Ripple)
            .map_err(|error| format!("Ripple: {error}")),
        "Totem" => Ok(Keyword::Totem),
        // Parameterized: ManaCost (new keywords)
        "Warp" => Ok(Keyword::Warp(mana(data)?)),
        "Sneak" => Ok(Keyword::Sneak(mana(data)?)),
        "WebSlinging" => Ok(Keyword::WebSlinging(mana(data)?)),
        // Parameterized: u32 (new keywords)
        "Mobilize" => {
            // Accept both integer (legacy) and QuantityExpr object
            if let Some(n) = data.as_u64() {
                Ok(Keyword::Mobilize(QuantityExpr::Fixed { value: n as i32 }))
            } else {
                let expr: QuantityExpr =
                    serde_json::from_value(data.clone()).map_err(|e| format!("Mobilize: {e}"))?;
                Ok(Keyword::Mobilize(expr))
            }
        }
        // Parameterized: ManaCost
        "Kicker" => Ok(Keyword::Kicker(mana(data)?)),
        "Cycling" => {
            // Accept both legacy ManaCost format and new CyclingCost tagged format.
            if let Ok(cycling_cost) = serde_json::from_value::<CyclingCost>(data.clone()) {
                Ok(Keyword::Cycling(cycling_cost))
            } else {
                Ok(Keyword::Cycling(CyclingCost::Mana(mana(data)?)))
            }
        }
        "Flashback" => {
            // Accept both legacy ManaCost format and new FlashbackCost tagged format
            if let Ok(fb_cost) = serde_json::from_value::<FlashbackCost>(data.clone()) {
                Ok(Keyword::Flashback(fb_cost))
            } else {
                Ok(Keyword::Flashback(FlashbackCost::Mana(mana(data)?)))
            }
        }
        "Ward" => {
            // Accept both legacy ManaCost format and new WardCost tagged format
            if let Ok(ward_cost) = serde_json::from_value::<WardCost>(data.clone()) {
                Ok(Keyword::Ward(ward_cost))
            } else {
                Ok(Keyword::Ward(WardCost::Mana(mana(data)?)))
            }
        }
        "Equip" => Ok(Keyword::Equip(mana(data)?)),
        "Ninjutsu" => Ok(Keyword::Ninjutsu(mana(data)?)),
        "CommanderNinjutsu" => Ok(Keyword::CommanderNinjutsu(mana(data)?)),
        "Reconfigure" => Ok(Keyword::Reconfigure(mana(data)?)),
        "Bestow" => {
            // Accept both the legacy bare ManaCost format and the new tagged
            // BestowCost format (Mana / NonMana) — mirrors Flashback/Embalm.
            if let Ok(bestow_cost) = serde_json::from_value::<BestowCost>(data.clone()) {
                Ok(Keyword::Bestow(bestow_cost))
            } else {
                Ok(Keyword::Bestow(BestowCost::Mana(mana(data)?)))
            }
        }
        "Embalm" => {
            // Accept both legacy ManaCost format and new EmbalmCost tagged format.
            if let Ok(embalm_cost) = serde_json::from_value::<EmbalmCost>(data.clone()) {
                Ok(Keyword::Embalm(embalm_cost))
            } else {
                Ok(Keyword::Embalm(EmbalmCost::Mana(mana(data)?)))
            }
        }
        "Eternalize" => {
            // Accept both legacy ManaCost format and new EternalizeCost tagged format.
            if let Ok(eternalize_cost) = serde_json::from_value::<EternalizeCost>(data.clone()) {
                Ok(Keyword::Eternalize(eternalize_cost))
            } else {
                Ok(Keyword::Eternalize(EternalizeCost::Mana(mana(data)?)))
            }
        }
        "Unearth" => Ok(Keyword::Unearth(mana(data)?)),
        "Prowl" => Ok(Keyword::Prowl(mana(data)?)),
        "Morph" => {
            if let Ok(morph_cost) = serde_json::from_value::<MorphCost>(data.clone()) {
                Ok(Keyword::Morph(morph_cost))
            } else {
                Ok(Keyword::Morph(MorphCost::Mana(mana(data)?)))
            }
        }
        "Megamorph" => Ok(Keyword::Megamorph(mana(data)?)),
        // CR 702.187b: MTGJSON may provide bare "Mayhem"; the Oracle parser
        // overwrites with the real mana cost extracted from reminder text.
        "Mayhem" => Ok(Keyword::Mayhem(mana(data)?)),
        "Madness" => Ok(Keyword::Madness(mana(data)?)),
        "Miracle" => Ok(Keyword::Miracle(mana(data)?)),
        "Dash" => Ok(Keyword::Dash(mana(data)?)),
        // CR 702.119a: Historic bare Emerge payloads use only the mana cost,
        // which implies the ordinary creature sacrifice filter.
        "Emerge" => match serde_json::from_value::<EmergeCost>(data.clone()) {
            Ok(cost) => Ok(Keyword::Emerge(cost)),
            Err(_) => Ok(Keyword::Emerge(EmergeCost::creature(mana(data)?))),
        },
        "EmergeFromQuality" => serde_json::from_value(data.clone())
            .map(Keyword::Emerge)
            .map_err(|error| format!("EmergeFromQuality: {error}")),
        "Harmonize" => Ok(Keyword::Harmonize(mana(data)?)),
        // CR 702.138a: MTGJSON provides bare "Escape" with no structured cost data.
        // Accept both legacy ManaCost format and new EscapeCost tagged format
        // (Mana / NonMana compound) — mirrors Flashback/Evoke/Bestow.
        "Escape" => {
            if let Ok(escape_cost) = serde_json::from_value::<EscapeCost>(data.clone()) {
                Ok(Keyword::Escape(escape_cost))
            } else {
                Ok(Keyword::Escape(EscapeCost::Mana(mana(data)?)))
            }
        }
        "Evoke" => {
            // Accept both legacy ManaCost format and new EvokeCost tagged format.
            if let Ok(ev_cost) = serde_json::from_value::<EvokeCost>(data.clone()) {
                Ok(Keyword::Evoke(ev_cost))
            } else {
                Ok(Keyword::Evoke(EvokeCost::Mana(mana(data)?)))
            }
        }
        "Foretell" => Ok(Keyword::Foretell(mana(data)?)),
        "Mutate" => Ok(Keyword::Mutate(mana(data)?)),
        "Disturb" => Ok(Keyword::Disturb(mana(data)?)),
        "Disguise" => Ok(Keyword::Disguise(
            serde_json::from_value::<DisguiseCost>(data.clone())
                .or_else(|_| mana(data).map(DisguiseCost::Mana))?,
        )),
        "Blitz" => {
            // Accept both the legacy bare ManaCost format and the new tagged
            // BlitzCost format (Mana / NonMana) — mirrors Flashback/Bestow.
            if let Ok(blitz_cost) = serde_json::from_value::<BlitzCost>(data.clone()) {
                Ok(Keyword::Blitz(blitz_cost))
            } else {
                Ok(Keyword::Blitz(BlitzCost::Mana(mana(data)?)))
            }
        }
        "Overload" => Ok(Keyword::Overload(mana(data)?)),
        // CR 702.162a: More Than Meets the Eye {cost} — alternative cost to cast converted.
        "MoreThanMeetsTheEye" => Ok(Keyword::MoreThanMeetsTheEye(mana(data)?)),
        "Spectacle" => Ok(Keyword::Spectacle(mana(data)?)),
        // CR 702.173a: Freerunning alternative cost.
        "Freerunning" => Ok(Keyword::Freerunning(mana(data)?)),
        "Surge" => Ok(Keyword::Surge(mana(data)?)),
        // CR 702.59a: Recover {cost}
        "Recover" => Ok(Keyword::Recover(mana(data)?)),
        "Encore" => Ok(Keyword::Encore(mana(data)?)),
        "Buyback" => {
            // Accept both legacy ManaCost format and new BuybackCost tagged format.
            if let Ok(bb_cost) = serde_json::from_value::<BuybackCost>(data.clone()) {
                Ok(Keyword::Buyback(bb_cost))
            } else {
                Ok(Keyword::Buyback(BuybackCost::Mana(mana(data)?)))
            }
        }
        // CR 702.153a
        "Casualty" => Ok(Keyword::Casualty(uint(data))),
        // CR 702.42a
        "Entwine" => {
            // `EntwineCost`'s `from = "EntwineCostWire"` shim already accepts the
            // legacy bare `ManaCost` payload (`EntwineCostWire::LegacyMana`), so
            // this is the single authority for both the legacy and tagged shapes.
            // A malformed payload surfaces the `EntwineCost` error instead of
            // being silently re-read as a bare `ManaCost`.
            serde_json::from_value::<EntwineCost>(data.clone())
                .map(Keyword::Entwine)
                .map_err(|e| format!("Entwine: {e}"))
        }
        // CR 702.120a: accept both legacy ManaCost format and new AbilityCost tagged format.
        "Escalate" => {
            if let Ok(cost) = serde_json::from_value::<AbilityCost>(data.clone()) {
                Ok(Keyword::Escalate(cost))
            } else {
                Ok(Keyword::Escalate(AbilityCost::Mana { cost: mana(data)? }))
            }
        }
        // CR 702.41a
        "Affinity" => {
            let tf: TypedFilter =
                serde_json::from_value(data.clone()).map_err(|e| format!("Affinity: {e}"))?;
            Ok(Keyword::Affinity(tf))
        }
        // CR 702.30a: accept both legacy ManaCost format and new EchoCost tagged format.
        "Echo" => {
            if let Ok(echo_cost) = serde_json::from_value::<EchoCost>(data.clone()) {
                Ok(Keyword::Echo(echo_cost))
            } else {
                Ok(Keyword::Echo(EchoCost::Mana(mana(data)?)))
            }
        }
        "Outlast" => Ok(Keyword::Outlast(mana(data)?)),
        "Scavenge" => Ok(Keyword::Scavenge(mana(data)?)),
        // CR 702.77a: Reinforce N—[cost]. Data is { "count": N, "cost": "..." }.
        // count may be a number (fixed N) or the string "x"/"X" (Variable X, stored as 0).
        "Reinforce" => {
            let obj = data.as_object().ok_or("Reinforce: expected object")?;
            let count = obj
                .get("count")
                .map(|v| {
                    if let Some(n) = v.as_u64() {
                        n as u32
                    } else if v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("x")) {
                        0
                    } else {
                        1
                    }
                })
                .unwrap_or(1);
            let cost_val = obj.get("cost").unwrap_or(data);
            let cost = mana(cost_val)?;
            Ok(Keyword::Reinforce { count, cost })
        }
        // CR 702.113a: Awaken N—{cost} — same count+cost shape as Reinforce.
        "Awaken" => {
            let obj = data.as_object().ok_or("Awaken: expected object")?;
            let count = obj.get("count").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let cost_val = obj.get("cost").unwrap_or(data);
            let cost = mana(cost_val)?;
            Ok(Keyword::Awaken { count, cost })
        }
        "Fortify" => Ok(Keyword::Fortify(mana(data)?)),
        "Prototype" => {
            if let Some(cost_val) = data.get("cost") {
                let cost = mana(cost_val)?;
                let power = data.get("power").and_then(|v| v.as_i64()).map(|v| v as i32);
                let toughness = data
                    .get("toughness")
                    .and_then(|v| v.as_i64())
                    .map(|v| v as i32);
                Ok(Keyword::Prototype {
                    cost,
                    power,
                    toughness,
                })
            } else {
                Ok(Keyword::Prototype {
                    cost: mana(data)?,
                    power: None,
                    toughness: None,
                })
            }
        }
        "Plot" => Ok(Keyword::Plot(mana(data)?)),
        // CR 702.167a/b: New struct format
        // `{"Craft": {"cost": {...}, "materials": {...}, "count": N}}`.
        // Legacy format `{"Craft": {mana_cost}}` (and the bare-mana fallback)
        // defaults materials to the creature class and count to 1.
        "Craft" => {
            if let Some(cost_val) = data.get("cost") {
                let materials = data
                    .get("materials")
                    .map(|m| {
                        serde_json::from_value::<TargetFilter>(m.clone())
                            .map_err(|e| format!("Craft materials: {e}"))
                    })
                    .transpose()?
                    .unwrap_or_else(craft_materials_default);
                let count = data
                    .get("count")
                    .and_then(|value| {
                        serde_json::from_value::<CostObjectCount>(value.clone())
                            .ok()
                            .or_else(|| {
                                value
                                    .as_u64()
                                    .map(|count| CostObjectCount::exactly(count as u32))
                            })
                    })
                    .unwrap_or_default();
                Ok(Keyword::Craft {
                    cost: mana(cost_val)?,
                    materials,
                    count,
                })
            } else {
                Ok(Keyword::Craft {
                    cost: mana(data)?,
                    materials: craft_materials_default(),
                    count: CostObjectCount::exactly(1),
                })
            }
        }
        "Offspring" => Ok(Keyword::Offspring(mana(data)?)),
        "Impending" => {
            // New format: {"Impending": {"cost": {...}, "counters": N}}
            // Legacy format: {"Impending": {mana_cost}} — treat as counters=0 fallback.
            if let Some(cost_val) = data.get("cost") {
                let counters = data.get("counters").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                Ok(Keyword::Impending {
                    cost: mana(cost_val)?,
                    counters,
                })
            } else {
                Ok(Keyword::Impending {
                    cost: mana(data)?,
                    counters: 0,
                })
            }
        }
        "LevelUp" => Ok(Keyword::LevelUp(mana(data)?)),
        // Parameterized: u32
        "Dredge" => Ok(Keyword::Dredge(uint(data))),
        "Modular" => Ok(Keyword::Modular(uint(data))),
        "Renown" => Ok(Keyword::Renown(uint(data))),
        "Fabricate" => Ok(Keyword::Fabricate(uint(data))),
        "Annihilator" => Ok(Keyword::Annihilator(uint(data))),
        "Bushido" => Ok(Keyword::Bushido(uint(data))),
        "Frenzy" => Ok(Keyword::Frenzy(uint(data))),
        "Tribute" => Ok(Keyword::Tribute(uint(data))),
        "Afterlife" => Ok(Keyword::Afterlife(uint(data))),
        "Fading" => Ok(Keyword::Fading(uint(data))),
        "Vanishing" => Ok(Keyword::Vanishing(uint(data))),
        // CR 702.48: Offering — `Offering(String)` serializes as
        // {"Offering": "<quality>"}; round-trip it back rather than dropping
        // the keyword to Unknown on reload of card-data.json.
        "Offering" => Ok(Keyword::Offering(
            data.as_str().unwrap_or_default().to_string(),
        )),
        // Specialize (Alchemy Horizons: Baldur's Gate) — `Specialize(ManaCost)`
        // serializes as {"Specialize": <ManaCost>}; round-trip it back to the
        // typed variant so the synthesized specialize ability is not lost.
        "Specialize" => mana(data).map(Keyword::Specialize),
        "Crew" => {
            // Struct variant: {"Crew": {"power": N, "once_per_turn": {...}}}.
            // A bare number is also accepted for forward/back compatibility.
            if let Some(obj) = data.as_object() {
                let power = obj.get("power").map(uint).unwrap_or(1);
                let once_per_turn = obj
                    .get("once_per_turn")
                    .map(crew_cadence_from_value)
                    .transpose()?
                    .flatten();
                Ok(Keyword::Crew {
                    power,
                    once_per_turn,
                })
            } else {
                Ok(Keyword::Crew {
                    power: uint(data),
                    once_per_turn: None,
                })
            }
        }
        "Rampage" => Ok(Keyword::Rampage(uint(data))),
        "Absorb" => Ok(Keyword::Absorb(uint(data))),
        "Poisonous" => Ok(Keyword::Poisonous(uint(data))),
        "Bloodthirst" => Ok(Keyword::Bloodthirst(bloodthirst(data)?)),
        "Amplify" => Ok(Keyword::Amplify(uint(data))),
        "Graft" => Ok(Keyword::Graft(uint(data))),
        "Devour" => {
            // Struct variant: {"Devour": {"n": N, "quality": <TypeFilter>}}.
            // A bare number {"Devour": N} is also accepted for back-compat with
            // card-data serialized before the CR 702.82c quality axis existed; it
            // deserializes to the CR 702.82a creature default. Mirrors the Crew arm.
            if let Some(obj) = data.as_object() {
                let n = obj.get("n").map(uint).unwrap_or(1);
                let quality = obj
                    .get("quality")
                    .cloned()
                    .map(serde_json::from_value::<TypeFilter>)
                    .transpose()
                    .map_err(|e| e.to_string())?
                    .unwrap_or(TypeFilter::Creature);
                Ok(Keyword::Devour { n, quality })
            } else {
                Ok(Keyword::Devour {
                    n: uint(data),
                    quality: TypeFilter::Creature,
                })
            }
        }
        // CR 702.164 / CR 702.171a / CR 702.46 / CR 702.165
        "Toxic" => Ok(Keyword::Toxic(uint(data))),
        "Saddle" => Ok(Keyword::Saddle(uint(data))),
        // Teamwork N — optional additional cast cost (CR 601.2b/f).
        "Teamwork" => Ok(Keyword::Teamwork(uint(data))),
        "Soulshift" => Ok(Keyword::Soulshift(uint(data))),
        "Backup" => Ok(Keyword::Backup(uint(data))),
        // Avatar crossover: Firebending
        "Firebending" => {
            if let Some(n) = data.as_u64() {
                Ok(Keyword::Firebending(QuantityExpr::Fixed {
                    value: n as i32,
                }))
            } else {
                let expr: QuantityExpr = serde_json::from_value(data.clone())
                    .map_err(|e| format!("Firebending: {e}"))?;
                Ok(Keyword::Firebending(expr))
            }
        }
        // CR 702.157
        "Squad" => Ok(Keyword::Squad(mana(data)?)),
        // CR 702.56a: Replicate {cost}
        "Replicate" => serde_json::from_value(data.clone())
            .map(Keyword::Replicate)
            .map_err(|e| format!("ReplicateCost: {e}")),
        // CR 702.29
        "Typecycling" => {
            let obj = data.as_object().ok_or("Typecycling: expected object")?;
            let cost: ManaCost =
                serde_json::from_value(obj.get("cost").cloned().unwrap_or_default())
                    .map_err(|e| format!("Typecycling cost: {e}"))?;
            let subtype = obj
                .get("subtype")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Ok(Keyword::Typecycling { cost, subtype })
        }
        // Parameterized: special
        "HexproofFrom" => {
            let hf: HexproofFilter =
                serde_json::from_value(data.clone()).map_err(|e| format!("HexproofFrom: {e}"))?;
            Ok(Keyword::HexproofFrom(hf))
        }
        "Protection" => {
            let pt: ProtectionTarget =
                serde_json::from_value(data.clone()).map_err(|e| format!("Protection: {e}"))?;
            Ok(Keyword::Protection(pt))
        }
        "Landwalk" => Ok(Keyword::Landwalk(data.as_str().unwrap_or("").to_string())),
        "Partner" => {
            let pt: PartnerType =
                serde_json::from_value(data.clone()).map_err(|e| format!("Partner: {e}"))?;
            Ok(Keyword::Partner(pt))
        }
        "Companion" => {
            let condition: CompanionCondition =
                serde_json::from_value(data.clone()).map_err(|e| format!("Companion: {e}"))?;
            Ok(Keyword::Companion(condition))
        }
        "Enchant" => {
            let tf: TargetFilter =
                serde_json::from_value(data.clone()).map_err(|e| format!("Enchant: {e}"))?;
            Ok(Keyword::Enchant(tf))
        }
        "EtbCounter" => {
            let obj = data.as_object().ok_or("EtbCounter: expected object")?;
            let counter_type = obj
                .get("counter_type")
                .and_then(|v| v.as_str())
                .map(parse_counter_type)
                .unwrap_or(CounterType::Plus1Plus1);
            let count = obj.get("count").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            Ok(Keyword::EtbCounter {
                counter_type,
                count,
            })
        }
        // CR 702.47a / CR 702.166a / CR 702.43a / CR 702.72a / CR 702.149a
        // CR 702.132a / CR 702.133a / CR 702.99a / CR 702.53a / CR 702.148a / CR 702.125a
        "Splice" => {
            // Struct form `{ "subtype": "Arcane", "cost": {..} }` (mirrors Typecycling).
            // A bare string is treated as a costless legacy subtype.
            if let Some(subtype) = data.as_str() {
                return Ok(Keyword::Splice {
                    subtype: subtype.to_string(),
                    cost: ManaCost::zero(),
                });
            }
            let obj = data
                .as_object()
                .ok_or("Splice: expected object or string")?;
            let cost: ManaCost =
                serde_json::from_value(obj.get("cost").cloned().unwrap_or_default())
                    .map_err(|e| format!("Splice cost: {e}"))?;
            let subtype = obj
                .get("subtype")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Ok(Keyword::Splice { subtype, cost })
        }
        "Bargain" => Ok(Keyword::Bargain),
        "Sunburst" => Ok(Keyword::Sunburst),
        "Champion" => Ok(Keyword::Champion(data.as_str().unwrap_or("").to_string())),
        "Training" => Ok(Keyword::Training),
        "Assist" => Ok(Keyword::Assist),
        "Augment" => Ok(Keyword::Augment),
        "JumpStart" => Ok(Keyword::JumpStart),
        "Cipher" => Ok(Keyword::Cipher),
        "Transmute" => Ok(Keyword::Transmute(mana(data)?)),
        // CR 702.71a: Transfigure {cost}
        "Transfigure" => Ok(Keyword::Transfigure(mana(data)?)),
        "Cleave" => Ok(Keyword::Cleave(mana(data)?)),
        "Undaunted" => Ok(Keyword::Undaunted),
        // CR 702.184a: Station — fixed activated ability keyword.
        "Station" => Ok(Keyword::Station),
        // CR 702.xxx: Paradigm (Strixhaven) — bare keyword.
        "Paradigm" => Ok(Keyword::Paradigm),
        "Unknown" => Ok(Keyword::Unknown(data.as_str().unwrap_or("").to_string())),
        _ => Ok(Keyword::Unknown(format!("{variant}:{data}"))),
    }
}

/// Test helpers shared by this file's tests and the test relocated out of them.
#[cfg(any(test, feature = "test-support"))]
pub mod test_helpers {
    use super::*;
    use crate::types::ability::Effect;

    pub fn mc(s: &str) -> ManaCost {
        parse_keyword_mana_cost(s).expect("valid keyword mana cost")
    }

    /// A non-mana cost — the payload shape a mana-only fallback silently eats.
    pub fn pay_life_cost() -> AbilityCost {
        AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value: 3 },
        }
    }

    /// One distinctive sample per payload-bearing `Keyword` variant.
    ///
    /// Kept in lockstep with `payload_variant_name` below, which fails to
    /// compile when a variant is added.
    pub fn payload_bearing_samples() -> Vec<Keyword> {
        vec![
            Keyword::HexproofFrom(HexproofFilter::Quality("multicolored".to_string())),
            Keyword::Afflict(3),
            Keyword::StartingIntensity(3),
            Keyword::Dredge(3),
            Keyword::Modular(3),
            Keyword::Renown(3),
            Keyword::Fabricate(3),
            Keyword::Annihilator(3),
            Keyword::Bushido(3),
            Keyword::Frenzy(3),
            Keyword::Tribute(3),
            Keyword::Unearth(mc("{2}{R}")),
            Keyword::Afterlife(3),
            Keyword::Enchant(TargetFilter::SelfRef),
            Keyword::EtbCounter {
                counter_type: CounterType::Plus1Plus1,
                count: 3,
            },
            Keyword::Reconfigure(mc("{2}{R}")),
            Keyword::Bestow(BestowCost::NonMana(pay_life_cost())),
            Keyword::Embalm(EmbalmCost::NonMana(pay_life_cost())),
            Keyword::Eternalize(EternalizeCost::NonMana(pay_life_cost())),
            Keyword::Fading(3),
            Keyword::Vanishing(3),
            Keyword::Protection(ProtectionTarget::Multicolored),
            Keyword::Kicker(mc("{2}{R}")),
            Keyword::Cycling(CyclingCost::NonMana(pay_life_cost())),
            Keyword::Flashback(FlashbackCost::NonMana(pay_life_cost())),
            Keyword::Ward(WardCost::PayLife(3)),
            Keyword::Equip(mc("{2}{R}")),
            Keyword::Landwalk("Island".to_string()),
            Keyword::Rampage(3),
            Keyword::Absorb(3),
            Keyword::Crew {
                power: 3,
                once_per_turn: Some(Box::new(ActivationRestriction::OnlyOnceEachTurn)),
            },
            Keyword::Partner(PartnerType::With("Pir".to_string())),
            Keyword::Companion(CompanionCondition::MinManaValue(3)),
            Keyword::Ninjutsu(mc("{2}{R}")),
            Keyword::CommanderNinjutsu(mc("{2}{R}")),
            Keyword::Prowl(mc("{2}{R}")),
            Keyword::morph(pay_life_cost()),
            Keyword::Megamorph(mc("{2}{R}")),
            Keyword::Mayhem(mc("{2}{R}")),
            Keyword::Madness(mc("{2}{R}")),
            Keyword::Miracle(mc("{2}{R}")),
            Keyword::Dash(mc("{2}{R}")),
            Keyword::Emerge(EmergeCost::from_quality(
                mc("{2}{R}"),
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact)),
            )),
            Keyword::Escape(EscapeCost::NonMana(pay_life_cost())),
            Keyword::Harmonize(mc("{2}{R}")),
            Keyword::Evoke(EvokeCost::NonMana(pay_life_cost())),
            Keyword::Foretell(mc("{2}{R}")),
            Keyword::Mutate(mc("{2}{R}")),
            Keyword::Disturb(mc("{2}{R}")),
            Keyword::Disguise(DisguiseCost::Reduced {
                cost: mc("{2}{R}"),
                reduction: Box::new(CostReduction {
                    mode: crate::types::statics::CostModifyMode::Reduce,
                    amount_per: 1,
                    count: QuantityExpr::Fixed { value: 1 },
                    condition: None,
                }),
            }),
            Keyword::Blitz(BlitzCost::NonMana(pay_life_cost())),
            Keyword::Overload(mc("{2}{R}")),
            Keyword::Spectacle(mc("{2}{R}")),
            Keyword::Surge(mc("{2}{R}")),
            Keyword::Encore(mc("{2}{R}")),
            Keyword::Buyback(BuybackCost::NonMana(pay_life_cost())),
            Keyword::Casualty(3),
            Keyword::Echo(EchoCost::NonMana(pay_life_cost())),
            Keyword::Entwine(EntwineCost::NonMana(pay_life_cost())),
            Keyword::Outlast(mc("{2}{R}")),
            Keyword::Scavenge(mc("{2}{R}")),
            Keyword::Reinforce {
                count: 3,
                cost: mc("{2}{G}"),
            },
            Keyword::Fortify(mc("{2}{R}")),
            Keyword::Prototype {
                cost: mc("{1}{U}"),
                power: Some(2),
                toughness: Some(3),
            },
            Keyword::Plot(mc("{2}{R}")),
            Keyword::Craft {
                cost: mc("{3}{B}"),
                materials: TypedFilter::new(TypeFilter::Artifact).into(),
                count: CostObjectCount::exactly(2),
            },
            Keyword::Offspring(mc("{2}{R}")),
            Keyword::Impending {
                cost: mc("{2}{W}"),
                counters: 4,
            },
            Keyword::LevelUp(mc("{2}{R}")),
            Keyword::Affinity(TypedFilter::default()),
            // CR 702.24a: Aboroth pays by putting a -1/-1 counter on itself.
            Keyword::CumulativeUpkeep(AbilityCost::EffectCost {
                effect: Box::new(Effect::PutCounter {
                    counter_type: CounterType::Minus1Minus1,
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::SelfRef,
                }),
            }),
            // Stored form is the normalized singular ("Legends" → "Legend"),
            // and `normalize_bands_with_other_quality` is idempotent on it.
            Keyword::BandsWithOther("Legend".to_string()),
            // Hideaway's bare-payload fallback is 4.
            Keyword::Hideaway(2),
            // CR 702.60a: Surging Aether is Ripple 4; the broken arm said 1.
            Keyword::Ripple(4),
            // CR 702.62a: the broken arm said `{count: 0, cost: free}`.
            Keyword::Suspend {
                count: SuspendCount::Fixed(2),
                cost: mc("{1}{R}"),
            },
            Keyword::Warp(mc("{2}{R}")),
            Keyword::Sneak(mc("{2}{R}")),
            Keyword::WebSlinging(mc("{2}{R}")),
            Keyword::Mobilize(QuantityExpr::Fixed { value: 3 }),
            // CR 702.174a: Longstalk Brawl promises a Fish, not a card.
            Keyword::Gift(GiftKind::TappedFish),
            // CR 701.57a: the broken arm said 0.
            Keyword::Discover(3),
            Keyword::Poisonous(3),
            Keyword::Bloodthirst(BloodthirstValue::X),
            Keyword::Amplify(3),
            Keyword::Graft(3),
            // CR 702.82c: a non-`Creature` quality — the arm's back-compat
            // default, so the sample must not be it.
            Keyword::Devour {
                n: 3,
                quality: TypeFilter::Artifact,
            },
            Keyword::Toxic(3),
            Keyword::Saddle(3),
            Keyword::Teamwork(3),
            Keyword::Soulshift(3),
            Keyword::Backup(3),
            Keyword::Squad(mc("{2}{R}")),
            Keyword::Typecycling {
                cost: mc("{2}"),
                subtype: "Plains".to_string(),
            },
            Keyword::Firebending(QuantityExpr::Fixed { value: 3 }),
            Keyword::Splice {
                subtype: "Arcane".to_string(),
                cost: mc("{1}{U}"),
            },
            Keyword::Champion("Elf".to_string()),
            Keyword::Transmute(mc("{2}{R}")),
            Keyword::Transfigure(mc("{2}{R}")),
            Keyword::Escalate(pay_life_cost()),
            Keyword::Recover(mc("{2}{R}")),
            Keyword::Cleave(mc("{2}{R}")),
            Keyword::Replicate(ReplicateCost::Mana(mc("{2}{R}"))),
            Keyword::Awaken {
                count: 4,
                cost: mc("{5}{W}{W}{W}"),
            },
            Keyword::MoreThanMeetsTheEye(mc("{2}{R}")),
            Keyword::Freerunning(mc("{2}{R}")),
            Keyword::Specialize(mc("{2}{R}")),
            Keyword::Offering("Fox".to_string()),
            Keyword::Unknown("Xyzzy".to_string()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::super::mana::ManaCostShard;
    use super::test_helpers::{mc, pay_life_cost, payload_bearing_samples};
    use super::*;

    #[test]
    fn parse_companion_condition_covers_all_printed_forms_and_rejects_unknown() {
        let cases = [
            (
                "Companion — Your starting deck contains only cards with even mana values. (If this card is your chosen companion, you may put it into your hand from outside the game for {3} as a sorcery.)",
                CompanionCondition::EvenManaValues,
            ),
            (
                "Companion — Your starting deck contains only cards with odd mana values and land cards.",
                CompanionCondition::OddManaValues,
            ),
            (
                "Companion — Your starting deck contains only cards with mana value 3 or greater and land cards.",
                CompanionCondition::MinManaValue(3),
            ),
            (
                "Companion — Your starting deck contains only cards with mana value 4 or greater and land cards.",
                CompanionCondition::MinManaValue(4),
            ),
            (
                "Companion — Each permanent card in your starting deck has mana value 2 or less.",
                CompanionCondition::MaxPermanentManaValue(2),
            ),
            (
                "Companion — Each permanent card in your starting deck has an activated ability.",
                CompanionCondition::PermanentsHaveActivatedAbilities,
            ),
            (
                "Companion — Each nonland card in your starting deck shares a card type.",
                CompanionCondition::SharedCardType,
            ),
            (
                "Companion — No card in your starting deck has more than one of the same mana symbol in its mana cost.",
                CompanionCondition::NoRepeatedManaSymbols,
            ),
            (
                "Companion — Each nonland card in your starting deck has a different name.",
                CompanionCondition::Singleton,
            ),
            (
                "Companion — Your starting deck contains at least twenty cards more than the minimum deck size.",
                CompanionCondition::MinDeckSizeOver(20),
            ),
            (
                "Companion — Each creature card in your starting deck is a Cat, Elemental, Nightmare, Dinosaur, or Beast card. (If this card is your chosen companion, you may put it into your hand from outside the game for {3} as a sorcery.)",
                CompanionCondition::CreatureTypeRestriction(vec![
                    "Cat".to_owned(),
                    "Elemental".to_owned(),
                    "Nightmare".to_owned(),
                    "Dinosaur".to_owned(),
                    "Beast".to_owned(),
                ]),
            ),
        ];
        for (raw, expected) in cases {
            let text = raw.strip_prefix("Companion").unwrap();
            assert_eq!(parse_companion_condition(text), Some(expected), "{raw}");
        }
        for rejected in [
            " — Some future unrecognized deckbuilding rule.",
            " — Each nonland card in your starting deck has a different name and you lose the game.",
            " — Your starting deck contains only cards with even mana values and no lands.",
            " — — Each nonland card in your starting deck has a different name.",
        ] {
            assert_eq!(parse_companion_condition(rejected), None, "{rejected}");
        }
    }

    #[test]
    fn bare_parameterized_kind_keeps_name_lookup() {
        for (name, expected) in [
            ("absorb", Some(KeywordKind::Absorb)),
            ("affinity", None),
            ("afflict", Some(KeywordKind::Afflict)),
            ("afterlife", Some(KeywordKind::Afterlife)),
            ("amplify", None),
            ("annihilator", Some(KeywordKind::Annihilator)),
            ("awaken", None),
            ("backup", None),
            ("bestow", Some(KeywordKind::Bestow)),
            ("blitz", Some(KeywordKind::Blitz)),
            ("bloodthirst", None),
            ("bushido", Some(KeywordKind::Bushido)),
            ("buyback", None),
            ("casualty", None),
            ("champion", Some(KeywordKind::Champion)),
            ("cleave", Some(KeywordKind::Cleave)),
            ("commander ninjutsu", Some(KeywordKind::CommanderNinjutsu)),
            ("commanderninjutsu", Some(KeywordKind::CommanderNinjutsu)),
            ("companion", Some(KeywordKind::Companion)),
            ("craft", Some(KeywordKind::Craft)),
            ("crew", Some(KeywordKind::Crew)),
            ("cycling", Some(KeywordKind::Cycling)),
            ("dash", Some(KeywordKind::Dash)),
            ("devour", Some(KeywordKind::Devour)),
            ("disguise", Some(KeywordKind::Disguise)),
            ("disturb", Some(KeywordKind::Disturb)),
            ("dredge", Some(KeywordKind::Dredge)),
            ("echo", None),
            ("embalm", Some(KeywordKind::Embalm)),
            ("emerge", None),
            ("enchant", None),
            ("encore", None),
            ("entwine", None),
            ("equip", Some(KeywordKind::Equip)),
            ("escalate", Some(KeywordKind::Escalate)),
            ("escape", Some(KeywordKind::Escape)),
            ("etbcounter", Some(KeywordKind::EtbCounter)),
            ("eternalize", Some(KeywordKind::Eternalize)),
            ("evoke", None),
            ("fabricate", Some(KeywordKind::Fabricate)),
            ("fading", Some(KeywordKind::Fading)),
            ("firebending", Some(KeywordKind::Firebending)),
            ("flashback", Some(KeywordKind::Flashback)),
            ("foretell", Some(KeywordKind::Foretell)),
            ("fortify", None),
            ("freerunning", Some(KeywordKind::Freerunning)),
            ("frenzy", Some(KeywordKind::Frenzy)),
            ("graft", Some(KeywordKind::Graft)),
            ("harmonize", Some(KeywordKind::Harmonize)),
            ("hideaway", None),
            ("impending", None),
            ("kicker", Some(KeywordKind::Kicker)),
            ("landwalk", None),
            ("level up", None),
            ("levelup", None),
            ("madness", Some(KeywordKind::Madness)),
            ("mayhem", Some(KeywordKind::Mayhem)),
            ("megamorph", Some(KeywordKind::Megamorph)),
            ("miracle", Some(KeywordKind::Miracle)),
            ("mobilize", None),
            ("modular", Some(KeywordKind::Modular)),
            (
                "more than meets the eye",
                Some(KeywordKind::MoreThanMeetsTheEye),
            ),
            ("morph", None),
            ("mutate", Some(KeywordKind::Mutate)),
            ("ninjutsu", None),
            ("offspring", Some(KeywordKind::Offspring)),
            ("outlast", Some(KeywordKind::Outlast)),
            ("overload", None),
            ("partner", None),
            ("plot", Some(KeywordKind::Plot)),
            ("poisonous", None),
            ("protection", None),
            ("prototype", None),
            ("prowl", None),
            ("rampage", Some(KeywordKind::Rampage)),
            ("reconfigure", Some(KeywordKind::Reconfigure)),
            ("recover", Some(KeywordKind::Recover)),
            ("reinforce", None),
            ("renown", Some(KeywordKind::Renown)),
            ("replicate", None),
            ("saddle", None),
            ("scavenge", None),
            ("sneak", Some(KeywordKind::Sneak)),
            ("soulshift", None),
            ("specialize", Some(KeywordKind::Specialize)),
            ("spectacle", None),
            ("splice", Some(KeywordKind::Splice)),
            ("squad", None),
            ("surge", None),
            ("teamwork", None),
            ("toxic", None),
            ("transfigure", Some(KeywordKind::Transfigure)),
            ("transmute", Some(KeywordKind::Transmute)),
            ("tribute", Some(KeywordKind::Tribute)),
            ("typecycling", None),
            ("unearth", Some(KeywordKind::Unearth)),
            ("vanishing", Some(KeywordKind::Vanishing)),
            ("ward", Some(KeywordKind::Ward)),
            ("warp", Some(KeywordKind::Warp)),
            ("web-slinging", None),
            ("webslinging", None),
        ] {
            assert_eq!(Keyword::bare_parameterized_kind(name), expected, "{name}");
        }
    }

    #[test]
    fn keyword_mana_parameters_require_a_complete_cost() {
        type Case = (&'static str, fn(ManaCost) -> Keyword);
        let cases: &[Case] = &[
            ("kicker:", Keyword::Kicker),
            ("cycling:", |cost| Keyword::Cycling(CyclingCost::Mana(cost))),
            ("flashback:", |cost| {
                Keyword::Flashback(FlashbackCost::Mana(cost))
            }),
            ("ward:", |cost| Keyword::Ward(WardCost::Mana(cost))),
            ("equip:", Keyword::Equip),
            ("commanderninjutsu:", Keyword::CommanderNinjutsu),
            ("commander ninjutsu:", Keyword::CommanderNinjutsu),
            ("ninjutsu:", Keyword::Ninjutsu),
            ("reconfigure:", Keyword::Reconfigure),
            ("bestow:", |cost| Keyword::Bestow(BestowCost::Mana(cost))),
            ("embalm:", |cost| Keyword::Embalm(EmbalmCost::Mana(cost))),
            ("eternalize:", |cost| {
                Keyword::Eternalize(EternalizeCost::Mana(cost))
            }),
            ("unearth:", Keyword::Unearth),
            ("prowl:", Keyword::Prowl),
            ("morph:", |cost| Keyword::Morph(MorphCost::Mana(cost))),
            ("megamorph:", Keyword::Megamorph),
            ("mayhem:", Keyword::Mayhem),
            ("madness:", Keyword::Madness),
            ("miracle:", Keyword::Miracle),
            ("dash:", Keyword::Dash),
            ("emerge:", |cost| {
                Keyword::Emerge(EmergeCost::creature(cost))
            }),
            ("harmonize:", Keyword::Harmonize),
            ("escape:", |cost| Keyword::Escape(EscapeCost::Mana(cost))),
            ("evoke:", |cost| Keyword::Evoke(EvokeCost::Mana(cost))),
            ("foretell:", Keyword::Foretell),
            ("mutate:", Keyword::Mutate),
            ("disturb:", Keyword::Disturb),
            ("disguise:", |cost| {
                Keyword::Disguise(DisguiseCost::Mana(cost))
            }),
            ("blitz:", |cost| Keyword::Blitz(BlitzCost::Mana(cost))),
            ("overload:", Keyword::Overload),
            ("more than meets the eye:", Keyword::MoreThanMeetsTheEye),
            ("spectacle:", Keyword::Spectacle),
            ("freerunning:", Keyword::Freerunning),
            ("surge:", Keyword::Surge),
            ("encore:", Keyword::Encore),
            ("buyback:", |cost| Keyword::Buyback(BuybackCost::Mana(cost))),
            ("entwine:", |cost| Keyword::Entwine(EntwineCost::Mana(cost))),
            ("echo:", |cost| Keyword::Echo(EchoCost::Mana(cost))),
            ("outlast:", Keyword::Outlast),
            ("scavenge:", Keyword::Scavenge),
            ("reinforce:3 ", |cost| Keyword::Reinforce { count: 3, cost }),
            ("awaken:3 ", |cost| Keyword::Awaken { count: 3, cost }),
            ("fortify:", Keyword::Fortify),
            ("prototype:", |cost| Keyword::Prototype {
                cost,
                power: None,
                toughness: None,
            }),
            ("plot:", Keyword::Plot),
            ("craft:", |cost| Keyword::Craft {
                cost,
                materials: craft_materials_default(),
                count: CostObjectCount::exactly(1),
            }),
            ("offspring:", Keyword::Offspring),
            ("impending:3—", |cost| Keyword::Impending {
                cost,
                counters: 3,
            }),
            ("levelup:", Keyword::LevelUp),
            ("level up:", Keyword::LevelUp),
            ("specialize:", Keyword::Specialize),
            ("warp:", Keyword::Warp),
            ("sneak:", Keyword::Sneak),
            ("web-slinging:", Keyword::WebSlinging),
            ("webslinging:", Keyword::WebSlinging),
            ("squad:", Keyword::Squad),
            ("replicate:", |cost| {
                Keyword::Replicate(ReplicateCost::Mana(cost))
            }),
            ("typecycling:island:", |cost| Keyword::Typecycling {
                subtype: "Island".into(),
                cost,
            }),
            ("splice:onto arcane ", |cost| Keyword::Splice {
                subtype: "Arcane".into(),
                cost,
            }),
            ("transmute:", Keyword::Transmute),
            ("transfigure:", Keyword::Transfigure),
            ("escalate:", |cost| {
                Keyword::Escalate(AbilityCost::Mana { cost })
            }),
            ("recover:", Keyword::Recover),
            ("cleave:", Keyword::Cleave),
        ];
        let one_white = ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::White],
        };
        for &(prefix, expected) in cases {
            let parse = |cost| Keyword::from_str(&format!("{prefix}{cost}")).unwrap();
            assert_eq!(parse("{2}"), expected(ManaCost::generic(2)), "{prefix}");
            assert_eq!(parse("{1}{W}"), expected(one_white.clone()), "{prefix}");
            let compact = if prefix == "splice:onto arcane " {
                Keyword::Unknown(format!("{prefix}1W"))
            } else {
                expected(one_white.clone())
            };
            assert_eq!(parse("1W"), compact, "{prefix}");
            for cost in [
                "{2} tail",
                "prose",
                "{1}{W} tail",
                "{4294967296}",
                "{2}{oops}",
            ] {
                assert_eq!(parse(cost), Keyword::Unknown(format!("{prefix}{cost}")));
            }
        }
    }

    #[test]
    fn incomplete_compound_mana_keywords_are_unknown() {
        for text in [
            "Reinforce:3",
            "Reinforce:X",
            "Awaken:3—",
            "Impending:3—",
            "Typecycling:Island:",
        ] {
            assert_eq!(
                Keyword::from_str(text).unwrap(),
                Keyword::Unknown(text.to_owned())
            );
        }
    }

    // Synthetic shape: no printed companion uses the "an <subtype> card" form.
    // Kaheera, the Orphanguard ("... is a Cat, Elemental, Nightmare, Dinosaur,
    // or Beast card.") is the nearest printed witness; this pins the article.
    #[test]
    fn companion_creature_restriction_colon_form_accepts_an() {
        let keyword = "Companion:Each creature card in your starting deck is an Elf card.";
        assert_eq!(
            Keyword::from_str(keyword).unwrap(),
            Keyword::Companion(CompanionCondition::CreatureTypeRestriction(vec![
                "Elf".to_owned()
            ]))
        );
    }

    #[test]
    fn companion_creature_restriction_colon_form_rejects_malformed_conditions() {
        for tail in [
            "an Aura card.",
            "a Cat or Aura card.",
            "a Cat card while you control a land.",
            "a Cat card and all nonland cards share a card type.",
            "a",
        ] {
            let keyword = format!("Companion:Each creature card in your starting deck is {tail}");
            assert_eq!(
                keyword.parse::<Keyword>().unwrap(),
                Keyword::Unknown(keyword)
            );
        }
    }

    /// CR 702.16k + CR 608.2c: "protection from that player" names the player
    /// targeted by the enclosing ability, not a card type. The atomic-quality
    /// classifier emits the typed player reference the resolver fixes to the
    /// declared target; the neighbouring anaphors keep their own variants.
    #[test]
    fn parse_protection_target_player_anaphors() {
        assert_eq!(
            parse_protection_target("that player"),
            ProtectionTarget::FromPlayer(super::super::ability::ControllerRef::TargetPlayer),
        );
        assert_eq!(
            parse_protection_target("the chosen player"),
            ProtectionTarget::ChosenPlayer,
        );
        assert_eq!(
            parse_protection_target("each of your opponents"),
            ProtectionTarget::FromPlayer(super::super::ability::ControllerRef::Opponent),
        );
        assert_eq!(
            parse_protection_target("red"),
            ProtectionTarget::Color(ManaColor::Red),
        );
    }

    /// Card data exported before `EntwineCost` gained its `Mana`/`NonMana` wrapper
    /// stored Entwine as a bare `ManaCost`; it must still load as `Mana`.
    #[test]
    fn entwine_cost_reads_legacy_bare_mana_cost() {
        let tagged = EntwineCost::Mana(ManaCost::generic(2));
        let json = serde_json::to_value(&tagged).unwrap();
        assert_eq!(json["type"], "Mana");
        let legacy = serde_json::to_value(ManaCost::generic(2)).unwrap();
        assert_eq!(
            serde_json::from_value::<EntwineCost>(legacy).unwrap(),
            tagged
        );
        assert_eq!(serde_json::from_value::<EntwineCost>(json).unwrap(), tagged);
    }
    use crate::types::ability::Effect;

    // SHAPE: CR 702.5a + CR 205.3m: the single-leg adapter must retain the
    // creature head, canonical Wall exclusion and controller suffix together.
    #[test]
    fn enchant_negated_subtype_from_str_and_declines_shape() {
        for phrase in [
            "Enchant:non-Wall creature",
            "Enchant:non-Wall creature you control",
        ] {
            let Keyword::Enchant(TargetFilter::Typed(typed)) = Keyword::from_str(phrase).unwrap()
            else {
                panic!("expected typed Enchant");
            };
            assert_eq!(
                typed.type_filters,
                vec![
                    TypeFilter::Creature,
                    TypeFilter::Non(Box::new(TypeFilter::Subtype("Wall".into())))
                ]
            );
            assert_eq!(
                typed.controller,
                if phrase == "Enchant:non-Wall creature you control" {
                    Some(ControllerRef::You)
                } else {
                    None
                }
            );
        }
        for phrase in [
            "",
            "non-Aurora enchantment",
            "non- enchantment",
            "non-Aura",
            "non-Wall creature if you control an artifact",
            "Goblin",
        ] {
            assert!(
                parse_enchant_target(phrase).is_none(),
                "must decline: {phrase}"
            );
        }
    }

    /// CR 702.62a + CR 702.7a: the ordinary case — a keyword whose `kind()` names
    /// it and nothing else supports a kind-level presence test.
    #[test]
    fn kind_identifies_ability_accepts_one_to_one_keywords() {
        for keyword in [
            Keyword::Suspend {
                count: SuspendCount::Fixed(4),
                cost: crate::types::mana::ManaCost::generic(1),
            },
            Keyword::FirstStrike,
            Keyword::Flying,
            Keyword::Ward(WardCost::Mana(crate::types::mana::ManaCost::generic(2))),
            Keyword::Foretell(crate::types::mana::ManaCost::generic(2)),
        ] {
            assert!(
                keyword.kind_identifies_ability(),
                "{keyword:?} maps 1:1 onto {:?}",
                keyword.kind()
            );
        }
    }

    /// The catch-all bucket: ~60 unrelated keywords share `KeywordKind::Unknown`,
    /// so a kind-level presence test on any of them answers "does it have ANY
    /// Unknown-kind keyword" — TRUE for a creature with banding when the text
    /// asked about storm.
    #[test]
    fn kind_identifies_ability_rejects_the_unknown_bucket() {
        for keyword in [
            Keyword::Storm,
            Keyword::Banding,
            Keyword::Melee,
            Keyword::Mentor,
            Keyword::Toxic(1),
            Keyword::StartingIntensity(3),
            Keyword::Unknown("rapid fire".to_string()),
        ] {
            assert_eq!(keyword.kind(), KeywordKind::Unknown);
            assert!(
                !keyword.kind_identifies_ability(),
                "{keyword:?} shares the catch-all kind"
            );
        }
    }

    /// CR 702.11d + CR 702.14a + CR 702.16a + CR 702.29e + CR 702.124a: families
    /// whose PRINTED keyword name varies with the parameter. Each parameter value
    /// is its own keyword ability, and they all collapse into one kind —
    /// `KeywordKind::Hexproof` even absorbs plain hexproof.
    #[test]
    fn kind_identifies_ability_rejects_parameter_renamed_families() {
        assert_eq!(Keyword::Hexproof.kind(), KeywordKind::Hexproof);
        assert_eq!(
            Keyword::HexproofFrom(HexproofFilter::Color(crate::types::mana::ManaColor::Black))
                .kind(),
            KeywordKind::Hexproof,
        );
        for keyword in [
            Keyword::Hexproof,
            Keyword::HexproofFrom(HexproofFilter::Color(crate::types::mana::ManaColor::Black)),
            Keyword::Protection(ProtectionTarget::Color(crate::types::mana::ManaColor::Red)),
            Keyword::Landwalk("Island".to_string()),
            Keyword::Partner(PartnerType::Generic),
        ] {
            assert!(
                !keyword.kind_identifies_ability(),
                "{keyword:?} shares {:?} with a differently-named keyword ability",
                keyword.kind()
            );
        }
    }

    /// CR 702.143d + CR 702 (alt-cost family): `with_cost` maps each variant to
    /// its `Keyword::X(ManaCost)`, and `matches_keyword`/`from_name` round-trip.
    #[test]
    fn cost_bearing_keyword_kind_maps_family() {
        use crate::types::mana::ManaCost;
        let cost = ManaCost::generic(2);
        let cases = [
            (CostBearingKeywordKind::Foretell, "foretell"),
            (CostBearingKeywordKind::Madness, "madness"),
            (CostBearingKeywordKind::Disturb, "disturb"),
            (CostBearingKeywordKind::Mayhem, "mayhem"),
            (CostBearingKeywordKind::Dash, "dash"),
            (CostBearingKeywordKind::Unearth, "unearth"),
        ];
        for (kind, name) in cases {
            assert_eq!(CostBearingKeywordKind::from_name(name), Some(kind));
            let kw = kind.with_cost(cost.clone());
            // The constructed keyword is recognized by matches_keyword...
            assert!(kind.matches_keyword(&kw));
            // ...and NOT confused with a different family member.
            assert!(!CostBearingKeywordKind::Dash.matches_keyword(&Keyword::Foretell(cost.clone())));
        }
        assert_eq!(
            CostBearingKeywordKind::Foretell.with_cost(cost.clone()),
            Keyword::Foretell(cost)
        );
    }

    /// Back-compat: card-data.json serialized before the CR 702.82c quality axis
    /// encoded Devour as a bare number `{"Devour": 3}`. The custom Deserialize
    /// bare-number fallback must still load such states, defaulting to the CR
    /// 702.82a creature quality — otherwise every pre-existing saved game / cached
    /// card-data blob would drop the keyword on reload.
    #[test]
    fn devour_old_form_bare_number_json_still_loads() {
        let old: Keyword = serde_json::from_str(r#"{"Devour": 3}"#).unwrap();
        assert_eq!(
            old,
            Keyword::Devour {
                n: 3,
                quality: TypeFilter::Creature,
            }
        );
    }

    /// The new struct form round-trips through serde, and a non-creature quality
    /// (CR 702.82c) survives serialize→deserialize.
    #[test]
    fn devour_struct_form_round_trips_quality() {
        for quality in [
            TypeFilter::Creature,
            TypeFilter::Land,
            TypeFilter::Artifact,
            TypeFilter::Subtype("Food".to_string()),
        ] {
            let kw = Keyword::Devour {
                n: 3,
                quality: quality.clone(),
            };
            let json = serde_json::to_string(&kw).unwrap();
            let back: Keyword = serde_json::from_str(&json).unwrap();
            assert_eq!(
                back, kw,
                "Devour quality must round-trip: {quality:?} via {json}"
            );
        }
    }

    #[test]
    fn parse_simple_keywords() {
        assert_eq!(Keyword::from_str("Flying").unwrap(), Keyword::Flying);
        assert_eq!(Keyword::from_str("flying").unwrap(), Keyword::Flying);
        assert_eq!(Keyword::from_str("FLYING").unwrap(), Keyword::Flying);
        assert_eq!(Keyword::from_str("Haste").unwrap(), Keyword::Haste);
        assert_eq!(
            Keyword::from_str("Deathtouch").unwrap(),
            Keyword::Deathtouch
        );
        assert_eq!(
            Keyword::from_str("Indestructible").unwrap(),
            Keyword::Indestructible
        );
        assert_eq!(Keyword::from_str("Hexproof").unwrap(), Keyword::Hexproof);
        assert_eq!(Keyword::from_str("Shroud").unwrap(), Keyword::Shroud);
        assert_eq!(Keyword::from_str("Flash").unwrap(), Keyword::Flash);
    }

    #[test]
    fn parse_multi_word_keywords() {
        assert_eq!(
            Keyword::from_str("First Strike").unwrap(),
            Keyword::FirstStrike
        );
        assert_eq!(
            Keyword::from_str("first strike").unwrap(),
            Keyword::FirstStrike
        );
        assert_eq!(
            Keyword::from_str("Double Strike").unwrap(),
            Keyword::DoubleStrike
        );
        assert_eq!(
            Keyword::from_str("Living Weapon").unwrap(),
            Keyword::LivingWeapon
        );
        assert_eq!(Keyword::from_str("Job Select").unwrap(), Keyword::JobSelect);
        assert_eq!(
            Keyword::from_str("For Mirrodin!").unwrap(),
            Keyword::ForMirrodin
        );
        assert_eq!(
            Keyword::from_str("Totem Armor").unwrap(),
            Keyword::TotemArmor
        );
        assert_eq!(
            Keyword::from_str("Split Second").unwrap(),
            Keyword::SplitSecond
        );
        assert_eq!(Keyword::from_str("Battle Cry").unwrap(), Keyword::Battlecry);
        assert_eq!(Keyword::from_str("Aftermath").unwrap(), Keyword::Aftermath);
    }

    #[test]
    fn unit_keywords_survive_serde_round_trip() {
        // `Serialize` emits the bare variant name; the custom `Deserialize`
        // routes plain strings through `FromStr`. Every unit keyword must
        // round-trip back to itself rather than degrading to `Unknown`.
        // ForMirrodin regressed here: its variant name "ForMirrodin" lacks the
        // "!" that the Oracle-spelling `FromStr` arm required.
        for kw in [
            Keyword::Flying,
            Keyword::LivingWeapon,
            Keyword::JobSelect,
            Keyword::TotemArmor,
            Keyword::ForMirrodin,
        ] {
            let value = serde_json::to_value(&kw).unwrap();
            let back: Keyword = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(back, kw, "round-trip failed for {value:?}");
        }
    }

    /// CR 702.183a: Tiered is a unit keyword — `FromStr` accepts both the
    /// lowercase MTGJSON spelling and the PascalCase Oracle spelling, and serde
    /// round-trips it through the bare-string and externally-tagged shapes
    /// (the latter pinned via `keyword_from_tagged`).
    #[test]
    fn tiered_from_str_and_serde_shapes() {
        assert_eq!(Keyword::from_str("Tiered").unwrap(), Keyword::Tiered);
        assert_eq!(Keyword::from_str("tiered").unwrap(), Keyword::Tiered);
        assert_eq!(
            serde_json::to_value(Keyword::Tiered).unwrap(),
            serde_json::json!("Tiered")
        );
        assert_eq!(
            serde_json::from_value::<Keyword>(serde_json::json!("Tiered")).unwrap(),
            Keyword::Tiered
        );
        assert_eq!(
            serde_json::from_value::<Keyword>(serde_json::json!({ "Tiered": null })).unwrap(),
            Keyword::Tiered
        );
    }

    #[test]
    fn display_landwalk_uses_oracle_spelling_for_subtypes_and_card_types() {
        assert_eq!(
            Keyword::Landwalk("Island".to_string()).to_string(),
            "Islandwalk"
        );
        assert_eq!(
            Keyword::Landwalk("Snow".to_string()).to_string(),
            "Snow Landwalk"
        );
        assert_eq!(
            Keyword::Landwalk("Artifact".to_string()).to_string(),
            "Artifact Landwalk"
        );
    }

    #[test]
    fn display_bands_with_other_uses_oracle_spelling() {
        assert_eq!(
            Keyword::BandsWithOther("Wolf".to_string()).to_string(),
            "Bands with other Wolf"
        );
    }

    #[test]
    fn parse_parameterized_keywords_as_mana_cost() {
        // Cost-bearing keywords now parse to ManaCost
        let kicker = Keyword::from_str("Kicker:1G").unwrap();
        assert!(matches!(kicker, Keyword::Kicker(ManaCost::Cost { .. })));
        if let Keyword::Kicker(ManaCost::Cost { generic, shards }) = &kicker {
            assert_eq!(*generic, 1);
            assert_eq!(shards.len(), 1); // G
        }

        let cycling = Keyword::from_str("Cycling:2").unwrap();
        assert!(matches!(
            cycling,
            Keyword::Cycling(CyclingCost::Mana(ManaCost::Cost { .. }))
        ));
        if let Keyword::Cycling(CyclingCost::Mana(ManaCost::Cost { generic, .. })) = &cycling {
            assert_eq!(*generic, 2);
        }

        let flashback = Keyword::from_str("Flashback:3BB").unwrap();
        assert!(matches!(
            flashback,
            Keyword::Flashback(FlashbackCost::Mana(ManaCost::Cost { .. }))
        ));
        if let Keyword::Flashback(FlashbackCost::Mana(ManaCost::Cost { generic, shards })) =
            &flashback
        {
            assert_eq!(*generic, 3);
            assert_eq!(shards.len(), 2); // BB
        }

        // CR 702.187b: Mayhem carries a plain mana cost.
        let mayhem = Keyword::from_str("Mayhem:1R").unwrap();
        assert!(matches!(mayhem, Keyword::Mayhem(ManaCost::Cost { .. })));
        if let Keyword::Mayhem(ManaCost::Cost { generic, shards }) = &mayhem {
            assert_eq!(*generic, 1);
            assert_eq!(shards.len(), 1); // R
        }

        let ward = Keyword::from_str("Ward:2").unwrap();
        assert!(matches!(
            ward,
            Keyword::Ward(WardCost::Mana(ManaCost::Cost { .. }))
        ));

        let equip = Keyword::from_str("Equip:3").unwrap();
        assert!(matches!(equip, Keyword::Equip(ManaCost::Cost { .. })));
    }

    /// CR 702.41a + CR 205.3: an unknown subtype whose first letter is not ASCII is capitalized by
    /// character, not by byte.
    #[test]
    fn parse_affinity_for_a_subtype_with_a_non_ascii_initial() {
        let Keyword::Affinity(filter) = Keyword::from_str("Affinity for éclats").unwrap() else {
            panic!("expected Affinity keyword");
        };
        assert_eq!(
            filter.type_filters,
            vec![TypeFilter::Subtype("Éclat".to_string())]
        );
    }

    #[test]
    fn parse_affinity_for_arbitrary_subtype_without_land_constraint() {
        let daleks = Keyword::from_str("Affinity for Daleks").unwrap();
        let Keyword::Affinity(dalek_filter) = daleks else {
            panic!("expected Affinity keyword");
        };
        assert_eq!(
            dalek_filter.type_filters,
            vec![TypeFilter::Subtype("Dalek".to_string())],
            "CR 702.41a: arbitrary subtype affinity must not add a false Land constraint"
        );

        let islands = Keyword::from_str("Affinity for Islands").unwrap();
        let Keyword::Affinity(island_filter) = islands else {
            panic!("expected Affinity keyword");
        };
        assert_eq!(
            island_filter.type_filters,
            vec![TypeFilter::Subtype("Island".to_string())],
            "land subtype affinity still matches by subtype without requiring an explicit Land conjunct"
        );

        for (input, expected) in [
            ("Affinity for Elves", "Elf"),
            ("Affinity:for Allies", "Ally"),
            ("Affinity:for Fungus", "Fungus"),
            ("Affinity for Locus", "Locus"),
            ("Affinity:for Plains", "Plains"),
            ("Affinity for Sphinxes", "Sphinx"),
        ] {
            let Keyword::Affinity(filter) = Keyword::from_str(input).unwrap() else {
                panic!("expected Affinity keyword for {input}");
            };
            assert_eq!(
                filter.type_filters,
                vec![TypeFilter::Subtype(expected.to_string())],
                "Affinity subtype must use the canonical rules name: {input}"
            );
        }
    }

    #[test]
    fn parse_affinity_for_card_type_and_type_combination() {
        // CR 205.2: Tomik, Wielder of Law — "affinity for planeswalkers" is a card
        // TYPE, not a subtype. (Regression: previously parsed as Subtype("Planeswalker").)
        let Keyword::Affinity(pw) = Keyword::from_str("Affinity for planeswalkers").unwrap() else {
            panic!("expected Affinity keyword");
        };
        assert_eq!(
            pw.type_filters,
            vec![TypeFilter::Planeswalker],
            "affinity for planeswalkers is the Planeswalker card type"
        );

        // CR 205: Urza, Chief Artificer — "affinity for artifact creatures" is a
        // type COMBINATION (conjunction), not the bogus Subtype("Artifact creature").
        let Keyword::Affinity(ac) = Keyword::from_str("Affinity for artifact creatures").unwrap()
        else {
            panic!("expected Affinity keyword");
        };
        assert_eq!(
            ac.type_filters,
            vec![TypeFilter::Artifact, TypeFilter::Creature],
            "affinity for artifact creatures is Artifact AND Creature"
        );

        // Regression guard: a genuine subtype still falls through to Subtype, not a
        // type conjunction (only words that are ALL card types build a conjunction).
        let Keyword::Affinity(citizens) = Keyword::from_str("Affinity for Citizens").unwrap()
        else {
            panic!("expected Affinity keyword");
        };
        assert_eq!(
            citizens.type_filters,
            vec![TypeFilter::Subtype("Citizen".to_string())],
            "a non-type word remains a subtype"
        );
    }

    #[test]
    fn parse_numeric_keywords_unchanged() {
        assert_eq!(
            Keyword::from_str("Crew:3").unwrap(),
            Keyword::Crew {
                power: 3,
                once_per_turn: None
            }
        );
        assert_eq!(Keyword::from_str("Rampage:2").unwrap(), Keyword::Rampage(2));
    }

    #[test]
    fn parse_frenzy_colon_and_bare() {
        // CR 702.68a: colon-form carries N.
        assert_eq!(Keyword::from_str("Frenzy:2").unwrap(), Keyword::Frenzy(2));
        // CR 702.68a: bare MTGJSON keyword-list form defaults to Frenzy(1),
        // mirroring the bare `afflict` arm — must NOT fall to Unknown.
        assert_eq!(Keyword::from_str("frenzy").unwrap(), Keyword::Frenzy(1));
        assert_eq!(Keyword::from_str("Frenzy").unwrap(), Keyword::Frenzy(1));
    }

    #[test]
    fn parse_bloodthirst_fixed_and_x() {
        assert_eq!(
            Keyword::from_str("Bloodthirst:3").unwrap(),
            Keyword::Bloodthirst(BloodthirstValue::Fixed(3))
        );
        assert_eq!(
            Keyword::from_str("Bloodthirst:X").unwrap(),
            Keyword::Bloodthirst(BloodthirstValue::X)
        );
        assert_eq!(
            Keyword::from_str("Bloodthirst").unwrap(),
            Keyword::Bloodthirst(BloodthirstValue::Fixed(1))
        );
    }

    #[test]
    fn bloodthirst_serialization_accepts_legacy_fixed_and_x() {
        let legacy_fixed: Keyword = serde_json::from_value(serde_json::json!({
            "Bloodthirst": 2
        }))
        .unwrap();
        assert_eq!(
            legacy_fixed,
            Keyword::Bloodthirst(BloodthirstValue::Fixed(2))
        );

        let legacy_x: Keyword = serde_json::from_value(serde_json::json!({
            "Bloodthirst": "X"
        }))
        .unwrap();
        assert_eq!(legacy_x, Keyword::Bloodthirst(BloodthirstValue::X));

        let json = serde_json::to_value(Keyword::Bloodthirst(BloodthirstValue::X)).unwrap();
        let round_trip: Keyword = serde_json::from_value(json).unwrap();
        assert_eq!(round_trip, Keyword::Bloodthirst(BloodthirstValue::X));
    }

    #[test]
    fn parse_keyword_afflict_n() {
        // CR 702.130a: "Afflict N" — parameterized keyword
        assert_eq!(Keyword::from_str("Afflict:3").unwrap(), Keyword::Afflict(3));
        assert_eq!(Keyword::from_str("Afflict:1").unwrap(), Keyword::Afflict(1));
        // Bare "afflict" without param defaults to 1
        assert_eq!(Keyword::from_str("afflict").unwrap(), Keyword::Afflict(1));
    }

    #[test]
    fn parse_protection_variants() {
        assert_eq!(
            Keyword::from_str("Protection:Red").unwrap(),
            Keyword::Protection(ProtectionTarget::Color(ManaColor::Red))
        );
        assert_eq!(
            Keyword::from_str("Protection:colorless").unwrap(),
            Keyword::Protection(ProtectionTarget::Quality("colorless".to_string()))
        );
        assert_eq!(
            Keyword::from_str("Protection:from everything").unwrap(),
            Keyword::Protection(ProtectionTarget::Quality("from everything".to_string()))
        );
        // CR 702.16j: atomic "everything" quality → typed Everything variant
        assert_eq!(
            Keyword::from_str("Protection:everything").unwrap(),
            Keyword::Protection(ProtectionTarget::Everything)
        );
        assert_eq!(
            Keyword::from_str("Protection:Artifacts").unwrap(),
            Keyword::Protection(ProtectionTarget::CardType("artifacts".to_string()))
        );
        assert_eq!(
            Keyword::from_str("Protection:multicolored").unwrap(),
            Keyword::Protection(ProtectionTarget::Multicolored)
        );
        // CR 702.16: "the chosen color" resolves at runtime
        assert_eq!(
            Keyword::from_str("Protection:the chosen color").unwrap(),
            Keyword::Protection(ProtectionTarget::ChosenColor)
        );
        assert_eq!(
            Keyword::from_str("Protection:chosen color").unwrap(),
            Keyword::Protection(ProtectionTarget::ChosenColor)
        );
    }

    /// CR 702.16a + CR 105.2a: "protection from monocolored" (Guardian of the
    /// Guildpact, Providence of Night) is a color-count quality routed to the
    /// runtime `source_matches_quality` arm (`source.color.len() == 1`), NOT a
    /// card type. Misrouting to `CardType("monocolored")` is inert because
    /// `source_matches_card_type` only matches core types + subtypes, so the
    /// grant would do nothing. This test fails if the fix is reverted.
    #[test]
    fn parse_protection_target_monocolored_is_quality_not_card_type() {
        // Fix-discriminating: monocolored must be a Quality, never a CardType.
        assert_eq!(
            parse_protection_target("monocolored"),
            ProtectionTarget::Quality("monocolored".to_string())
        );
        assert_ne!(
            parse_protection_target("monocolored"),
            ProtectionTarget::CardType("monocolored".to_string())
        );
        // End-to-end through Keyword::from_str (the parser dispatch path).
        assert_eq!(
            Keyword::from_str("Protection:monocolored").unwrap(),
            Keyword::Protection(ProtectionTarget::Quality("monocolored".to_string()))
        );
        // No-regression: multicolored keeps its dedicated typed variant.
        assert_eq!(
            parse_protection_target("multicolored"),
            ProtectionTarget::Multicolored
        );
        // No-regression: colors and chosen-color/card-type arms are unchanged.
        assert_eq!(
            parse_protection_target("red"),
            ProtectionTarget::Color(ManaColor::Red)
        );
        assert_eq!(
            parse_protection_target("the chosen color"),
            ProtectionTarget::ChosenColor
        );
        assert_eq!(
            parse_protection_target("artifacts"),
            ProtectionTarget::CardType("artifacts".to_string())
        );
    }

    /// CR 702.16a + CR 105.2c: "protection from colorless" is a color-quality
    /// predicate (zero colors), NOT a card type. The runtime reads it through
    /// `source_matches_quality` the same way as monocolored/multicolored.
    #[test]
    fn parse_protection_target_colorless_is_quality_not_card_type() {
        assert_eq!(
            parse_protection_target("colorless"),
            ProtectionTarget::Quality("colorless".to_string())
        );
        assert_ne!(
            parse_protection_target("colorless"),
            ProtectionTarget::CardType("colorless".to_string())
        );
        assert_eq!(
            Keyword::from_str("Protection:colorless").unwrap(),
            Keyword::Protection(ProtectionTarget::Quality("colorless".to_string()))
        );
        assert_eq!(
            parse_hexproof_filter("colorless"),
            HexproofFilter::Quality("colorless".to_string())
        );
        assert_eq!(
            Keyword::from_str("hexproof from colorless").unwrap(),
            Keyword::HexproofFrom(HexproofFilter::Quality("colorless".to_string()))
        );
    }

    /// CR 702.16 + CR 105.4: "the color of your choice" / "color of your choice"
    /// (the as-resolved phrasing on Mother of Runes, Aven Liberator, Blessed
    /// Breath, …) parse to the runtime-resolved `ChosenColor` variant — NOT a
    /// literal `CardType("the color of your choice")` that matches no source.
    /// Issue #4371. The same alias is mirrored on `parse_hexproof_filter` for
    /// "gains hexproof from the color of your choice".
    #[test]
    fn parse_protection_target_color_of_your_choice_is_chosen_color() {
        assert_eq!(
            parse_protection_target("the color of your choice"),
            ProtectionTarget::ChosenColor
        );
        assert_eq!(
            parse_protection_target("color of your choice"),
            ProtectionTarget::ChosenColor
        );
        // Mirror on the hexproof classifier (CR 702.11d).
        assert_eq!(
            parse_hexproof_filter("the color of your choice"),
            HexproofFilter::ChosenColor
        );
        assert_eq!(
            parse_hexproof_filter("color of your choice"),
            HexproofFilter::ChosenColor
        );
    }

    /// CR 701.54b: "protection from Ring-bearers" (Lord of the Nazgûl) names
    /// the Ring-bearer designation, not a creature type that never matches.
    #[test]
    fn parse_protection_target_ring_bearers_is_the_designation() {
        assert_eq!(
            parse_protection_target("Ring-bearers"),
            ProtectionTarget::RingBearers
        );
    }

    /// CR 702.16i + CR 608.2c: "each of that creature's colors" (Éowyn,
    /// Fearless Knight) and "each of that permanent's colors" (Samite Elder)
    /// are the colors of the parent's referent. "That spell" (Opal Titan) and
    /// "its" (Earnest Fellowship) name other referents and stay untyped.
    #[test]
    fn parse_protection_target_referent_colors() {
        let referent =
            ProtectionTarget::EachColor(ProtectionColorSet::ColorsOf(TargetFilter::ParentTarget));
        for quality in [
            "each of that creature's colors",
            "each of that permanent's colors",
            "each of that creature's colors.",
        ] {
            assert_eq!(parse_protection_target(quality), referent, "{quality}");
        }
        for quality in ["each of that spell's colors", "each of its colors"] {
            assert!(
                matches!(
                    parse_protection_target(quality),
                    ProtectionTarget::CardType(_)
                ),
                "{quality}"
            );
        }
    }

    /// CR 702.16 + CR 205.2: "the chosen card type" / "chosen card
    /// type" parse to the runtime-resolved `ChosenCardType` variant. Plus the
    /// Blocker-C regression: the `Quality`/`CardType` fallthrough arms must
    /// lowercase their stored string — `source_matches_card_type` only matches
    /// lowercase, so a capitalized stored quality would silently fail to match.
    #[test]
    fn parse_protection_target_chosen_card_type_and_lowercasing() {
        assert_eq!(
            parse_protection_target("the chosen card type"),
            ProtectionTarget::ChosenCardType
        );
        assert_eq!(
            parse_protection_target("chosen card type"),
            ProtectionTarget::ChosenCardType
        );
        // Blocker-C: capitalized input must store lowercase.
        assert_eq!(
            Keyword::from_str("Protection:Artifacts").unwrap(),
            Keyword::Protection(ProtectionTarget::CardType("artifacts".to_string()))
        );
        assert_eq!(
            parse_protection_target("from artifacts"),
            ProtectionTarget::Quality("from artifacts".to_string())
        );
    }

    #[test]
    fn parse_protection_target_chosen_card_name() {
        assert_eq!(
            parse_protection_target("the chosen card name"),
            ProtectionTarget::ChosenCardName
        );
        assert_eq!(
            parse_protection_target("chosen card name"),
            ProtectionTarget::ChosenCardName
        );
        assert_eq!(
            parse_protection_target("the chosen name"),
            ProtectionTarget::ChosenCardName
        );
        assert_eq!(
            parse_protection_target("chosen name"),
            ProtectionTarget::ChosenCardName
        );
        assert_eq!(
            Keyword::from_str("Protection:the chosen card name").unwrap(),
            Keyword::Protection(ProtectionTarget::ChosenCardName)
        );
    }

    #[test]
    fn parse_protection_target_chosen_player() {
        assert_eq!(
            parse_protection_target("the chosen player"),
            ProtectionTarget::ChosenPlayer
        );
        assert_eq!(
            parse_protection_target("chosen player"),
            ProtectionTarget::ChosenPlayer
        );
        assert_eq!(
            Keyword::from_str("Protection:the chosen player").unwrap(),
            Keyword::Protection(ProtectionTarget::ChosenPlayer)
        );
    }

    /// CR 702.16a + CR 202.3: "mana value N or less/greater" parses to
    /// `ProtectionTarget::Filter` with a `Cmc` property.
    #[test]
    fn parse_protection_target_mana_value_filter() {
        // "mana value 3 or less" → Filter(Cmc { LE, Fixed(3) })
        let pt = parse_protection_target("mana value 3 or less");
        assert_eq!(
            pt,
            ProtectionTarget::Filter(TargetFilter::Typed(TypedFilter::default().properties(
                vec![FilterProp::Cmc {
                    comparator: Comparator::LE,
                    value: QuantityExpr::Fixed { value: 3 },
                }]
            )))
        );

        // "mana value 3 or greater" → Filter(Cmc { GE, Fixed(3) })
        let pt = parse_protection_target("mana value 3 or greater");
        assert_eq!(
            pt,
            ProtectionTarget::Filter(TargetFilter::Typed(TypedFilter::default().properties(
                vec![FilterProp::Cmc {
                    comparator: Comparator::GE,
                    value: QuantityExpr::Fixed { value: 3 },
                }]
            )))
        );

        // Roundtrip via Keyword::from_str (MTGJSON colon form)
        let kw = Keyword::from_str("Protection:mana value 3 or less").unwrap();
        match kw {
            Keyword::Protection(ProtectionTarget::Filter(TargetFilter::Typed(tf))) => {
                assert_eq!(tf.properties.len(), 1);
                assert!(
                    matches!(
                        &tf.properties[0],
                        FilterProp::Cmc {
                            comparator: Comparator::LE,
                            value: QuantityExpr::Fixed { value: 3 },
                        }
                    ),
                    "Expected Cmc {{ LE, Fixed(3) }}, got {:?}",
                    tf.properties[0]
                );
            }
            other => panic!("Expected Protection(Filter(Typed(...))), got {other:?}"),
        }
    }

    #[test]
    fn parse_protection_target_mana_value_filter_rejects_trailing_text() {
        assert_eq!(
            parse_protection_target("mana value 3 or less from sources"),
            ProtectionTarget::CardType("mana value 3 or less from sources".to_string())
        );
    }

    /// CR 616.1 (Matt R10-F1): the rid codec is lossless on every variant
    /// (fingerprints ride whole) and fails contained on foreign input, so
    /// virtual-candidate rids survive pause records without a state lookup.
    #[test]
    fn matched_protection_quality_rid_codec_round_trips() {
        for quality in [
            MatchedProtectionQuality::Color(ManaColor::Red),
            MatchedProtectionQuality::Color(ManaColor::Green),
            MatchedProtectionQuality::CardType(CoreType::Artifact),
            MatchedProtectionQuality::CardType(CoreType::Conspiracy),
            MatchedProtectionQuality::CardType(CoreType::Vanguard),
            MatchedProtectionQuality::CardSubtype(0),
            MatchedProtectionQuality::CardSubtype(u64::MAX),
            MatchedProtectionQuality::Colorlessness(ProtectionColorlessness::Multicolored),
            MatchedProtectionQuality::Multicolored,
            MatchedProtectionQuality::Player(PlayerId(0)),
            MatchedProtectionQuality::Player(PlayerId(7)),
            MatchedProtectionQuality::Everything,
            MatchedProtectionQuality::Filter(1),
            MatchedProtectionQuality::Filter(u64::MAX),
            MatchedProtectionQuality::FromPlayer(ProtectionPlayerScope::Opponent),
            MatchedProtectionQuality::FromPlayer(ProtectionPlayerScope::You),
            MatchedProtectionQuality::ChosenName(0),
            MatchedProtectionQuality::ChosenName(u64::MAX),
            MatchedProtectionQuality::RingBearers,
        ] {
            let (discriminant, minor) = quality.replacement_rid_parts();
            assert_eq!(
                MatchedProtectionQuality::from_replacement_parts(discriminant, minor),
                Some(quality),
                "rid codec must round-trip {quality:?}"
            );
        }
        assert_eq!(
            MatchedProtectionQuality::from_replacement_parts(11, 0),
            None
        );
        assert_eq!(
            MatchedProtectionQuality::from_replacement_parts(10, 1),
            None
        );
        assert_eq!(MatchedProtectionQuality::from_replacement_parts(0, 5), None);
        assert_eq!(
            MatchedProtectionQuality::from_replacement_parts(1, 18),
            None
        );
        assert_eq!(MatchedProtectionQuality::from_replacement_parts(4, 1), None);
        assert_eq!(
            MatchedProtectionQuality::from_replacement_parts(5, 256),
            None
        );
        assert_eq!(MatchedProtectionQuality::from_replacement_parts(8, 2), None);
    }

    /// CR 702.16i + CR 903.4: "each color that's not in your commander's color
    /// identity" is a dynamic color set, not an untyped card-type string.
    #[test]
    fn parse_protection_target_each_color_outside_commander_identity() {
        let expected =
            ProtectionTarget::EachColor(ProtectionColorSet::OutsideCommanderColorIdentity);
        for phrase in [
            "each color that's not in your commander's color identity",
            "each color that is not in your commander's color identity",
            "each color not in your commander's color identity",
            "Each color that's not in your commander's color identity",
            // The keyword quality splitter can preserve a trailing sentence period.
            "each color that's not in your commander's color identity.",
        ] {
            assert_eq!(parse_protection_target(phrase), expected, "{phrase}");
        }

        // Roundtrip via Keyword::from_str (MTGJSON colon form) and the serde wire form.
        let kw = Keyword::from_str(
            "Protection:each color that's not in your commander's color identity",
        )
        .unwrap();
        assert_eq!(kw, Keyword::Protection(expected));
        assert_eq!(
            serde_json::to_value(ProtectionTarget::EachColor(
                ProtectionColorSet::OutsideCommanderColorIdentity
            ))
            .unwrap(),
            serde_json::json!({"EachColor": "OutsideCommanderColorIdentity"})
        );
    }

    #[test]
    fn parse_protection_target_among_controlled_permanents_and_serde() {
        let expected = ProtectionTarget::EachColor(ProtectionColorSet::AmongPermanentsYouControl);
        for phrase in [
            "each color among permanents you control",
            "Each color among permanents you control.",
        ] {
            assert_eq!(parse_protection_target(phrase), expected);
        }
        assert_eq!(
            Keyword::from_str("Protection:each color among permanents you control").unwrap(),
            Keyword::Protection(expected.clone())
        );
        for (quality, wire) in [
            (
                expected,
                serde_json::json!({"EachColor": "AmongPermanentsYouControl"}),
            ),
            (
                ProtectionTarget::EachColor(ProtectionColorSet::OutsideCommanderColorIdentity),
                serde_json::json!({"EachColor": "OutsideCommanderColorIdentity"}),
            ),
        ] {
            assert_eq!(serde_json::to_value(&quality).unwrap(), wire);
            assert_eq!(
                serde_json::from_value::<ProtectionTarget>(wire).unwrap(),
                quality
            );
        }
        assert!(serde_json::from_value::<ProtectionTarget>(
            serde_json::json!({"EachColor": "UnknownSet"})
        )
        .is_err());
        for phrase in [
            "each color among permanents you control while attacking",
            "each color among creatures you control",
            "each color among permanents your opponents control",
        ] {
            assert_eq!(
                parse_protection_target(phrase),
                ProtectionTarget::CardType(phrase.into())
            );
        }
    }

    /// Hostile siblings of the color-set phrase stay untyped card-type strings.
    #[test]
    fn parse_protection_target_each_color_siblings_stay_card_type() {
        for phrase in [
            "each color that's in your commander's color identity",
            "each color that's not in your commander's color identity and from artifacts",
            "each color with the most votes",
        ] {
            assert_eq!(
                parse_protection_target(phrase),
                ProtectionTarget::CardType(phrase.to_string()),
                "{phrase}"
            );
        }
    }

    #[test]
    fn parse_partner_variants() {
        assert_eq!(
            Keyword::from_str("Partner").unwrap(),
            Keyword::Partner(PartnerType::Generic)
        );
        assert_eq!(
            Keyword::from_str("Partner:Brallin, Skyshark Rider").unwrap(),
            Keyword::Partner(PartnerType::With("Brallin, Skyshark Rider".to_string()))
        );
        // CR 702.124: Partner variant keywords via FromStr
        assert_eq!(
            Keyword::from_str("Choose a background").unwrap(),
            Keyword::Partner(PartnerType::ChooseABackground)
        );
        assert_eq!(
            Keyword::from_str("Doctor's companion").unwrap(),
            Keyword::Partner(PartnerType::DoctorsCompanion)
        );
        assert_eq!(
            Keyword::from_str("Friends forever").unwrap(),
            Keyword::Partner(PartnerType::FriendsForever)
        );
        assert_eq!(
            Keyword::from_str("Character select").unwrap(),
            Keyword::Partner(PartnerType::CharacterSelect)
        );
    }

    #[test]
    fn partner_type_round_trip_serialization() {
        // Verify round-trip through keyword_from_tagged for each PartnerType variant
        let variants = vec![
            Keyword::Partner(PartnerType::Generic),
            Keyword::Partner(PartnerType::With("Shabraz, the Skyshark".to_string())),
            Keyword::Partner(PartnerType::FriendsForever),
            Keyword::Partner(PartnerType::CharacterSelect),
            Keyword::Partner(PartnerType::DoctorsCompanion),
            Keyword::Partner(PartnerType::ChooseABackground),
        ];
        for kw in variants {
            let json = serde_json::to_value(&kw).unwrap();
            let deserialized: Keyword = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(kw, deserialized, "round-trip failed for {json}");
        }
    }

    /// CR 702.5a: Entangling Vines — "Enchant tapped creature" keeps the tapped
    /// status on the creature leg; "untapped" is the symmetric adjective.
    #[test]
    fn parse_enchant_tapped_and_untapped_creature() {
        for (phrase, prop) in [
            ("Enchant:tapped creature", FilterProp::Tapped),
            ("Enchant:untapped creature", FilterProp::Untapped),
        ] {
            let Keyword::Enchant(TargetFilter::Typed(tf)) = Keyword::from_str(phrase).unwrap()
            else {
                panic!("expected typed Enchant for {phrase}");
            };
            assert_eq!(tf.type_filters, vec![TypeFilter::Creature]);
            assert_eq!(tf.properties, vec![prop], "{phrase}");
        }
    }

    #[test]
    fn parse_enchant_as_target_filter() {
        let enchant = Keyword::from_str("Enchant:creature").unwrap();
        assert!(matches!(
            enchant,
            Keyword::Enchant(TargetFilter::Typed(TypedFilter { .. }))
        ));
        if let Keyword::Enchant(TargetFilter::Typed(ref tf)) = enchant {
            assert!(matches!(
                tf.get_primary_type(),
                Some(super::super::ability::TypeFilter::Creature)
            ));
        }
    }

    /// CR 303.4 + CR 702.5a: Daybreak Coronet — "Enchant creature with another
    /// Aura attached to it" narrows the legal host set to creatures that already
    /// carry another Aura. The qualifier folds onto the typed filter as
    /// `FilterProp::HasAttachment { Aura, exclude_source: Exclude }` so SBA
    /// legality cannot let Daybreak Coronet count itself after it resolves.
    #[test]
    fn parse_enchant_creature_with_another_aura_attached() {
        use super::super::ability::{AttachmentKind, TypeFilter};
        let enchant =
            Keyword::from_str("Enchant:creature with another aura attached to it").unwrap();
        let Keyword::Enchant(TargetFilter::Typed(tf)) = enchant else {
            panic!("expected Typed; got {enchant:?}")
        };
        assert_eq!(tf.type_filters, vec![TypeFilter::Creature]);
        assert!(
            tf.properties.contains(&FilterProp::HasAttachment {
                kind: AttachmentKind::Aura,
                controller: None,
                exclude_source: crate::types::ability::SourceExclusion::Exclude,
            }),
            "expected FilterProp::HasAttachment {{ Aura, exclude_source }}; got {:?}",
            tf.properties
        );
    }

    /// Regression guard: a plain "Enchant creature" must NOT acquire an
    /// attachment predicate — only the explicit qualifier adds `HasAttachment`.
    /// CR 702.5a + CR 702.9: Trapped in the Tower / Roots — "Enchant creature
    /// without flying" must lower to `WithoutKeyword(Flying)` on the Aura target.
    #[test]
    fn parse_enchant_creature_without_flying() {
        use super::super::ability::TypeFilter;
        let enchant = Keyword::from_str("Enchant:creature without flying").unwrap();
        let Keyword::Enchant(TargetFilter::Typed(tf)) = enchant else {
            panic!("expected Typed; got {enchant:?}")
        };
        assert_eq!(tf.type_filters, vec![TypeFilter::Creature]);
        assert!(
            tf.properties.iter().any(
                |p| matches!(p, FilterProp::WithoutKeyword { value } if *value == Keyword::Flying)
            ),
            "expected WithoutKeyword(Flying); got {:?}",
            tf.properties
        );
    }

    #[test]
    fn parse_enchant_plain_creature_has_no_attachment_predicate() {
        use super::super::ability::AttachmentKind;
        let enchant = Keyword::from_str("Enchant:creature").unwrap();
        let Keyword::Enchant(TargetFilter::Typed(tf)) = enchant else {
            panic!("expected Typed; got {enchant:?}")
        };
        assert!(
            !tf.properties.iter().any(|p| matches!(
                p,
                FilterProp::HasAttachment {
                    kind: AttachmentKind::Aura,
                    ..
                }
            )),
            "plain Enchant creature must carry no HasAttachment prop; got {:?}",
            tf.properties
        );
    }

    #[test]
    fn parse_enchant_with_controller_restriction() {
        let enchant = Keyword::from_str("Enchant:creature you control").unwrap();
        assert_eq!(
            enchant,
            Keyword::Enchant(TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::You)
            ))
        );
    }

    /// CR 205.4a + CR 702.5a: Supertype-qualified Aura targets ("snow land",
    /// "basic land", "legendary creature") must lower to the same typed filter
    /// shape as ordinary target phrases: head type plus `HasSupertype`.
    #[test]
    fn parse_enchant_supertype_qualified_targets() {
        use crate::types::card_type::Supertype;

        let cases = [
            (
                "Enchant:snow land you control",
                TypeFilter::Land,
                Supertype::Snow,
                Some(ControllerRef::You),
            ),
            (
                "Enchant:basic land you control",
                TypeFilter::Land,
                Supertype::Basic,
                Some(ControllerRef::You),
            ),
            (
                "Enchant:legendary creature",
                TypeFilter::Creature,
                Supertype::Legendary,
                None,
            ),
        ];

        for (text, type_filter, supertype, controller) in cases {
            let enchant = Keyword::from_str(text).unwrap();
            let Keyword::Enchant(TargetFilter::Typed(tf)) = enchant else {
                panic!("expected Typed enchant target for {text}, got {enchant:?}");
            };
            assert_eq!(tf.type_filters, vec![type_filter], "{text}");
            assert_eq!(tf.controller, controller, "{text}");
            assert!(
                tf.properties
                    .contains(&FilterProp::HasSupertype { value: supertype }),
                "expected HasSupertype({supertype:?}) for {text}; got {:?}",
                tf.properties
            );
        }
    }

    /// CR 702.5d + CR 303.4: "Enchant player" maps to `TargetFilter::Player`,
    /// which `find_legal_targets` resolves to every player at the table. The
    /// Aura's resolution path then routes via `attach_to_player` (CR 303.4f).
    #[test]
    fn parse_enchant_player_emits_player_filter() {
        let enchant = Keyword::from_str("Enchant:player").unwrap();
        assert_eq!(enchant, Keyword::Enchant(TargetFilter::Player));
    }

    /// CR 702.5d + CR 303.4: "Enchant opponent" (Curse cycle) maps to a typed
    /// filter with `controller = Opponent` and empty type filters — the
    /// player-only branch of `find_legal_targets` (lines 46-75) restricts the
    /// candidates to opposing players, exactly mirroring "target opponent".
    #[test]
    fn parse_enchant_opponent_targets_only_opponents() {
        let enchant = Keyword::from_str("Enchant:opponent").unwrap();
        assert_eq!(
            enchant,
            Keyword::Enchant(TargetFilter::Typed(
                TypedFilter::default().controller(ControllerRef::Opponent)
            ))
        );
    }

    // ---- Issue #537 parser shape tests (5a) -------------------------------
    // CR 702.5a + CR 303.4a: zone-qualified Enchant clauses must carry the
    // zone as `FilterProp::InZone`, never a free-text `TypeFilter::Subtype`.

    #[test]
    fn parse_enchant_creature_card_in_graveyard_carries_graveyard_zone() {
        use super::super::ability::TypeFilter;
        use super::super::zones::Zone;
        // CR 702.5a + CR 303.4c (Animate Dead, Dance of the Dead).
        let kw = Keyword::from_str("Enchant:creature card in a graveyard").unwrap();
        let Keyword::Enchant(TargetFilter::Typed(tf)) = kw else {
            panic!("expected Typed; got {kw:?}")
        };
        assert_eq!(tf.type_filters, vec![TypeFilter::Creature]);
        assert!(
            tf.properties.contains(&FilterProp::InZone {
                zone: Zone::Graveyard
            }),
            "expected FilterProp::InZone {{ Graveyard }}; got {:?}",
            tf.properties
        );
        assert!(
            !tf.type_filters
                .iter()
                .any(|t| matches!(t, TypeFilter::Subtype(s) if s.contains("graveyard"))),
            "bug regression: free-text Subtype dump returned"
        );
    }

    #[test]
    fn parse_enchant_instant_card_in_graveyard_for_spellweaver_volute() {
        use super::super::ability::TypeFilter;
        use super::super::zones::Zone;
        let kw = Keyword::from_str("Enchant:instant card in a graveyard").unwrap();
        let Keyword::Enchant(TargetFilter::Typed(tf)) = kw else {
            panic!("expected Typed; got {kw:?}")
        };
        assert_eq!(tf.type_filters, vec![TypeFilter::Instant]);
        assert!(tf.properties.contains(&FilterProp::InZone {
            zone: Zone::Graveyard
        }));
    }

    #[test]
    fn parse_enchant_card_in_your_hand_no_type_leg() {
        use super::super::ability::TypeFilter;
        use super::super::zones::Zone;
        // Don't Worry About It: no type word — pure "card in <zone>" form.
        // CR 303.4a: default TypeFilter::Card (matches any card) when the
        // type leg is absent.
        let kw = Keyword::from_str("Enchant:card in your hand").unwrap();
        let Keyword::Enchant(TargetFilter::Typed(tf)) = kw else {
            panic!("expected Typed; got {kw:?}")
        };
        assert_eq!(tf.type_filters, vec![TypeFilter::Card]);
        assert!(tf
            .properties
            .contains(&FilterProp::InZone { zone: Zone::Hand }));
    }

    #[test]
    fn parse_enchant_dance_of_the_dead_matches_animate_dead_shape() {
        // Dance of the Dead prints the same Enchant clause as Animate Dead.
        // Asserting both parse to identical filters guards against drift.
        let animate = Keyword::from_str("Enchant:creature card in a graveyard").unwrap();
        let dance = Keyword::from_str("Enchant:creature card in a graveyard").unwrap();
        assert_eq!(animate, dance);
    }

    #[test]
    fn parse_etb_counter_typed() {
        let kw = Keyword::from_str("EtbCounter:P1P1:1").unwrap();
        assert!(matches!(kw, Keyword::EtbCounter { .. }));
        if let Keyword::EtbCounter {
            counter_type,
            count,
        } = &kw
        {
            assert_eq!(counter_type, &CounterType::Plus1Plus1);
            assert_eq!(*count, 1);
        }

        let kw2 = Keyword::from_str("EtbCounter:P1P1:3").unwrap();
        if let Keyword::EtbCounter {
            counter_type,
            count,
        } = &kw2
        {
            assert_eq!(counter_type, &CounterType::Plus1Plus1);
            assert_eq!(*count, 3);
        }
    }

    #[test]
    fn parse_toxic_colon_and_bare() {
        // CR 702.164: colon-form carries N (no-regression for the existing path).
        assert_eq!(Keyword::from_str("Toxic:3").unwrap(), Keyword::Toxic(3));
        // CR 702.164: bare "toxic" (grant text / "if that creature has toxic"
        // condition) defaults to Toxic(1) and must NOT fall to Unknown — otherwise
        // has_keyword (discriminant match) never sees a real Toxic(N) and the rider
        // is silently dead. Case-insensitive via the from_str normalizer.
        assert_eq!(Keyword::from_str("toxic").unwrap(), Keyword::Toxic(1));
        assert_eq!(Keyword::from_str("Toxic").unwrap(), Keyword::Toxic(1));
        assert_ne!(
            Keyword::from_str("toxic").unwrap(),
            Keyword::Unknown("toxic".to_string())
        );
    }

    #[test]
    fn parse_new_parameterized_keywords() {
        // CR 702.164: Toxic
        assert_eq!(Keyword::from_str("Toxic:2").unwrap(), Keyword::Toxic(2));
        assert_eq!(Keyword::from_str("Toxic:1").unwrap(), Keyword::Toxic(1));

        // CR 702.171a: Saddle
        assert_eq!(Keyword::from_str("Saddle:3").unwrap(), Keyword::Saddle(3));

        // CR 702.46: Soulshift
        assert_eq!(
            Keyword::from_str("Soulshift:7").unwrap(),
            Keyword::Soulshift(7)
        );

        // CR 702.165: Backup
        assert_eq!(Keyword::from_str("Backup:1").unwrap(), Keyword::Backup(1));

        // CR 702.157: Squad
        let squad = Keyword::from_str("Squad:{2}").unwrap();
        assert!(matches!(squad, Keyword::Squad(ManaCost::Cost { .. })));
    }

    #[test]
    /// CR 702.176a: Impending N—{cost} parses N (counter count) and mana cost.
    fn parse_impending_from_str() {
        // Oracle keyword line: "Impending 5—{1}{B}"
        let kw = Keyword::from_str("Impending 5\u{2014}{1}{B}").unwrap();
        match kw {
            Keyword::Impending { counters, cost } => {
                assert_eq!(counters, 5);
                assert!(matches!(cost, ManaCost::Cost { .. }));
            }
            other => panic!("expected Impending, got {other:?}"),
        }
        assert_eq!(
            Keyword::from_str("Impending 5--{1}{B}"),
            Keyword::from_str("Impending 5\u{2014}{1}{B}")
        );
        assert_eq!(
            Keyword::from_str("Impending: 5\u{2014}{1}{B}"),
            Keyword::from_str("Impending 5\u{2014}{1}{B}")
        );

        // "Impending 3—{2}{U}{U}"
        let kw2 = Keyword::from_str("Impending 3\u{2014}{2}{U}{U}").unwrap();
        match kw2 {
            Keyword::Impending { counters, .. } => assert_eq!(counters, 3),
            other => panic!("expected Impending, got {other:?}"),
        }
    }

    #[test]
    fn parse_typecycling() {
        // CR 702.29: Typecycling colon-form
        let kw = Keyword::from_str("Typecycling:plains:{2}").unwrap();
        assert!(matches!(kw, Keyword::Typecycling { .. }));
        if let Keyword::Typecycling { subtype, .. } = &kw {
            assert_eq!(subtype, "Plains"); // capitalized
        }

        let kw2 = Keyword::from_str("Typecycling:forest:{1}{G}").unwrap();
        if let Keyword::Typecycling { subtype, cost } = &kw2 {
            assert_eq!(subtype, "Forest");
            assert!(matches!(cost, ManaCost::Cost { .. }));
        }

        // Malformed (missing cost) falls through to Unknown
        let kw3 = Keyword::from_str("Typecycling:plains").unwrap();
        assert!(matches!(kw3, Keyword::Unknown(_)));
    }

    #[test]
    fn parse_previously_missing_fromstr_arms() {
        // Step 0: These existed in enum + keyword_from_tagged but were missing from FromStr
        assert_eq!(Keyword::from_str("Hideaway").unwrap(), Keyword::Hideaway(4));
        assert_eq!(
            Keyword::from_str("Cumulative").unwrap(),
            Keyword::CumulativeUpkeep(AbilityCost::Mana {
                cost: ManaCost::zero()
            })
        );
        assert_eq!(Keyword::from_str("Ripple").unwrap(), Keyword::Ripple(1));
        assert_eq!(Keyword::from_str("Totem").unwrap(), Keyword::Totem);
        // Warp is now parameterized — bare "Warp" without cost falls through to Unknown
        assert!(matches!(
            Keyword::from_str("Warp").unwrap(),
            Keyword::Unknown(_)
        ));
    }

    /// CR 702.191: MTGJSON keyword ingestion must parse Increment, not Unknown.
    #[test]
    fn increment_from_str_and_keyword_from_tagged() {
        assert_eq!(Keyword::from_str("Increment").unwrap(), Keyword::Increment);
        assert_eq!(Keyword::from_str("increment").unwrap(), Keyword::Increment);
        let kw = keyword_from_tagged("Increment", &serde_json::Value::Null).unwrap();
        assert_eq!(kw, Keyword::Increment);
    }

    #[test]
    fn parse_hexproof_from_keywords() {
        // CR 702.11d: "hexproof from [quality]" variants
        assert_eq!(
            Keyword::from_str("hexproof from red").unwrap(),
            Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::Red))
        );
        assert_eq!(
            Keyword::from_str("hexproof from black").unwrap(),
            Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::Black))
        );
        assert_eq!(
            Keyword::from_str("hexproof from white").unwrap(),
            Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::White))
        );
        assert_eq!(
            Keyword::from_str("hexproof from blue").unwrap(),
            Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::Blue))
        );
        assert_eq!(
            Keyword::from_str("hexproof from green").unwrap(),
            Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::Green))
        );
        assert_eq!(
            Keyword::from_str("hexproof from monocolored").unwrap(),
            Keyword::HexproofFrom(HexproofFilter::Quality("monocolored".to_string()))
        );
        assert_eq!(
            Keyword::from_str("hexproof from artifacts").unwrap(),
            Keyword::HexproofFrom(HexproofFilter::CardType("artifacts".to_string()))
        );
        // Plain "hexproof" still parses as Hexproof, not HexproofFrom
        assert_eq!(Keyword::from_str("Hexproof").unwrap(), Keyword::Hexproof);
    }

    #[test]
    fn hexproof_from_round_trip_serialization() {
        let variants = vec![
            Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::Red)),
            Keyword::HexproofFrom(HexproofFilter::CardType("artifacts".to_string())),
            Keyword::HexproofFrom(HexproofFilter::Quality("monocolored".to_string())),
        ];
        for kw in variants {
            let json = serde_json::to_value(&kw).unwrap();
            let deserialized: Keyword = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(kw, deserialized, "round-trip failed for {json}");
        }
    }

    #[test]
    fn parse_unknown_keyword() {
        assert_eq!(
            Keyword::from_str("NotARealKeyword").unwrap(),
            Keyword::Unknown("NotARealKeyword".to_string())
        );
    }

    #[test]
    fn keyword_never_fails() {
        // FromStr returns Result<Self, Infallible> -- always Ok
        assert!(Keyword::from_str("").unwrap() == Keyword::Unknown("".to_string()));
        assert!(Keyword::from_str("xyz:abc").unwrap() == Keyword::Unknown("xyz:abc".to_string()));
    }

    #[test]
    fn keyword_serialization_roundtrip() {
        let keywords = vec![
            Keyword::Flying,
            Keyword::Kicker(ManaCost::Cost {
                shards: vec![crate::types::mana::ManaCostShard::Green],
                generic: 1,
            }),
            Keyword::Protection(ProtectionTarget::Color(ManaColor::Blue)),
            Keyword::Protection(ProtectionTarget::ChosenColor),
            Keyword::Unknown("CustomKeyword".to_string()),
            Keyword::EtbCounter {
                counter_type: CounterType::Plus1Plus1,
                count: 2,
            },
            Keyword::Toxic(2),
            Keyword::Saddle(3),
            Keyword::Soulshift(5),
            Keyword::Backup(1),
            Keyword::Squad(ManaCost::Cost {
                shards: vec![],
                generic: 2,
            }),
            Keyword::Typecycling {
                cost: ManaCost::Cost {
                    shards: vec![],
                    generic: 2,
                },
                subtype: "Plains".to_string(),
            },
        ];
        let json = serde_json::to_string(&keywords).unwrap();
        let deserialized: Vec<Keyword> = serde_json::from_str(&json).unwrap();
        assert_eq!(keywords, deserialized);
    }

    #[test]
    fn tagged_keyword_payloads_deserialize_without_substitution() {
        let gift: Keyword = serde_json::from_str(r#"{"Gift":{"type":"TappedFish"}}"#)
            .expect("Gift payload deserializes");
        assert_eq!(gift, Keyword::Gift(GiftKind::TappedFish));

        let discover: Keyword =
            serde_json::from_str(r#"{"Discover": 7}"#).expect("Discover payload deserializes");
        assert_eq!(discover, Keyword::Discover(7));

        let ripple: Keyword =
            serde_json::from_str(r#"{"Ripple": 4}"#).expect("Ripple payload deserializes");
        assert_eq!(ripple, Keyword::Ripple(4));

        let suspend: Keyword = serde_json::from_str(
            r#"{"Suspend":{"count":4,"cost":{"type":"Cost","shards":["Blue"],"generic":0}}}"#,
        )
        .expect("Suspend payload deserializes");
        assert_eq!(
            suspend,
            Keyword::Suspend {
                count: SuspendCount::Fixed(4),
                cost: ManaCost::Cost {
                    shards: vec![crate::types::mana::ManaCostShard::Blue],
                    generic: 0,
                },
            }
        );

        let legacy_emerge: Keyword =
            serde_json::from_str(r#"{"Emerge":{"type":"Cost","shards":["Blue"],"generic":3}}"#)
                .expect("legacy Emerge mana payload deserializes");
        assert_eq!(
            legacy_emerge,
            Keyword::Emerge(EmergeCost::creature(ManaCost::Cost {
                shards: vec![crate::types::mana::ManaCostShard::Blue],
                generic: 3,
            }))
        );

        let legacy_quality_emerge: Keyword = serde_json::from_str(
            r#"{"EmergeFromQuality":{"mana_cost":{"type":"Cost","shards":[],"generic":5},"sacrifice_filter":{"type":"Typed","type_filters":["Artifact"],"controller":null,"properties":[]}}}"#,
        )
        .expect("legacy EmergeFromQuality payload deserializes");
        assert_eq!(
            legacy_quality_emerge,
            Keyword::Emerge(EmergeCost::from_quality(
                ManaCost::generic(5),
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact)),
            ))
        );
    }

    #[test]
    fn keyword_count_over_fifty() {
        // Ensure we have 50+ keyword variants (excluding Unknown)
        let test_keywords = vec![
            "Flying",
            "First Strike",
            "Double Strike",
            "Trample",
            "Deathtouch",
            "Lifelink",
            "Vigilance",
            "Haste",
            "Reach",
            "Defender",
            "Menace",
            "Indestructible",
            "Hexproof",
            "Shroud",
            "Flash",
            "Fear",
            "Intimidate",
            "Skulk",
            "Shadow",
            "Horsemanship",
            "Wither",
            "Infect",
            "Prowess",
            "Undying",
            "Persist",
            "Cascade",
            "Convoke",
            "Waterbend",
            "Delve",
            "Devoid",
            "Exalted",
            "Flanking",
            "Changeling",
            "Phasing",
            "Battle Cry",
            "Decayed",
            "Unleash",
            "Riot",
            "Living Weapon",
            "Job Select",
            "Totem Armor",
            "Evolve",
            "Extort",
            "Increment",
            "Exploit",
            "Explore",
            "Ascend",
            "Storied",
            "Soulbond",
            "Partner",
            "Banding",
            "Epic",
            "Fuse",
            "Improvise",
            "Ingest",
            "Melee",
            "Mentor",
            "Myriad",
        ];
        let mut non_unknown = 0;
        for kw in &test_keywords {
            let parsed = Keyword::from_str(kw).unwrap();
            if !matches!(parsed, Keyword::Unknown(_)) {
                non_unknown += 1;
            }
        }
        assert!(
            non_unknown >= 50,
            "Expected 50+ known keywords, got {non_unknown}"
        );
    }

    /// CR 702.94: Miracle — FromStr accepts "miracle {cost}" and produces
    /// `Keyword::Miracle(ManaCost)` with the parsed cost.
    #[test]
    fn miracle_from_str_parses_cost() {
        let parsed = Keyword::from_str("Miracle:{1}{W}").unwrap();
        let expected_cost = mc("{1}{W}");
        match parsed {
            Keyword::Miracle(cost) => {
                assert_eq!(cost, expected_cost, "Miracle cost mismatch");
            }
            other => panic!("expected Keyword::Miracle, got {other:?}"),
        }
    }

    /// CR 702.94: Miracle keyword discriminant and serde round-trip.
    #[test]
    fn miracle_kind_and_round_trip() {
        let kw = Keyword::Miracle(mc("{1}{W}"));
        assert_eq!(kw.kind(), KeywordKind::Miracle);
        let json = serde_json::to_value(&kw).unwrap();
        let deserialized: Keyword = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(kw, deserialized, "round-trip failed for {json}");
    }

    /// CR 702.138a (#3281): card-data export encodes compound escape costs as
    /// `EscapeCost::NonMana`; deserializing must not collapse them to the bare
    /// MTGJSON placeholder.
    #[test]
    fn escape_compound_cost_deserializes_from_card_data_export() {
        use crate::types::ability::{
            AbilityCost, ControllerRef, FilterProp, TargetFilter, TypedFilter,
        };
        use crate::types::mana::ManaCostShard;
        use crate::types::zones::Zone;

        let expected = Keyword::Escape(EscapeCost::NonMana(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        generic: 0,
                        shards: vec![
                            ManaCostShard::Green,
                            ManaCostShard::Green,
                            ManaCostShard::Blue,
                            ManaCostShard::Blue,
                        ],
                    },
                },
                AbilityCost::Exile {
                    count: 5,
                    zone: Some(Zone::Graveyard),
                    filter: Some(TargetFilter::Typed(
                        TypedFilter::card()
                            .controller(ControllerRef::You)
                            .properties(vec![
                                FilterProp::Another,
                                FilterProp::InZone {
                                    zone: Zone::Graveyard,
                                },
                            ]),
                    )),
                },
            ],
        }));

        let json = serde_json::to_value(&expected).unwrap();
        let deserialized: Keyword = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(expected, deserialized, "round-trip failed for {json}");
    }

    #[test]
    fn firebending_from_str_parses_fixed_amount() {
        assert_eq!(
            Keyword::from_str("Firebending:2").unwrap(),
            Keyword::Firebending(QuantityExpr::Fixed { value: 2 })
        );
        assert_eq!(
            Keyword::from_str("Firebending").unwrap(),
            Keyword::Firebending(QuantityExpr::Fixed { value: 1 })
        );
    }

    #[test]
    fn firebending_deserializes_legacy_number_and_quantity_expr() {
        let legacy: Keyword = serde_json::from_value(serde_json::json!({
            "Firebending": 3
        }))
        .unwrap();
        assert_eq!(
            legacy,
            Keyword::Firebending(QuantityExpr::Fixed { value: 3 })
        );

        let quantity: Keyword = serde_json::from_value(serde_json::json!({
            "Firebending": {
                "type": "Ref",
                "qty": {
                    "type": "Power",
                    "scope": {
                        "type": "Source"
                    }
                }
            }
        }))
        .unwrap();
        assert_eq!(
            quantity,
            Keyword::Firebending(QuantityExpr::Ref {
                qty: crate::types::ability::QuantityRef::Power {
                    scope: crate::types::ability::ObjectScope::Source,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                }
            })
        );
    }

    /// CR 702.59a: Recover keyword FromStr parsing.
    #[test]
    fn recover_from_str_parses_cost() {
        let parsed = Keyword::from_str("recover:{2}{B}").unwrap();
        let expected_cost = mc("{2}{B}");
        match parsed {
            Keyword::Recover(cost) => {
                assert_eq!(cost, expected_cost, "Recover cost mismatch");
            }
            other => panic!("expected Keyword::Recover, got {other:?}"),
        }
    }

    /// CR 702.59a: Recover keyword discriminant and serde round-trip.
    #[test]
    fn recover_kind_and_round_trip() {
        let kw = Keyword::Recover(mc("{2}{B}"));
        assert_eq!(kw.kind(), KeywordKind::Recover);
        let json = serde_json::to_value(&kw).unwrap();
        let deserialized: Keyword = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(kw, deserialized, "round-trip failed for {json}");
    }

    /// CR 702.59a: Recover keyword_from_tagged deserialization.
    #[test]
    fn recover_keyword_from_tagged() {
        let data = serde_json::json!({
            "type": "Cost",
            "shards": ["Black"],
            "generic": 2
        });
        let kw = keyword_from_tagged("Recover", &data).unwrap();
        assert_eq!(kw.kind(), KeywordKind::Recover);
        match kw {
            Keyword::Recover(_) => {} // cost shape validated by ManaCost deser
            other => panic!("expected Keyword::Recover, got {other:?}"),
        }
    }

    /// CR 702.173a: Freerunning keyword FromStr parsing.
    #[test]
    fn freerunning_from_str_parses_cost() {
        let parsed = Keyword::from_str("freerunning:{3}{B}{B}").unwrap();
        let expected_cost = mc("{3}{B}{B}");
        match parsed {
            Keyword::Freerunning(cost) => {
                assert_eq!(cost, expected_cost, "Freerunning cost mismatch");
            }
            other => panic!("expected Keyword::Freerunning, got {other:?}"),
        }
    }

    /// CR 702.173a: Freerunning keyword discriminant and serde round-trip.
    #[test]
    fn freerunning_kind_and_round_trip() {
        let kw = Keyword::Freerunning(mc("{3}{B}{B}"));
        assert_eq!(kw.kind(), KeywordKind::Freerunning);
        let json = serde_json::to_value(&kw).unwrap();
        let deserialized: Keyword = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(kw, deserialized, "round-trip failed for {json}");
    }

    /// CR 702.173a: Freerunning keyword_from_tagged deserialization.
    #[test]
    fn freerunning_keyword_from_tagged() {
        // ManaCost is serde-tagged with "type": "Cost", shards as enum variants, generic as u32.
        let data = serde_json::json!({
            "type": "Cost",
            "shards": ["Black", "Black"],
            "generic": 3
        });
        let kw = keyword_from_tagged("Freerunning", &data).unwrap();
        assert_eq!(kw.kind(), KeywordKind::Freerunning);
        match kw {
            Keyword::Freerunning(_) => {} // cost shape validated by ManaCost deser
            other => panic!("expected Keyword::Freerunning, got {other:?}"),
        }
    }

    #[test]
    fn parameterized_keywords_survive_serde_round_trip() {
        // Serialize emits these as externally-tagged objects
        // ({"Specialize": <ManaCost>}, {"Offering": "<quality>"}); the custom
        // Deserialize must route them back through keyword_from_tagged rather
        // than dropping them to Unknown on reload of card-data.json.
        for kw in [
            Keyword::Specialize(mc("{2}")),
            Keyword::Offering("Fox".to_string()),
        ] {
            let json = serde_json::to_value(&kw).unwrap();
            let deserialized: Keyword = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(kw, deserialized, "round-trip failed for {json}");
        }
    }

    // ─── Awaken ───────────────────────────────────────────────────────

    #[test]
    fn awaken_from_str_parses_em_dash_format() {
        // Simulates colon_form path: "awaken:4\u{2014}{5}{w}{w}{w}"
        let kw: Keyword = "awaken:4\u{2014}{5}{w}{w}{w}".parse().unwrap();
        match kw {
            Keyword::Awaken { count, cost } => {
                assert_eq!(count, 4);
                assert_eq!(cost, mc("{5}{W}{W}{W}"));
            }
            other => panic!("expected Keyword::Awaken, got {other:?}"),
        }
    }

    #[test]
    fn awaken_from_str_parses_space_format() {
        // Simulates "awaken:4 {5}{w}{w}{w}" format
        let kw: Keyword = "awaken:4 {5}{w}{w}{w}".parse().unwrap();
        match kw {
            Keyword::Awaken { count, cost } => {
                assert_eq!(count, 4);
                assert_eq!(cost, mc("{5}{W}{W}{W}"));
            }
            other => panic!("expected Keyword::Awaken, got {other:?}"),
        }
    }

    #[test]
    fn awaken_from_str_count_only_is_unknown() {
        assert!(matches!(
            "awaken:3".parse::<Keyword>().unwrap(),
            Keyword::Unknown(_)
        ));
    }

    #[test]
    fn awaken_keyword_from_tagged() {
        let data = serde_json::json!({
            "count": 4,
            "cost": {
                "type": "Cost",
                "shards": ["White", "White", "White"],
                "generic": 5
            }
        });
        let kw = keyword_from_tagged("Awaken", &data).unwrap();
        assert_eq!(kw.kind(), KeywordKind::Awaken);
        match kw {
            Keyword::Awaken { count, cost } => {
                assert_eq!(count, 4);
                assert_eq!(cost, mc("{5}{W}{W}{W}"));
            }
            other => panic!("expected Keyword::Awaken, got {other:?}"),
        }
    }

    #[test]
    fn awaken_kind_round_trip() {
        let kw: Keyword = "awaken:2\u{2014}{3}{u}".parse().unwrap();
        assert_eq!(kw.kind(), KeywordKind::Awaken);
    }

    // CR 107.3d + CR 702.37e: variable non-mana morph costs are not supported
    // yet, so symbolic or sentinel counts must not be accepted as payable morph
    // costs (they stay unsupported in coverage).
    #[test]
    fn morph_cost_support_requires_fixed_counts() {
        assert!(is_ability_cost_supported_for_morph(&pay_life_cost()));
        assert!(!is_ability_cost_supported_for_morph(
            &AbilityCost::PayLife {
                amount: QuantityExpr::Ref {
                    qty: crate::types::ability::QuantityRef::HandSize {
                        player: crate::types::ability::PlayerScope::Controller,
                    },
                },
            }
        ));
        let sacrifice = |requirement| {
            AbilityCost::Sacrifice(crate::types::ability::SacrificeCost::new(
                TargetFilter::Any,
                requirement,
            ))
        };
        assert!(is_ability_cost_supported_for_morph(&sacrifice(
            crate::types::ability::SacrificeRequirement::count(1)
        )));
        assert!(!is_ability_cost_supported_for_morph(&sacrifice(
            crate::types::ability::SacrificeRequirement::Variable
        )));
    }

    /// Classifies every `Keyword` variant as payload-bearing (`Some(name)`) or
    /// unit (`None`).
    ///
    /// **This match has no wildcard arm on purpose.** Adding a `Keyword`
    /// variant breaks compilation here, forcing the author to classify it; if
    /// it carries a payload, `payload_bearing_samples` must gain a distinctive
    /// sample or the variant-count assertion in
    /// `every_keyword_variant_is_a_listed_unit_or_has_a_distinctive_sample` fails.
    fn payload_variant_name(kw: &Keyword) -> Option<&'static str> {
        match kw {
            // Unit variants carry no payload to lose.
            Keyword::Flying
            | Keyword::FirstStrike
            | Keyword::DoubleStrike
            | Keyword::Trample
            | Keyword::TrampleOverPlaneswalkers
            | Keyword::Deathtouch
            | Keyword::Lifelink
            | Keyword::Vigilance
            | Keyword::Haste
            | Keyword::Reach
            | Keyword::Defender
            | Keyword::Menace
            | Keyword::Indestructible
            | Keyword::Hexproof
            | Keyword::Shroud
            | Keyword::Flash
            | Keyword::Fear
            | Keyword::Intimidate
            | Keyword::Skulk
            | Keyword::Shadow
            | Keyword::Horsemanship
            | Keyword::Wither
            | Keyword::Infect
            | Keyword::Prowess
            | Keyword::Undying
            | Keyword::Persist
            | Keyword::Cascade
            | Keyword::Exalted
            | Keyword::Flanking
            | Keyword::Evolve
            | Keyword::Extort
            | Keyword::Exploit
            | Keyword::Explore
            | Keyword::Ascend
            | Keyword::StartYourEngines
            | Keyword::Soulbond
            | Keyword::Convoke
            | Keyword::Waterbend
            | Keyword::Delve
            | Keyword::Devoid
            | Keyword::Changeling
            | Keyword::Phasing
            | Keyword::Battlecry
            | Keyword::Decayed
            | Keyword::Unleash
            | Keyword::Riot
            | Keyword::LivingWeapon
            | Keyword::JobSelect
            | Keyword::TotemArmor
            | Keyword::Banding
            | Keyword::Epic
            | Keyword::Fuse
            | Keyword::Gravestorm
            | Keyword::Haunt
            | Keyword::Improvise
            | Keyword::Ingest
            | Keyword::Melee
            | Keyword::Mentor
            | Keyword::Myriad
            | Keyword::Provoke
            | Keyword::Rebound
            | Keyword::Retrace
            | Keyword::SplitSecond
            | Keyword::Storm
            | Keyword::Totem
            | Keyword::Spree
            | Keyword::Tiered
            | Keyword::Ravenous
            | Keyword::Daybound
            | Keyword::Nightbound
            | Keyword::Enlist
            | Keyword::ReadAhead
            | Keyword::Compleated
            | Keyword::Conspire
            | Keyword::Demonstrate
            | Keyword::Dethrone
            | Keyword::DoubleTeam
            | Keyword::LivingMetal
            | Keyword::Bargain
            | Keyword::Sunburst
            | Keyword::Training
            | Keyword::Assist
            | Keyword::Augment
            | Keyword::Aftermath
            | Keyword::JumpStart
            | Keyword::Cipher
            | Keyword::Undaunted
            | Keyword::Paradigm
            | Keyword::Station
            | Keyword::ForMirrodin
            | Keyword::Increment
            | Keyword::Storied => None,

            Keyword::HexproofFrom(..) => Some("HexproofFrom"),
            Keyword::Afflict(..) => Some("Afflict"),
            Keyword::StartingIntensity(..) => Some("StartingIntensity"),
            Keyword::Dredge(..) => Some("Dredge"),
            Keyword::Modular(..) => Some("Modular"),
            Keyword::Renown(..) => Some("Renown"),
            Keyword::Fabricate(..) => Some("Fabricate"),
            Keyword::Annihilator(..) => Some("Annihilator"),
            Keyword::Bushido(..) => Some("Bushido"),
            Keyword::Frenzy(..) => Some("Frenzy"),
            Keyword::Tribute(..) => Some("Tribute"),
            Keyword::Unearth(..) => Some("Unearth"),
            Keyword::Afterlife(..) => Some("Afterlife"),
            Keyword::Enchant(..) => Some("Enchant"),
            Keyword::EtbCounter { .. } => Some("EtbCounter"),
            Keyword::Reconfigure(..) => Some("Reconfigure"),
            Keyword::Bestow(..) => Some("Bestow"),
            Keyword::Embalm(..) => Some("Embalm"),
            Keyword::Eternalize(..) => Some("Eternalize"),
            Keyword::Fading(..) => Some("Fading"),
            Keyword::Vanishing(..) => Some("Vanishing"),
            Keyword::Protection(..) => Some("Protection"),
            Keyword::Kicker(..) => Some("Kicker"),
            Keyword::Cycling(..) => Some("Cycling"),
            Keyword::Flashback(..) => Some("Flashback"),
            Keyword::Ward(..) => Some("Ward"),
            Keyword::Equip(..) => Some("Equip"),
            Keyword::Landwalk(..) => Some("Landwalk"),
            Keyword::Rampage(..) => Some("Rampage"),
            Keyword::Absorb(..) => Some("Absorb"),
            Keyword::Crew { .. } => Some("Crew"),
            Keyword::Partner(..) => Some("Partner"),
            Keyword::Companion(..) => Some("Companion"),
            Keyword::Ninjutsu(..) => Some("Ninjutsu"),
            Keyword::CommanderNinjutsu(..) => Some("CommanderNinjutsu"),
            Keyword::Prowl(..) => Some("Prowl"),
            Keyword::Morph(..) => Some("Morph"),
            Keyword::Megamorph(..) => Some("Megamorph"),
            Keyword::Mayhem(..) => Some("Mayhem"),
            Keyword::Madness(..) => Some("Madness"),
            Keyword::Miracle(..) => Some("Miracle"),
            Keyword::Dash(..) => Some("Dash"),
            Keyword::Emerge(..) => Some("Emerge"),
            Keyword::Escape(..) => Some("Escape"),
            Keyword::Harmonize(..) => Some("Harmonize"),
            Keyword::Evoke(..) => Some("Evoke"),
            Keyword::Foretell(..) => Some("Foretell"),
            Keyword::Mutate(..) => Some("Mutate"),
            Keyword::Disturb(..) => Some("Disturb"),
            Keyword::Disguise(..) => Some("Disguise"),
            Keyword::Blitz(..) => Some("Blitz"),
            Keyword::Overload(..) => Some("Overload"),
            Keyword::Spectacle(..) => Some("Spectacle"),
            Keyword::Surge(..) => Some("Surge"),
            Keyword::Encore(..) => Some("Encore"),
            Keyword::Buyback(..) => Some("Buyback"),
            Keyword::Casualty(..) => Some("Casualty"),
            Keyword::Echo(..) => Some("Echo"),
            Keyword::Entwine(..) => Some("Entwine"),
            Keyword::Outlast(..) => Some("Outlast"),
            Keyword::Scavenge(..) => Some("Scavenge"),
            Keyword::Reinforce { .. } => Some("Reinforce"),
            Keyword::Fortify(..) => Some("Fortify"),
            Keyword::Prototype { .. } => Some("Prototype"),
            Keyword::Plot(..) => Some("Plot"),
            Keyword::Craft { .. } => Some("Craft"),
            Keyword::Offspring(..) => Some("Offspring"),
            Keyword::Impending { .. } => Some("Impending"),
            Keyword::LevelUp(..) => Some("LevelUp"),
            Keyword::Affinity(..) => Some("Affinity"),
            Keyword::CumulativeUpkeep(..) => Some("CumulativeUpkeep"),
            Keyword::BandsWithOther(..) => Some("BandsWithOther"),
            Keyword::Hideaway(..) => Some("Hideaway"),
            Keyword::Ripple(..) => Some("Ripple"),
            Keyword::Suspend { .. } => Some("Suspend"),
            Keyword::Warp(..) => Some("Warp"),
            Keyword::Sneak(..) => Some("Sneak"),
            Keyword::WebSlinging(..) => Some("WebSlinging"),
            Keyword::Mobilize(..) => Some("Mobilize"),
            Keyword::Gift(..) => Some("Gift"),
            Keyword::Discover(..) => Some("Discover"),
            Keyword::Poisonous(..) => Some("Poisonous"),
            Keyword::Bloodthirst(..) => Some("Bloodthirst"),
            Keyword::Amplify(..) => Some("Amplify"),
            Keyword::Graft(..) => Some("Graft"),
            Keyword::Devour { .. } => Some("Devour"),
            Keyword::Toxic(..) => Some("Toxic"),
            Keyword::Saddle(..) => Some("Saddle"),
            Keyword::Teamwork(..) => Some("Teamwork"),
            Keyword::Soulshift(..) => Some("Soulshift"),
            Keyword::Backup(..) => Some("Backup"),
            Keyword::Squad(..) => Some("Squad"),
            Keyword::Typecycling { .. } => Some("Typecycling"),
            Keyword::Firebending(..) => Some("Firebending"),
            Keyword::Splice { .. } => Some("Splice"),
            Keyword::Champion(..) => Some("Champion"),
            Keyword::Transmute(..) => Some("Transmute"),
            Keyword::Transfigure(..) => Some("Transfigure"),
            Keyword::Escalate(..) => Some("Escalate"),
            Keyword::Recover(..) => Some("Recover"),
            Keyword::Cleave(..) => Some("Cleave"),
            Keyword::Replicate(..) => Some("Replicate"),
            Keyword::Awaken { .. } => Some("Awaken"),
            Keyword::MoreThanMeetsTheEye(..) => Some("MoreThanMeetsTheEye"),
            Keyword::Freerunning(..) => Some("Freerunning"),
            Keyword::Specialize(..) => Some("Specialize"),
            Keyword::Offering(..) => Some("Offering"),
            Keyword::Unknown(..) => Some("Unknown"),
        }
    }

    /// Every payload-free variant, enumerated so the completeness assertion below
    /// has something to count. Unit variants take no arguments, so unlike the
    /// payload-bearing ones they can be listed as constants.
    ///
    /// Cross-checked against `payload_variant_name` in both directions: the test
    /// asserts each entry here classifies as a unit, and the variant-count
    /// assertion catches a unit variant that was added to the match but not here.
    const UNIT_VARIANTS: &[Keyword] = &[
        Keyword::Flying,
        Keyword::FirstStrike,
        Keyword::DoubleStrike,
        Keyword::Trample,
        Keyword::TrampleOverPlaneswalkers,
        Keyword::Deathtouch,
        Keyword::Lifelink,
        Keyword::Vigilance,
        Keyword::Haste,
        Keyword::Reach,
        Keyword::Defender,
        Keyword::Menace,
        Keyword::Indestructible,
        Keyword::Hexproof,
        Keyword::Shroud,
        Keyword::Flash,
        Keyword::Fear,
        Keyword::Intimidate,
        Keyword::Skulk,
        Keyword::Shadow,
        Keyword::Horsemanship,
        Keyword::Wither,
        Keyword::Infect,
        Keyword::Prowess,
        Keyword::Undying,
        Keyword::Persist,
        Keyword::Cascade,
        Keyword::Exalted,
        Keyword::Flanking,
        Keyword::Evolve,
        Keyword::Extort,
        Keyword::Exploit,
        Keyword::Explore,
        Keyword::Ascend,
        Keyword::StartYourEngines,
        Keyword::Soulbond,
        Keyword::Convoke,
        Keyword::Waterbend,
        Keyword::Delve,
        Keyword::Devoid,
        Keyword::Changeling,
        Keyword::Phasing,
        Keyword::Battlecry,
        Keyword::Decayed,
        Keyword::Unleash,
        Keyword::Riot,
        Keyword::LivingWeapon,
        Keyword::JobSelect,
        Keyword::TotemArmor,
        Keyword::Banding,
        Keyword::Epic,
        Keyword::Fuse,
        Keyword::Gravestorm,
        Keyword::Haunt,
        Keyword::Improvise,
        Keyword::Ingest,
        Keyword::Melee,
        Keyword::Mentor,
        Keyword::Myriad,
        Keyword::Provoke,
        Keyword::Rebound,
        Keyword::Retrace,
        Keyword::SplitSecond,
        Keyword::Storm,
        Keyword::Totem,
        Keyword::Spree,
        Keyword::Tiered,
        Keyword::Ravenous,
        Keyword::Daybound,
        Keyword::Nightbound,
        Keyword::Enlist,
        Keyword::ReadAhead,
        Keyword::Compleated,
        Keyword::Conspire,
        Keyword::Demonstrate,
        Keyword::Dethrone,
        Keyword::DoubleTeam,
        Keyword::LivingMetal,
        Keyword::Bargain,
        Keyword::Sunburst,
        Keyword::Training,
        Keyword::Assist,
        Keyword::Augment,
        Keyword::Aftermath,
        Keyword::JumpStart,
        Keyword::Cipher,
        Keyword::Undaunted,
        Keyword::Paradigm,
        Keyword::Station,
        Keyword::ForMirrodin,
        Keyword::Increment,
        Keyword::Storied,
    ];

    /// Closes the drift class behind issue #7234: a payload-bearing variant that
    /// exists in production but has no round-trip coverage.
    ///
    /// Two mechanisms, and both are needed:
    ///
    /// 1. `payload_variant_name` has no wildcard arm, so *adding* a `Keyword`
    ///    variant fails to compile until it is classified.
    /// 2. This assertion counts the classified variants against
    ///    `<Keyword as EnumCount>::COUNT` — generated by the compiler from the
    ///    enum itself, so it cannot be satisfied by editing a constant. A new
    ///    payload arm raises `COUNT` without raising the sample count, so the
    ///    author cannot classify a variant as payload-bearing and skip its
    ///    sample; a new unit variant must be listed in `UNIT_VARIANTS`.
    ///
    /// This is what the previous hand-maintained `PAYLOAD_BEARING_VARIANT_COUNT`
    /// could not do: it was bumped by the same author in the same edit, so a new
    /// arm and a new count agreed with each other while no sample existed.
    #[test]
    fn every_keyword_variant_is_a_listed_unit_or_has_a_distinctive_sample() {
        for kw in UNIT_VARIANTS {
            assert!(
                payload_variant_name(kw).is_none(),
                "{kw:?} carries a payload and must move out of UNIT_VARIANTS \
                 into a sample"
            );
        }

        let mut names: Vec<&'static str> = Vec::new();
        for kw in payload_bearing_samples() {
            let name = payload_variant_name(&kw)
                .unwrap_or_else(|| panic!("unit keyword {kw:?} does not belong in the sample set"));
            assert!(
                !names.contains(&name),
                "duplicate sample for {name} — one sample per variant"
            );
            names.push(name);
        }

        assert_eq!(
            UNIT_VARIANTS.len() + names.len(),
            <Keyword as strum::EnumCount>::COUNT,
            "every Keyword variant must either be listed in UNIT_VARIANTS or have a \
             distinctive sample in payload_bearing_samples. {} units + {} sampled \
             payload variants != {} variants on the enum.",
            UNIT_VARIANTS.len(),
            names.len(),
            <Keyword as strum::EnumCount>::COUNT,
        );
    }

    #[test]
    fn every_payload_bearing_keyword_survives_serde_round_trip() {
        for kw in payload_bearing_samples() {
            let json = serde_json::to_value(&kw).unwrap();
            let back: Keyword = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(back, kw, "payload lost deserializing {json}");
        }
    }

    /// Regression payloads for the arms that substituted constants. Every game
    /// loads card data through this `Deserialize` via `CardDatabase::from_json_str`.
    #[test]
    fn real_card_data_payloads_deserialize_faithfully() {
        // CR 702.60a: Surging Aether — `Ripple 4`, previously flattened to 1.
        let ripple: Keyword = serde_json::from_str(r#"{"Ripple": 4}"#).unwrap();
        assert_eq!(ripple, Keyword::Ripple(4));

        // CR 702.174a: Longstalk Brawl gifts a tapped Fish, not a card.
        let gift: Keyword = serde_json::from_str(r#"{"Gift": {"type": "TappedFish"}}"#).unwrap();
        assert_eq!(gift, Keyword::Gift(GiftKind::TappedFish));

        // CR 702.62a: Rift Bolt — Suspend 1—{R}. The count drove the time
        // counters and the cost is what `effective_suspend_cost` reads.
        let suspend: Keyword = serde_json::from_str(
            r#"{"Suspend": {"count": 1, "cost": {"type": "Cost", "shards": ["Red"], "generic": 0}}}"#,
        )
        .unwrap();
        assert_eq!(
            suspend,
            Keyword::Suspend {
                count: SuspendCount::Fixed(1),
                cost: mc("{R}"),
            }
        );

        // CR 107.3d: Detritivore — Suspend X—{X}{3}{R}, "X can't be 0."
        let suspend_x: Keyword = serde_json::from_str(
            r#"{"Suspend": {"count": {"type": "X", "data": {"min": 1}}, "cost": {"type": "Cost", "shards": ["X", "Red"], "generic": 3}}}"#,
        )
        .unwrap();
        assert_eq!(
            suspend_x,
            Keyword::Suspend {
                count: SuspendCount::X { min: 1 },
                cost: mc("{X}{3}{R}"),
            }
        );
        let round_trip: Keyword =
            serde_json::from_value(serde_json::to_value(&suspend_x).unwrap()).unwrap();
        assert_eq!(round_trip, suspend_x);

        // CR 701.57a: Discover N is a synthetic regression case: no current
        // card-data entry carries it, but the deserializer must retain N.
        let discover: Keyword = serde_json::from_str(r#"{"Discover": 5}"#).unwrap();
        assert_eq!(discover, Keyword::Discover(5));

        // CR 702.24a: Aboroth — the upkeep cost is a -1/-1 counter, not mana.
        let upkeep: Keyword = serde_json::from_str(
            r#"{"CumulativeUpkeep":{"type":"EffectCost","effect":{"type":"PutCounter","counter_type":"M1M1","count":{"type":"Fixed","value":1},"target":{"type":"SelfRef"}}}}"#,
        )
        .unwrap();
        assert_eq!(
            upkeep,
            Keyword::CumulativeUpkeep(AbilityCost::EffectCost {
                effect: Box::new(Effect::PutCounter {
                    counter_type: CounterType::Minus1Minus1,
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::SelfRef,
                }),
            })
        );

        // A mana cumulative upkeep must keep its actual cost, not go free.
        let mana_upkeep: Keyword = serde_json::from_str(
            r#"{"CumulativeUpkeep": {"type": "Mana", "cost": {"type": "Cost", "shards": ["White"], "generic": 1}}}"#,
        )
        .unwrap();
        assert_eq!(
            mana_upkeep,
            Keyword::CumulativeUpkeep(AbilityCost::Mana { cost: mc("{1}{W}") })
        );
    }

    /// CR 702.21a + CR 701.9: ward discard costs written before the discard
    /// variant carried its axes were the unit form `{"type":"DiscardCard"}`,
    /// meaning one chosen card; they must keep loading, at the top level and
    /// nested in a compound cost, and the current shape must round-trip.
    #[test]
    fn ward_discard_legacy_unit_payload_decodes_as_one_chosen_card() {
        let one_chosen = WardCost::Discard {
            count: 1,
            filter: None,
            selection: CardSelectionMode::Chosen,
        };

        let top_level: Keyword =
            serde_json::from_str(r#"{"Ward":{"type":"DiscardCard"}}"#).unwrap();
        assert_eq!(top_level, Keyword::Ward(one_chosen.clone()));

        let nested: Keyword = serde_json::from_str(
            r#"{"Ward":{"type":"Compound","data":[{"type":"DiscardCard"},{"type":"Mana","data":{"type":"Cost","shards":[],"generic":2}}]}}"#,
        )
        .unwrap();
        assert_eq!(
            nested,
            Keyword::Ward(WardCost::Compound(vec![
                one_chosen,
                WardCost::Mana(ManaCost::generic(2)),
            ]))
        );

        let current = Keyword::Ward(WardCost::Discard {
            count: 2,
            filter: Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant))),
            selection: CardSelectionMode::Random,
        });
        let round_trip: Keyword =
            serde_json::from_str(&serde_json::to_string(&current).unwrap()).unwrap();
        assert_eq!(round_trip, current);

        assert!(
            serde_json::from_str::<Keyword>(r#"{"Ward":{"type":"Bogus"}}"#).is_err(),
            "an unknown ward cost must still be rejected, not defaulted"
        );
    }

    /// The counterpart contract on this path: a payload the deserializer cannot
    /// decode is surfaced as an error rather than silently replaced with a
    /// constant. Substituting a default is what issue #7234 was — a malformed or
    /// absent payload has to be visible, because the value that gets substituted
    /// is a rules-bearing cost or count.
    #[test]
    fn undecodable_payloads_are_rejected_rather_than_defaulted() {
        for json in [
            r#"{"Ripple": null}"#,
            r#"{"Gift": null}"#,
            r#"{"Suspend": null}"#,
            r#"{"Suspend": {"count": 1}}"#,
            r#"{"Suspend": {"count": "X", "cost": {"type": "NoCost"}}}"#,
            r#"{"Suspend": {"count": 4294967296, "cost": {"type": "NoCost"}}}"#,
            r#"{"Discover": null}"#,
        ] {
            let parsed: Result<Keyword, _> = serde_json::from_str(json);
            assert!(
                parsed.is_err(),
                "{json} decoded to {:?} — an undecodable payload must not be \
                 replaced with a default",
                parsed.unwrap()
            );
        }
    }
}

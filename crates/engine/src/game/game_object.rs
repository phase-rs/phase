use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use serde::{Deserialize, Serialize};

use crate::game::arithmetic::saturating_pt_add;
use crate::game::object_reads::Reader;
use crate::types::ability::{
    additional_cost_instance_payment_count, additional_cost_instance_payment_count_for_ordinal,
    materialize_legacy_printed_trigger_entries, AbilityBlockEntry, AbilityDefinition,
    AbilityProvenance, AdditionalCost, AdditionalCostInstancePayment, AdditionalCostOrigin,
    BasicLandType, CastTimingPermission, CastVariantPaid, CastingPermission, CastingRestriction,
    CharacteristicSetRef, ChosenAttribute, ChosenSubtypeKind, CostPaidObjectSnapshot,
    DamageAssignmentBasis, DamageKindFilter, ExiledSpellRider, ModalChoice, ReplacementDefinition,
    SeatDirection, SolveCondition, SpellCastingOption, StaticDefinition, TriggerBaseSetInstanceRef,
    TriggerDefinition, TriggerDefinitionOccurrenceRef, TriggerEntry, TriggerOccurrenceState,
    TriggerPrintedOrigin,
};
use crate::types::card::{
    LayoutKind, PrintedCardRef, PrintedLoyalty, Rarity, TokenArtDescriptor, TokenImageRef,
};
use crate::types::card_printing::SharedPrinting;
use crate::types::card_type::{CardType, CoreType};
use crate::types::counter::{counter_map_serde, CounterType};
use crate::types::definitions::Definitions;
use crate::types::display_only::DisplayOnly;
use crate::types::game_state::{
    AttackDeclarationRecord, CastOccurrence, FaceState, GameState, LKISnapshot,
    TriggerSourceContext,
};
use crate::types::identifiers::{CardId, ObjectId, ObjectIdentityBinding, ObjectIncarnationRef};
use crate::types::keywords::{Keyword, KeywordKind, PartnerType};
use crate::types::mana::{ColoredManaCount, ManaColor, ManaCost, ManaPip, ManaType};
use crate::types::player::PlayerId;
use crate::types::proposed_event::CopiedFaceUp;
use crate::types::stickers::AppliedSticker;
use crate::types::zones::Zone;

pub use crate::types::object_data::{
    AttachTarget, BackFaceData, DisplayIdentity, DisplaySource, RoomDoor,
};

/// The [`ObjectIncarnationRef`] constructor and check that read a live
/// [`GameObject`] or [`GameState`], defined here beside the object they read.
pub trait ObjectIncarnationRefExt {
    /// Convenience: capture the current incarnation of a live object.
    fn from_object(obj: &GameObject) -> Self;

    /// CR 400.7: True when this pinned reference still names the live object it
    /// was captured from. An object that changed zones became a new object and
    /// bumped its incarnation (`GameObject::bump_incarnation`), so a stale pin
    /// matches nothing even though the engine reuses the `ObjectId` as storage
    /// identity.
    fn is_current(&self, state: &crate::types::game_state::GameState) -> bool;
}

impl ObjectIncarnationRefExt for ObjectIncarnationRef {
    fn from_object(obj: &GameObject) -> Self {
        Self {
            object_id: obj.id,
            incarnation: obj.incarnation,
        }
    }

    fn is_current(&self, state: &crate::types::game_state::GameState) -> bool {
        state
            .objects
            .get(&self.object_id)
            .is_some_and(|object| Self::from_object(object) == *self)
    }
}

/// The [`ObjectIdentityBinding`] constructor and check that read a live
/// [`GameObject`] or [`GameState`].
pub trait ObjectIdentityBindingExt {
    /// Convenience: capture the current incarnation and zone of a live object.
    fn from_object(obj: &GameObject) -> Self;

    /// CR 400.7: whether this binding still matches the live object — the same
    /// incarnation still in its expected zone.
    fn is_current(&self, state: &crate::types::game_state::GameState) -> bool;
}

impl ObjectIdentityBindingExt for ObjectIdentityBinding {
    fn from_object(obj: &GameObject) -> Self {
        Self::new(ObjectIncarnationRef::from_object(obj), obj.zone)
    }

    fn is_current(&self, state: &crate::types::game_state::GameState) -> bool {
        self.reference.is_current(state)
            && state
                .objects
                .get(&self.reference.object_id)
                .is_some_and(|object| object.zone == self.expected_zone)
    }
}

impl GameObject {
    /// Capture this object's live display routing as a [`DisplayIdentity`].
    pub fn display_identity(&self) -> DisplayIdentity {
        DisplayIdentity {
            display_source: self.display_source,
            printed_ref: self.printed_ref.clone(),
            token_image_ref: self.token_image_ref.clone(),
            token_art: self.token_art.clone(),
        }
    }

    /// Install a copy source's display routing on the LIVE fields only. Used by
    /// the Layer-1 `CopyValues` arm (CR 613.1a), where the layer pass resets the
    /// live fields from their baselines on every recomputation, so the baseline
    /// (`base_printed_ref`) must stay untouched.
    pub fn install_display_identity(&mut self, display: &DisplayIdentity) {
        self.display_source = display.display_source;
        self.printed_ref = display.printed_ref.clone();
        self.token_image_ref = display.token_image_ref.clone();
        self.token_art = display.token_art.clone();
    }

    /// Install a copy source's display routing as the object's BASE identity
    /// (the liminal copy-token path, CR 707.2: the token's own base is the
    /// copied values). Sets `display_source`, `printed_ref`/`base_printed_ref`
    /// and `token_image_ref`; deliberately leaves `token_art` alone, because a
    /// created copy-token derives its descriptor from its own base at
    /// injection (which reflects copy exceptions the source never had).
    pub fn install_display_identity_as_base(&mut self, display: &DisplayIdentity) {
        self.display_source = display.display_source;
        self.printed_ref = display.printed_ref.clone();
        self.base_printed_ref = display.printed_ref.clone();
        self.token_image_ref = display.token_image_ref.clone();
    }
}

/// CR 702.xxx: Prepared-permanent marker payload (Strixhaven).
///
/// Carried as `GameObject::prepared: Option<PreparedState>`. `Some(_)` means
/// the permanent is currently prepared and its controller may cast a copy of
/// its prepare-spell face; `None` means not prepared. The struct is
/// intentionally empty — extensibility (e.g. "prepared since turn N" for
/// future card support) is preserved without promoting the current encoding
/// to a bool. Assign full CR number when WotC publishes SOS CR update.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PreparedState;

/// CR 702.103b: Bestow form marker — `Some(_)` while this object has the
/// type-changing effect that turns it into an Aura with "enchant creature".
/// Parallels `PreparedState` — a typed struct in `Option` instead of bare `bool`.
///
/// CR 205.1a: a bestowed Aura is not a creature, so the creature types of its
/// printed face are removed while it is bestowed. The form rewrites
/// `base_card_types` directly (the stack is not layered), so the removed
/// subtypes are recorded here and restored by `revert_bestow_aura_form` when
/// the object ceases to be bestowed (CR 702.103e-g). Like `CleaveFormState`,
/// the payload captures what the revert must restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BestowFormState {
    /// The creature-set subtypes removed from `base_card_types` by the form,
    /// in printed order. Empty for a legacy marker and for a face with none.
    #[serde(default)]
    pub removed_creature_subtypes: Vec<String>,
}

/// CR 702.140a-c: Mutate form marker — `Some(_)` while this object is a
/// mutating creature spell on the stack (cast for its mutate cost). Parallels
/// `PreparedState`: an empty typed marker (not a bool) set when the mutate
/// cost is paid (`apply_mutate_form`) and cleared by `revert_mutate_form` when
/// the spell's target is illegal at resolution (CR 702.140b) so the spell
/// resolves as a plain creature spell. It does NOT persist onto the merged
/// permanent — the merge identity lives in `GameObject::merged_components`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MutateFormState;

/// Serde adapter for presence-only unit markers stored in optional fields.
///
/// The owning fields retain `#[serde(default)]` so an absent field restores as
/// `None`, while a present legacy `null` reaches this adapter and restores the
/// marker. Canonical serialization omits `None` through the fields'
/// `skip_serializing_if` attributes and represents `Some(_)` as `true`.
///
/// This adapter must not be used for markers that carry payload. Adding payload
/// requires a deliberately versioned wire representation rather than silently
/// discarding it behind this presence bit (see `bestow_form_serde`).
mod unit_marker_option_serde {
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<T, S>(value: &Option<T>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_bool(value.is_some())
    }

    pub(super) fn deserialize<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
    where
        T: Default,
        D: Deserializer<'de>,
    {
        match Option::<bool>::deserialize(deserializer)? {
            Some(true) | None => Ok(Some(T::default())),
            Some(false) => Ok(None),
        }
    }
}

/// Serde adapter for `GameObject::bestow_form`, the one marker with payload.
///
/// Wire shapes: `Some` with an empty payload is the legacy-canonical bool `true`
/// (so states saved before the payload existed, and payload-free forms, are
/// unchanged); `Some` with a non-empty payload is the struct object. On read,
/// `null` / `true` restore an empty payload (a legacy marker: the old engine
/// never removed creature subtypes, so there is nothing to restore), `false`
/// restores `None`, and an object restores its payload.
mod bestow_form_serde {
    use super::BestowFormState;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize)]
    #[serde(untagged)]
    enum WireOut<'a> {
        Flag(bool),
        Payload(&'a BestowFormState),
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum WireIn {
        Flag(Option<bool>),
        Payload(BestowFormState),
    }

    pub(super) fn serialize<S>(
        value: &Option<BestowFormState>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(form) if !form.removed_creature_subtypes.is_empty() => {
                WireOut::Payload(form).serialize(serializer)
            }
            other => WireOut::Flag(other.is_some()).serialize(serializer),
        }
    }

    pub(super) fn deserialize<'de, D>(deserializer: D) -> Result<Option<BestowFormState>, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(match WireIn::deserialize(deserializer)? {
            WireIn::Flag(Some(false)) => None,
            WireIn::Flag(Some(true) | None) => Some(BestowFormState::default()),
            WireIn::Payload(form) => Some(form),
        })
    }
}

/// Serde adapter for `GameObject::damage_assignment_basis`.
///
/// The current field serializes as a [`DamageAssignmentBasis`] value. Legacy
/// saves carried the toughness rule as `assigns_damage_from_toughness: true`
/// (aliased onto this field); the untagged input accepts both the basis value
/// and that legacy boolean. SAVED-GAME MIGRATION
/// (LEGACY_ASSIGN_DAMAGE_FROM_TOUGHNESS_2026Q4): remove with the tag alias in
/// `phase-ast`; see `docs/LEGACY-COMPAT.md`.
mod damage_assignment_basis_serde {
    use super::DamageAssignmentBasis;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum WireIn {
        Basis(DamageAssignmentBasis),
        LegacyFlag(bool),
    }

    pub(super) fn serialize<S>(
        value: &Option<DamageAssignmentBasis>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        value.serialize(serializer)
    }

    pub(super) fn deserialize<'de, D>(
        deserializer: D,
    ) -> Result<Option<DamageAssignmentBasis>, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(match Option::<WireIn>::deserialize(deserializer)? {
            Some(WireIn::Basis(basis)) => Some(basis),
            Some(WireIn::LegacyFlag(true)) => Some(DamageAssignmentBasis::Toughness),
            Some(WireIn::LegacyFlag(false)) | None => None,
        })
    }
}

/// CR 713.1c / CR 731.2: Which merge keyword built a merged permanent.
/// Disambiguates Meld (cannot transform — CR 713.1c) from Mutate, which
/// `merged_components.len()` alone cannot, since a two-creature mutate also
/// has `len() == 2`. The transform guard (CR 713.1c) keys on
/// `Some(MergeKind::Meld)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeKind {
    Mutate,
    Meld,
    Augment,
}

/// CR 702.160a: Prototype form marker — `Some(_)` means this object was cast
/// prototyped and should use the secondary power, toughness, and mana cost
/// characteristics while it is a spell or permanent on the battlefield.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrototypeFormState {
    pub mana_cost: ManaCost,
    pub power: i32,
    pub toughness: i32,
    pub colors: Vec<ManaColor>,
}

/// Oathbreaker RC: command-zone role marker for a signature spell.
///
/// A signature spell is an instant or sorcery that starts in the command zone,
/// uses commander-tax accounting, may be cast only while its owner's
/// Oathbreaker is controlled on the battlefield, and gets the same zone-return
/// treatment as other command-zone leaders. Stored as a typed marker to avoid
/// proliferating bare role booleans on `GameObject`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SignatureSpellState {}

/// CR 702.148a-b + CR 612: Cleave form marker — `Some(_)` while this object's
/// cleave text-changing effect is live (the spell was cast for its cleave cost
/// and the bracket-removed ability set is currently installed on the object).
///
/// A cleave revert restores the captured snapshot of the four ability classes
/// as they were before the text-changing effect installed a separately parsed
/// ability set. This struct carries that snapshot so `apply_zone_exit_cleanup`
/// can restore it when the spell leaves the stack (CR 702.148a: the abilities
/// function only while the spell is on the stack). Like `BestowFormState`, it
/// stores the restoration payload in a typed `Option`, never a bool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleaveFormState {
    pub abilities: Arc<Vec<AbilityDefinition>>,
    pub triggers: Definitions<TriggerEntry>,
    pub statics: Definitions<StaticDefinition>,
    pub replacements: Definitions<ReplacementDefinition>,
    pub base_abilities: Arc<Vec<AbilityDefinition>>,
    pub base_triggers: Arc<Vec<TriggerDefinition>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base_trigger_printed_origins: Vec<Option<TriggerPrintedOrigin>>,
    pub trigger_base_set_instance: TriggerBaseSetInstanceRef,
    pub next_trigger_base_set_instance: u64,
    pub base_statics: Arc<Vec<StaticDefinition>>,
    pub base_replacements: Arc<Vec<ReplacementDefinition>>,
}

/// CR 702.26b / CR 702.26c: Whether a permanent is phased in (normal) or
/// phased out (treated as though it doesn't exist). CR 702.26d: the phasing
/// event doesn't change the object's zone — status is the sole encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(tag = "status")]
pub enum PhaseStatus {
    #[default]
    PhasedIn,
    /// CR 702.26g: A phased-out permanent remembers how it phased out so it
    /// phases back in correctly. Indirectly-phased objects don't phase in on
    /// their own — they ride along with the host they were attached to.
    PhasedOut { cause: PhaseOutCause },
}

impl PhaseStatus {
    pub fn is_phased_in(&self) -> bool {
        matches!(self, PhaseStatus::PhasedIn)
    }

    pub fn is_phased_out(&self) -> bool {
        matches!(self, PhaseStatus::PhasedOut { .. })
    }
}

/// CR 702.26g: How a permanent came to be phased out. Determines whether it
/// phases back in on its own (direct) or alongside the host it was attached
/// to (indirect).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PhaseOutCause {
    /// Phased out via the phasing keyword or an explicit "phase out" effect.
    Directly,
    /// Phased out because an attached-to permanent phased out. CR 702.26g:
    /// won't phase in alone — phases in with its host.
    Indirectly,
}

/// CR 720.3a + CR 720.3b: a permanent's designation and its own "To solve" condition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseState {
    pub is_solved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solve_condition: Option<Arc<SolveCondition>>,
}

/// CR 709.5: where a Room object's door assignment comes from as it enters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RoomDoorAssignment {
    /// CR 709.5 + CR 709.5d: a Room card's own printed halves. Entry assigns each
    /// unassigned definition to the live face's door and installs the other half's text.
    PrintedHalves,
    /// CR 707.2 + CR 709.5: the object's base is copiable values, which already say which
    /// half each characteristic is in. Entry assigns nothing; a definition they leave
    /// unassigned is in neither half — an ability the copy gained (CR 707.9a).
    CopiableValues,
}

/// CR 709.5c: Unlocked designations carried by a Room permanent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomUnlockState {
    #[serde(default)]
    pub left_unlocked: bool,
    #[serde(default)]
    pub right_unlocked: bool,
}

impl RoomUnlockState {
    pub fn is_unlocked(&self, door: RoomDoor) -> bool {
        match door {
            RoomDoor::Left => self.left_unlocked,
            RoomDoor::Right => self.right_unlocked,
        }
    }

    pub fn unlock(&mut self, door: RoomDoor) -> RoomUnlockOutcome {
        let was_unlocked = self.is_unlocked(door);
        let was_fully_unlocked = self.left_unlocked && self.right_unlocked;
        match door {
            RoomDoor::Left => self.left_unlocked = true,
            RoomDoor::Right => self.right_unlocked = true,
        }
        RoomUnlockOutcome {
            changed: !was_unlocked,
            fully_unlocked: !was_fully_unlocked && self.left_unlocked && self.right_unlocked,
        }
    }

    /// CR 709.5g: To lock a half, remove its unlocked designation. Returns
    /// whether the designation was actually removed (false if it was already
    /// locked). Mirror of [`unlock`], but no fully-unlocked outcome exists —
    /// locking only ever removes a designation.
    pub fn lock(&mut self, door: RoomDoor) -> bool {
        let was_unlocked = self.is_unlocked(door);
        match door {
            RoomDoor::Left => self.left_unlocked = false,
            RoomDoor::Right => self.right_unlocked = false,
        }
        was_unlocked
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoomUnlockOutcome {
    pub changed: bool,
    pub fully_unlocked: bool,
}

/// CR 114: Display-only provenance for an emblem — the name and printed-card
/// reference of the source that created it (e.g. the planeswalker whose
/// ultimate ability made the emblem). This is deliberately NOT the emblem's
/// own `printed_ref`: an emblem is neither a card nor a permanent (CR 114.5),
/// and setting `printed_ref` would make the layer system treat the emblem as
/// represented by that card and leak its types/P-T/abilities. This field is
/// purely presentational — the client uses it to render the emblem as a small
/// chip bearing the source's art crop and a "from <name>" label, mirroring
/// MTG Arena's emblem display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmblemSource {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printed_ref: Option<PrintedCardRef>,
    /// The source card's printing, rendered on the emblem chip. Display-only: CR 203.1 +
    /// CR 206.1, a printing has no effect on game play, so no rules or AI path reads it.
    /// Absent from the wire when empty.
    #[serde(default, skip_serializing_if = "DisplayOnly::is_none")]
    pub printing: DisplayOnly<Option<SharedPrinting>>,
}

/// CR 607.1d + CR 607.5 + CR 400.7: an emblem's pairing identity — the exact
/// object that created it and the copiable-value set of the ability that
/// created it. Only exiles made by that object's characteristic abilities of
/// the same set are "exiled with" it for the emblem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LinkedAbilitySource {
    pub creator: ObjectIncarnationRef,
    pub characteristic_set: CharacteristicSetRef,
}

/// CR 607.2a + CR 607.5: the characteristic occurrence within the supplying set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum CharacteristicTriggerSlot {
    Printed {
        base_set: TriggerBaseSetInstanceRef,
        printed_index: usize,
    },
    CopiedValue {
        copied_slot: usize,
    },
}

impl CharacteristicTriggerSlot {
    pub(super) fn from_occurrence(occurrence: &TriggerDefinitionOccurrenceRef) -> Option<Self> {
        match occurrence {
            TriggerDefinitionOccurrenceRef::Printed {
                base_set,
                printed_index,
            } => Some(Self::Printed {
                base_set: *base_set,
                printed_index: *printed_index,
            }),
            TriggerDefinitionOccurrenceRef::CopiedValue {
                copied_slot,
                printed_origin: Some(_),
                ..
            } => Some(Self::CopiedValue {
                copied_slot: *copied_slot,
            }),
            TriggerDefinitionOccurrenceRef::CopiedValue {
                printed_origin: None,
                ..
            }
            | TriggerDefinitionOccurrenceRef::KeywordCompanion { .. }
            | TriggerDefinitionOccurrenceRef::CopyRetained { .. }
            | TriggerDefinitionOccurrenceRef::Granted { .. }
            | TriggerDefinitionOccurrenceRef::ExpandedGrant { .. }
            | TriggerDefinitionOccurrenceRef::Unmaterialized => None,
        }
    }
}

/// CR 607.2d: a permanent's answer to its linked "As this enters, choose a
/// color", read by the ability linked to it ("of the chosen color").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkedColor {
    /// The answer, and the ability set whose choice it answered (CR 607.5).
    Chosen {
        color: ManaColor,
        set: CharacteristicSetRef,
    },
    /// CR 607.5a: no choice was made, so the chosen color is undefined.
    Undefined,
    /// The permanent has no record although a color was or should have been
    /// chosen: it was loaded from a save written before this record existed, or it
    /// entered in a way that does not ask for the color yet (conjured, or as a
    /// token copy that enters with counters). The linked ability ignores the
    /// color, as it did before the record existed.
    /// Written as a missing key.
    Legacy,
}

impl LinkedColor {
    fn legacy() -> Self {
        Self::Legacy
    }

    fn is_legacy(&self) -> bool {
        *self == Self::Legacy
    }
}

/// CR 607.2a: older links carry the characteristic pair alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedExileSupplier {
    #[serde(flatten)]
    pub pair: LinkedAbilitySource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<CharacteristicTriggerSlot>,
}

impl From<LinkedAbilitySource> for PairedExileSupplier {
    fn from(pair: LinkedAbilitySource) -> Self {
        Self { pair, slot: None }
    }
}

/// CR 607.5 + CR 201.5b: identity of the grant effect or donor acquisition
/// shared by a pair of acquired linked abilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum GrantedExileOrigin {
    /// Static donor-acquisition grant (e.g. Myr Welder imprinting Shell of the
    /// Last Kappa): abilities acquired from the same `provider` share this origin.
    Provider(ObjectIncarnationRef),
    /// Transient same-effect grant (e.g. Grell Philosopher until end of turn):
    /// abilities installed by the same `continuous_effect_id` share this origin;
    /// a later separate grant of the same donor receives a new id.
    TransientEffect(u64),
}

/// CR 607.1 + CR 607.5 + CR 613.1f: known provenance of a linked exile.
/// Layer-6 grants (`Granted` and `GrantedFrom`) are foreign to every
/// characteristic pair and are never mirrored to an emblem. `GrantedFrom`
/// preserves the `(recipient, origin)` acquisition identity so linked
/// abilities acquired together from the same donor or transient effect
/// (CR 607.5 + CR 201.5b, e.g. Myr Welder imprinting Shell of the Last Kappa
/// or Grell Philosopher granting Shell's abilities until end of turn) pair
/// with each other while staying foreign to the recipient's own abilities and
/// to separate grants of the same donor.
/// Printed self-grants (CR 607.1a) remain `Granted` for emblem attribution and
/// carry their object's characteristic pair separately on `AbilityContext` for
/// activated linked-exile cast reads. A tracked exile from a runtime slot
/// classified as granted (such as equip or cycling) records `Granted`.
///
/// `PartialEq`/`Eq` exist only because the containing link types derive `Eq`;
/// two `Granted` suppliers are equal but don't establish a strict pair.
/// Use [`ExileSupplier::pairs_with`] for strict pairing. Latched and LKI
/// trigger reads apply a separate compatibility fallback
/// (`pair_compatible` in `game/players.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum ExileSupplier {
    Paired(PairedExileSupplier),
    Granted,
    GrantedFrom {
        recipient: ObjectIncarnationRef,
        origin: GrantedExileOrigin,
    },
}

impl ExileSupplier {
    /// CR 607.5: whether this supplier came from any layer-6 grant (generic or
    /// acquired from a donor or transient grant effect).
    pub fn is_granted(self) -> bool {
        matches!(self, Self::Granted | Self::GrantedFrom { .. })
    }

    /// CR 607.1 + CR 607.5: strict pairing requires the same characteristic pair
    /// or the same `(recipient, origin)` acquisition.
    pub(crate) fn pairs_with(self, reader: Self) -> bool {
        use ExileSupplier::{Granted, GrantedFrom, Paired};

        match (self, reader) {
            (Paired(supplier), Paired(reader)) => supplier.pair == reader.pair,
            (
                GrantedFrom {
                    recipient: s_rec,
                    origin: s_origin,
                },
                GrantedFrom {
                    recipient: r_rec,
                    origin: r_origin,
                },
            ) => s_rec == r_rec && s_origin == r_origin,
            (Granted, _)
            | (_, Granted)
            | (GrantedFrom { .. }, Paired(_))
            | (Paired(_), GrantedFrom { .. }) => false,
        }
    }
}

/// CR 702.16p: Start-time attachment exemption captured for one continuous
/// protection modification and host (see [`ProtectionStartKey`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtectionStartSnapshot {
    pub resolved_quality: crate::types::keywords::ProtectionTarget,
    pub attachment_ids: Vec<ObjectId>,
}

/// CR 702.16p: the protection effect a start snapshot belongs to, held on the
/// object that has the static: the grant occurrence, its protection
/// modification, and the exact host incarnation the effect started applying
/// to. A granted static is named by its producer, not the slot it is
/// installed in, and a source's own static keeps its index because installed
/// grants follow every own static (`ProtectionGrantOccurrence::Static`). So
/// the snapshot survives other grants starting or ending, and a host that
/// re-enters (CR 400.7) starts a new one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ProtectionStartKey {
    pub occurrence: crate::types::layers::ProtectionGrantOccurrence,
    pub mod_index: usize,
    pub host: ObjectIncarnationRef,
}

/// The pre-occurrence snapshot key older saves carry:
/// `(static_definitions index, modifications index, host object id)`. Read only
/// to migrate (see `GameObject::legacy_protection_start_exempt_attachments`).
pub type LegacyProtectionStartKey = (usize, usize, ObjectId);

/// CR 702.16p: one ridered protection effect the last layer pass applied to
/// this object, whether or not a later effect removed the protection. The
/// start-snapshot refresh reads these after the pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectionStartGrant {
    /// The object that has the static, which holds the snapshot.
    pub source: ObjectId,
    pub key: ProtectionStartKey,
    pub resolved_quality: crate::types::keywords::ProtectionTarget,
}

pub use crate::types::layers::ProtectionRiderGrant;

/// CR 702.16m + CR 613.1f: one protection instance the layer pass left on this
/// object. `keywords` deduplicates redundant instances (CR 702.16m); this list
/// keeps each contributor so an attachment is exempt only when every surviving
/// instance of the matching quality exempts it (CR 702.16n).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectionProvenance {
    pub quality: crate::types::keywords::ProtectionTarget,
    /// `None` = an instance with no rider: printed or copiable, transient,
    /// retained-other-abilities, or from a static without a rider.
    pub rider: Option<ProtectionRiderGrant>,
}

/// Stable art family name for one printed keyword.
///
/// Separate from [`Keyword::kind`]: `kind()` collapses ~60 recognized
/// variants (Toxic, Storm, Echo, ...) to the catch-all `KeywordKind::Unknown`,
/// which would conflate distinct bodies into one bogus family. Every
/// recognized variant spells its own family here; only a truly unknown
/// keyword carries its raw payload. Deliberately exhaustive with no
/// wildcard (same maintenance contract as `kind()`): adding a `Keyword`
/// variant fails compilation here until the author names its art family.
fn art_keyword_family_name(keyword: &Keyword) -> String {
    match keyword {
        Keyword::Flying => "Flying".to_owned(),
        Keyword::FirstStrike => "FirstStrike".to_owned(),
        Keyword::DoubleStrike => "DoubleStrike".to_owned(),
        Keyword::Trample => "Trample".to_owned(),
        Keyword::TrampleOverPlaneswalkers => "TrampleOverPlaneswalkers".to_owned(),
        Keyword::Deathtouch => "Deathtouch".to_owned(),
        Keyword::Lifelink => "Lifelink".to_owned(),
        Keyword::Vigilance => "Vigilance".to_owned(),
        Keyword::Haste => "Haste".to_owned(),
        Keyword::Reach => "Reach".to_owned(),
        Keyword::Defender => "Defender".to_owned(),
        Keyword::Menace => "Menace".to_owned(),
        Keyword::Indestructible => "Indestructible".to_owned(),
        Keyword::Hexproof | Keyword::HexproofFrom(_) => "Hexproof".to_owned(),
        Keyword::Shroud => "Shroud".to_owned(),
        Keyword::Flash => "Flash".to_owned(),
        Keyword::Fear => "Fear".to_owned(),
        Keyword::Intimidate => "Intimidate".to_owned(),
        Keyword::Skulk => "Skulk".to_owned(),
        Keyword::Shadow => "Shadow".to_owned(),
        Keyword::Horsemanship => "Horsemanship".to_owned(),
        Keyword::Wither => "Wither".to_owned(),
        Keyword::Infect => "Infect".to_owned(),
        Keyword::Afflict(_) => "Afflict".to_owned(),
        Keyword::StartingIntensity(_) => "StartingIntensity".to_owned(),
        Keyword::Prowess => "Prowess".to_owned(),
        Keyword::Undying => "Undying".to_owned(),
        Keyword::Persist => "Persist".to_owned(),
        Keyword::Cascade => "Cascade".to_owned(),
        Keyword::Exalted => "Exalted".to_owned(),
        Keyword::Flanking => "Flanking".to_owned(),
        Keyword::Evolve => "Evolve".to_owned(),
        Keyword::Extort => "Extort".to_owned(),
        Keyword::Exploit => "Exploit".to_owned(),
        Keyword::Explore => "Explore".to_owned(),
        Keyword::Ascend => "Ascend".to_owned(),
        Keyword::Storied => "Storied".to_owned(),
        Keyword::StartYourEngines => "StartYourEngines".to_owned(),
        Keyword::Dredge(_) => "Dredge".to_owned(),
        Keyword::Modular(_) => "Modular".to_owned(),
        Keyword::Renown(_) => "Renown".to_owned(),
        Keyword::Graft(_) => "Graft".to_owned(),
        Keyword::Fabricate(_) => "Fabricate".to_owned(),
        Keyword::Annihilator(_) => "Annihilator".to_owned(),
        Keyword::Bushido(_) => "Bushido".to_owned(),
        Keyword::Frenzy(_) => "Frenzy".to_owned(),
        Keyword::Tribute(_) => "Tribute".to_owned(),
        Keyword::Soulbond => "Soulbond".to_owned(),
        Keyword::BandsWithOther(_) => "BandsWithOther".to_owned(),
        Keyword::Unearth(_) => "Unearth".to_owned(),
        Keyword::Convoke => "Convoke".to_owned(),
        Keyword::Waterbend => "Waterbend".to_owned(),
        Keyword::Delve => "Delve".to_owned(),
        Keyword::Devoid => "Devoid".to_owned(),
        Keyword::Changeling => "Changeling".to_owned(),
        Keyword::Phasing => "Phasing".to_owned(),
        Keyword::Battlecry => "Battlecry".to_owned(),
        Keyword::Decayed => "Decayed".to_owned(),
        Keyword::Unleash => "Unleash".to_owned(),
        Keyword::Riot => "Riot".to_owned(),
        Keyword::Afterlife(_) => "Afterlife".to_owned(),
        Keyword::Enchant(_) => "Enchant".to_owned(),
        Keyword::EtbCounter { .. } => "EtbCounter".to_owned(),
        Keyword::Reconfigure(_) => "Reconfigure".to_owned(),
        Keyword::LivingWeapon => "LivingWeapon".to_owned(),
        Keyword::JobSelect => "JobSelect".to_owned(),
        Keyword::TotemArmor => "TotemArmor".to_owned(),
        Keyword::Bestow(_) => "Bestow".to_owned(),
        Keyword::Embalm(_) => "Embalm".to_owned(),
        Keyword::Eternalize(_) => "Eternalize".to_owned(),
        Keyword::Fading(_) => "Fading".to_owned(),
        Keyword::Vanishing(_) => "Vanishing".to_owned(),
        Keyword::Protection(_) => "Protection".to_owned(),
        Keyword::Kicker(_) => "Kicker".to_owned(),
        Keyword::Cycling(_) => "Cycling".to_owned(),
        Keyword::Typecycling { .. } => "Typecycling".to_owned(),
        Keyword::Flashback(_) => "Flashback".to_owned(),
        Keyword::Retrace => "Retrace".to_owned(),
        Keyword::Ward(_) => "Ward".to_owned(),
        Keyword::Equip(_) => "Equip".to_owned(),
        Keyword::Landwalk(_) => "Landwalk".to_owned(),
        Keyword::Rampage(_) => "Rampage".to_owned(),
        Keyword::Absorb(_) => "Absorb".to_owned(),
        Keyword::Crew { .. } => "Crew".to_owned(),
        Keyword::Partner(PartnerType::DoctorsCompanion) => "Doctor".to_owned(),
        Keyword::Partner(PartnerType::ChooseABackground) => "Background".to_owned(),
        Keyword::Partner(_) => "Partner".to_owned(),
        Keyword::Companion(_) => "Companion".to_owned(),
        Keyword::CommanderNinjutsu(_) => "CommanderNinjutsu".to_owned(),
        Keyword::Ninjutsu(_) => "Ninjutsu".to_owned(),
        Keyword::Sneak(_) => "Sneak".to_owned(),
        Keyword::Mutate(_) => "Mutate".to_owned(),
        Keyword::Escape(_) => "Escape".to_owned(),
        Keyword::Morph(_) => "Morph".to_owned(),
        Keyword::Megamorph(_) => "Megamorph".to_owned(),
        Keyword::Madness(_) => "Madness".to_owned(),
        Keyword::Disguise(_) => "Disguise".to_owned(),
        Keyword::Mayhem(_) => "Mayhem".to_owned(),
        Keyword::Suspend { .. } => "Suspend".to_owned(),
        Keyword::Blitz(_) => "Blitz".to_owned(),
        Keyword::Disturb(_) => "Disturb".to_owned(),
        Keyword::Foretell(_) => "Foretell".to_owned(),
        Keyword::Miracle(_) => "Miracle".to_owned(),
        Keyword::Plot(_) => "Plot".to_owned(),
        Keyword::Gift(_) => "Gift".to_owned(),
        Keyword::Outlast(_) => "Outlast".to_owned(),
        Keyword::Dash(_) => "Dash".to_owned(),
        Keyword::Craft { .. } => "Craft".to_owned(),
        Keyword::Harmonize(_) => "Harmonize".to_owned(),
        Keyword::Warp(_) => "Warp".to_owned(),
        Keyword::Devour { .. } => "Devour".to_owned(),
        Keyword::Offspring(_) => "Offspring".to_owned(),
        Keyword::Splice { .. } => "Splice".to_owned(),
        Keyword::Bargain => "Bargain".to_owned(),
        Keyword::Sunburst => "Sunburst".to_owned(),
        Keyword::Champion(_) => "Champion".to_owned(),
        Keyword::Training => "Training".to_owned(),
        Keyword::Assist => "Assist".to_owned(),
        Keyword::Augment => "Augment".to_owned(),
        Keyword::Aftermath => "Aftermath".to_owned(),
        Keyword::JumpStart => "JumpStart".to_owned(),
        Keyword::Cipher => "Cipher".to_owned(),
        Keyword::Transmute(_) => "Transmute".to_owned(),
        Keyword::Transfigure(_) => "Transfigure".to_owned(),
        Keyword::Cleave(_) => "Cleave".to_owned(),
        Keyword::Undaunted => "Undaunted".to_owned(),
        Keyword::Station => "Station".to_owned(),
        Keyword::Paradigm => "Paradigm".to_owned(),
        Keyword::Replicate(_) => "Replicate".to_owned(),
        Keyword::Awaken { .. } => "Awaken".to_owned(),
        Keyword::ForMirrodin => "ForMirrodin".to_owned(),
        Keyword::MoreThanMeetsTheEye(_) => "MoreThanMeetsTheEye".to_owned(),
        Keyword::Freerunning(_) => "Freerunning".to_owned(),
        Keyword::Increment => "Increment".to_owned(),
        Keyword::Firebending(_) => "Firebending".to_owned(),
        Keyword::Specialize(_) => "Specialize".to_owned(),
        Keyword::Offering(_) => "Offering".to_owned(),
        Keyword::Escalate(_) => "Escalate".to_owned(),
        Keyword::Recover(_) => "Recover".to_owned(),
        Keyword::Fuse => "Fuse".to_owned(),
        Keyword::Unknown(payload) => payload.clone(),
        Keyword::Affinity(_) => "Affinity".to_owned(),
        Keyword::Amplify(_) => "Amplify".to_owned(),
        Keyword::Backup(_) => "Backup".to_owned(),
        Keyword::Banding => "Banding".to_owned(),
        Keyword::Bloodthirst(_) => "Bloodthirst".to_owned(),
        Keyword::Buyback(_) => "Buyback".to_owned(),
        Keyword::Casualty(_) => "Casualty".to_owned(),
        Keyword::Compleated => "Compleated".to_owned(),
        Keyword::Conspire => "Conspire".to_owned(),
        Keyword::CumulativeUpkeep(_) => "CumulativeUpkeep".to_owned(),
        Keyword::Daybound => "Daybound".to_owned(),
        Keyword::Demonstrate => "Demonstrate".to_owned(),
        Keyword::Dethrone => "Dethrone".to_owned(),
        Keyword::Discover(_) => "Discover".to_owned(),
        Keyword::DoubleTeam => "DoubleTeam".to_owned(),
        Keyword::Echo(_) => "Echo".to_owned(),
        Keyword::Emerge(_) => "Emerge".to_owned(),
        Keyword::Encore(_) => "Encore".to_owned(),
        Keyword::Enlist => "Enlist".to_owned(),
        Keyword::Entwine(_) => "Entwine".to_owned(),
        Keyword::Epic => "Epic".to_owned(),
        Keyword::Evoke(_) => "Evoke".to_owned(),
        Keyword::Fortify(_) => "Fortify".to_owned(),
        Keyword::Gravestorm => "Gravestorm".to_owned(),
        Keyword::Haunt => "Haunt".to_owned(),
        Keyword::Hideaway(_) => "Hideaway".to_owned(),
        Keyword::Impending { .. } => "Impending".to_owned(),
        Keyword::Improvise => "Improvise".to_owned(),
        Keyword::Ingest => "Ingest".to_owned(),
        Keyword::LevelUp(_) => "LevelUp".to_owned(),
        Keyword::LivingMetal => "LivingMetal".to_owned(),
        Keyword::Melee => "Melee".to_owned(),
        Keyword::Mentor => "Mentor".to_owned(),
        Keyword::Mobilize(_) => "Mobilize".to_owned(),
        Keyword::Myriad => "Myriad".to_owned(),
        Keyword::Nightbound => "Nightbound".to_owned(),
        Keyword::Overload(_) => "Overload".to_owned(),
        Keyword::Poisonous(_) => "Poisonous".to_owned(),
        Keyword::Prototype { .. } => "Prototype".to_owned(),
        Keyword::Provoke => "Provoke".to_owned(),
        Keyword::Prowl(_) => "Prowl".to_owned(),
        Keyword::Ravenous => "Ravenous".to_owned(),
        Keyword::ReadAhead => "ReadAhead".to_owned(),
        Keyword::Rebound => "Rebound".to_owned(),
        Keyword::Reinforce { .. } => "Reinforce".to_owned(),
        Keyword::Ripple(_) => "Ripple".to_owned(),
        Keyword::Saddle(_) => "Saddle".to_owned(),
        Keyword::Teamwork(_) => "Teamwork".to_owned(),
        Keyword::Scavenge(_) => "Scavenge".to_owned(),
        Keyword::Soulshift(_) => "Soulshift".to_owned(),
        Keyword::Spectacle(_) => "Spectacle".to_owned(),
        Keyword::SplitSecond => "SplitSecond".to_owned(),
        Keyword::Spree => "Spree".to_owned(),
        Keyword::Tiered => "Tiered".to_owned(),
        Keyword::Squad(_) => "Squad".to_owned(),
        Keyword::Storm => "Storm".to_owned(),
        Keyword::Surge(_) => "Surge".to_owned(),
        Keyword::Totem => "Totem".to_owned(),
        Keyword::Toxic(_) => "Toxic".to_owned(),
        Keyword::WebSlinging(_) => "WebSlinging".to_owned(),
    }
}

// Derivation-event counter for the allocation/reuse discrimination test:
// incremented on every intrinsic-descriptor materialization so tests can
// prove ordinary layer passes reuse live state. Thread-local so concurrently
// running tests cannot contribute to another test's measured interval. Test/support only.
#[cfg(any(test, feature = "test-support"))]
std::thread_local! {
    static TOKEN_ART_DERIVATION_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Reset the derivation counter. Test/support only.
#[cfg(any(test, feature = "test-support"))]
pub fn reset_token_art_derivation_count() {
    TOKEN_ART_DERIVATION_COUNT.with(|count| count.set(0));
}

/// Read the derivation counter. Test/support only.
#[cfg(any(test, feature = "test-support"))]
pub fn token_art_derivation_count() -> usize {
    TOKEN_ART_DERIVATION_COUNT.with(std::cell::Cell::get)
}

/// CR 120.2a / CR 120.2b: which kinds of damage this permanent has dealt since
/// it entered the battlefield (CR 400.7). Two monotone latches (a source can
/// have dealt both); `DamageKindFilter::Any` is their union. Written only by the
/// damage-history authority (`ledger::apply_resolved_ledger_edit`'s
/// `DamageDealt` arm, shared by live and replayed records) for
/// battlefield sources, on a nonzero amount actually dealt (CR 120.8); cleared
/// only by `GameObject::retire_dealt_damage_kinds`, which
/// `GameObject::reset_for_battlefield_exit` calls and which
/// `zones::retire_damage_history_on_zone_change` (the state-level owner, live
/// cleanup and zone-command replay) also calls.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DealtDamageKinds {
    #[serde(default, skip_serializing_if = "is_false")]
    combat: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    noncombat: bool,
}

impl DealtDamageKinds {
    /// True when no damage of either kind has been recorded.
    pub fn is_empty(&self) -> bool {
        !self.combat && !self.noncombat
    }

    /// Records one nonzero damage event of the given kind (CR 120.2a combat /
    /// CR 120.2b noncombat). Returns true when this changed the latch state.
    pub(crate) fn record(&mut self, is_combat: bool) -> bool {
        let slot = if is_combat {
            &mut self.combat
        } else {
            &mut self.noncombat
        };
        !std::mem::replace(slot, true)
    }

    /// True when `record(is_combat)` would change the latch state (the kind's
    /// slot is not yet set). Lets the damage-history authority skip a mutable
    /// borrow — and the copy-on-write unshare it implies — on a repeat hit.
    pub(crate) fn would_record(&self, is_combat: bool) -> bool {
        if is_combat {
            !self.combat
        } else {
            !self.noncombat
        }
    }

    /// True when damage of the selected `kind` has been recorded.
    pub fn has(&self, kind: DamageKindFilter) -> bool {
        match kind {
            DamageKindFilter::Any => !self.is_empty(),
            DamageKindFilter::CombatOnly => self.combat,
            DamageKindFilter::NoncombatOnly => self.noncombat,
        }
    }
}

/// CR 601.2a + CR 400.1: the zone a cast starts from, together with that
/// zone's owner. Each player has their own library, hand and graveyard
/// (CR 400.1), and an object there is in its owner's zone (CR 400.3), so an
/// origin restriction scoped to "your graveyard" (CR 109.5) needs both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CastOrigin {
    pub zone: Zone,
    pub zone_owner: PlayerId,
}

impl CastOrigin {
    /// The origin of a cast of `obj` from where it is now.
    pub fn of(obj: &GameObject) -> Self {
        Self {
            zone: obj.zone,
            zone_owner: obj.owner,
        }
    }

    /// CR 707.12: A copy of a card is created in the original's zone and cast
    /// from there. When synthesized physically in `Zone::Exile`, `copied_from_zone`
    /// records the logical cast origin (zone + zone owner); all non-copy objects
    /// fall back to their current `(zone, owner)`.
    pub fn effective(obj: &GameObject) -> Self {
        obj.copied_from_zone.unwrap_or_else(|| Self::of(obj))
    }
}

#[derive(Debug, Clone, Default)]
pub struct KeywordOrigins(KeywordOriginState);

#[derive(Debug, Clone, Default)]
enum KeywordOriginState {
    #[default]
    Uncaptured,
    /// The captured prefix is characteristic. A direct append cannot extend
    /// this proof. Removals and replacements must use the keyword helpers.
    OwnPrefix(usize),
    Tracked(Arc<TrackedKeywordOrigins>),
}

#[derive(Debug, Clone)]
struct TrackedKeywordOrigins {
    /// None until capture if a perpetual grant or another early writer ran.
    characteristic: Option<Vec<Keyword>>,
    /// One entry per inserted keyword instance, in insertion order.
    grants: Vec<KeywordGrant>,
}

pub(super) enum LiveKeywordOrigin {
    Characteristic,
    Granted(KeywordGrantSource),
    Unknown,
}

impl KeywordOrigins {
    pub(super) fn origin_at(
        &self,
        keywords: &[Keyword],
        index: usize,
        keyword: &Keyword,
    ) -> LiveKeywordOrigin {
        use LiveKeywordOrigin::*;

        match &self.0 {
            KeywordOriginState::Uncaptured => Unknown,
            KeywordOriginState::OwnPrefix(len) if index < *len => Characteristic,
            KeywordOriginState::OwnPrefix(_) => Granted(KeywordGrantSource::Unnamed),
            KeywordOriginState::Tracked(origins) => {
                let Some(characteristic) = &origins.characteristic else {
                    return Unknown;
                };
                let ordinal = keywords[..index]
                    .iter()
                    .filter(|seen| *seen == keyword)
                    .count();
                let own = characteristic.iter().filter(|own| *own == keyword).count();
                if ordinal < own {
                    Characteristic
                } else {
                    Granted(
                        origins
                            .grants
                            .iter()
                            .filter(|grant| &grant.keyword == keyword)
                            .nth(ordinal - own)
                            .map_or(KeywordGrantSource::Unnamed, |grant| grant.source),
                    )
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
struct KeywordGrant {
    keyword: Keyword,
    source: KeywordGrantSource,
}

#[derive(Debug, Clone, Copy)]
pub enum KeywordGrantSource {
    Object(ObjectIncarnationRef),
    Transient(u64),
    Unnamed,
    /// A legacy perpetual edit whose insertion is not known.
    Unknown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PerpetualKeywordOrigin {
    Added,
    AlreadyPresent,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PerpetualKeywordRecord {
    keyword: Keyword,
    origin: PerpetualKeywordOrigin,
}

fn perpetual_keywords(
    modification: &crate::types::ability::PerpetualModification,
) -> impl Iterator<Item = &Keyword> {
    use crate::types::ability::{PerpetualGrantModification, PerpetualModification};

    let (keywords, grants): (&[_], &[_]) = match modification {
        PerpetualModification::ModifyPowerToughness { keywords, .. }
        | PerpetualModification::GrantKeywords { keywords }
        | PerpetualModification::Become { keywords, .. } => (keywords, &[]),
        PerpetualModification::GrantAbility { modifications } => (&[], modifications),
        PerpetualModification::SetBasePowerToughness { .. }
        | PerpetualModification::ModifyCost { .. } => (&[], &[]),
    };
    keywords
        .iter()
        .chain(grants.iter().filter_map(|grant| match grant {
            PerpetualGrantModification::AddKeyword { keyword } => Some(keyword),
            PerpetualGrantModification::AddStaticMode { .. }
            | PerpetualGrantModification::GrantAbility { .. }
            | PerpetualGrantModification::GrantTrigger { .. } => None,
        }))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GameObject {
    pub id: ObjectId,
    pub card_id: CardId,
    pub owner: PlayerId,
    /// CR 110.2a + CR 613.1b: The controller before continuous control effects
    /// are applied. Usually the owner, but effects that put a permanent onto
    /// the battlefield under another player's control set this as the permanent
    /// enters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_controller: Option<PlayerId>,
    pub controller: PlayerId,
    pub zone: Zone,
    /// Viewer-specific identity-display projection. This is false on
    /// authoritative game state and populated only at client-view boundaries;
    /// presentation consumers must use it instead of reconstructing hidden
    /// information permissions from reveal bookkeeping.
    #[serde(default, skip_serializing_if = "is_false")]
    pub display_visible_to_viewer: bool,

    // Battlefield state
    pub tapped: bool,
    pub face_down: bool,
    /// Which keyword action put this permanent face down (CR 701.40a manifest,
    /// CR 702.37a morph, CR 701.58a cloak, CR 702.168a disguise). `None` for a
    /// face-up permanent.
    ///
    /// CR 708.2a makes every face-down permanent look alike, so this is not a
    /// characteristic — it is the public record of how the permanent got here,
    /// which the 2024-09-20 Duskmourn rulings require play to keep visible. No
    /// game rule reads it; it exists so the display layer can show the marker
    /// the physical game uses.
    ///
    /// Only meaningful while `face_down` is true. It is stamped on every
    /// face-down entry and deliberately NOT cleared when the permanent turns
    /// face up — a dozen unrelated paths clear `face_down`, and requiring each
    /// to remember a second field is how a stale marker would eventually ship.
    /// Read it gated on `face_down`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face_down_cause: Option<crate::types::ability::FaceDownCause>,
    /// Whether the Class level or solved status this face-down card carries is public:
    /// `Some(true)` if it was turned face down on the battlefield, where everyone had
    /// seen it (CR 717.2b + CR 720.3b: both outlast the visible card), `Some(false)` if
    /// it entered face down (CR 708.3). It never depends on what the hidden card is.
    /// `None` for a face-up card, a copy, and a face-down card in a game saved before
    /// the field.
    ///
    /// Written by `zone_pipeline::apply_face_down_entry_profile` and
    /// `turn_face_down::turn_permanent_face_down`; read through
    /// `public_class_level` and `public_case_solved`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face_down_marks_public: Option<bool>,
    /// Whether this permanent gained its current Class level, and below it its solved status,
    /// in front of everyone (CR 717.2b + CR 720.3b), whatever is known of the card itself.
    /// While false, `face_down_marks_public` decides.
    #[serde(default, skip_serializing_if = "is_false")]
    pub class_level_public: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub case_solved_public: bool,
    pub flipped: bool,
    pub transformed: bool,
    /// CR 701.27g: Number of successful transforms/conversions of this object.
    /// Stack abilities capture this generation so a stale self-transform
    /// instruction can be ignored after another ability has already flipped it.
    #[serde(default, skip_serializing_if = "is_zero_u32_field")]
    pub transformation_count: u32,
    /// CR 712.6a + CR 400.7: True when this object is showing its MDFC back face
    /// (set via ChooseModalFace back_face=true). Reverted to front face on any
    /// zone exit that is not to the battlefield (CR 712.6a: front face only in
    /// zones other than battlefield/stack), unlike transform DFCs which use the
    /// `transformed` flag.
    #[serde(default, skip_serializing_if = "is_false")]
    pub modal_back_face: bool,
    /// CR 601.2b + CR 712.8b / CR 709.3 (#7565): a cast-time face choice for
    /// the CURRENT cast has been made — the cast pipeline's re-entries must
    /// not re-prompt. Transient to the cast conversation: cleared on any zone
    /// change that is not onto the stack, and when the cast is cancelled.
    /// Deliberately NOT the old `back_face.layout_kind = None` erasure, which
    /// poisoned every other `layout_kind` consumer (MDFC land playability,
    /// split-cost handling, the recast prompt) for the object's lifetime:
    /// `layout_kind` answers "what shape is this card", this flag answers
    /// "is this cast's choice already made".
    #[serde(default, skip_serializing_if = "is_false")]
    pub cast_face_committed: bool,

    // Combat
    damage_marked: u32,
    pub dealt_deathtouch_damage: bool,
    /// CR 120.2a / CR 120.2b + CR 400.7: kinds of damage this permanent has
    /// dealt since entering the battlefield. Backs
    /// `StaticCondition::SourceHasDealtDamage { kind: CombatOnly | NoncombatOnly }`
    /// ("has hexproof as long as they haven't dealt combat damage yet"); the
    /// `Any` kind reads `GameState::objects_that_dealt_damage`, written together
    /// with this field. Both are retired on a battlefield departure by
    /// `zones::retire_damage_history_on_zone_change` (live and replay); the
    /// latch reset itself is `GameObject::retire_dealt_damage_kinds`. Absent
    /// from the wire while empty.
    #[serde(default, skip_serializing_if = "DealtDamageKinds::is_empty")]
    pub dealt_damage_kinds: DealtDamageKinds,

    // Attachments
    /// CR 303.4 + CR 301.5: Host this attachment is attached to.
    /// `None` if unattached. See `AttachTarget` for variants.
    pub attached_to: Option<AttachTarget>,
    pub attachments: Vec<ObjectId>,
    /// CR 702.16p: per protection effect this object's statics produce and per
    /// host incarnation, the controlled attachments matching that effect's
    /// resolved protection quality when it first started applying to that host.
    #[serde(
        default,
        skip_serializing_if = "HashMap::is_empty",
        with = "crate::types::deterministic_serde::hash_map_entries"
    )]
    pub protection_start_snapshots: HashMap<ProtectionStartKey, ProtectionStartSnapshot>,
    /// CR 702.16p: snapshots an older save stored under slot keys. Read, never
    /// written; preparing a persisted restore
    /// (`PersistedGameState::prepare_for_restore`) and decoding a canceled
    /// cast's recorded inverse (`restore_sparse_cast_fields`) migrate each one
    /// whose host is still present to [`Self::protection_start_snapshots`]
    /// and empty this map. The older
    /// writer held entries only on battlefield sources and cleared them on
    /// zone exit, so the migration's battlefield scan reaches every entry.
    #[serde(
        default,
        rename = "protection_start_exempt_attachments",
        skip_serializing,
        deserialize_with = "crate::types::deterministic_serde::hash_map_entries::deserialize"
    )]
    pub legacy_protection_start_exempt_attachments:
        HashMap<LegacyProtectionStartKey, ProtectionStartSnapshot>,
    /// CR 702.16p: the protection effects with the "already attached" rider that
    /// the last layer pass applied to this object. Layer-derived (reset with
    /// `keywords` when a pass derives this object, but not by later removal of
    /// the keyword) and not serialized. A phased-out object is not derived, so
    /// its list is frozen; the start-snapshot refresh reads phased-in hosts
    /// only.
    #[serde(skip)]
    pub protection_start_grants: Vec<ProtectionStartGrant>,
    /// CR 702.16 + CR 613.1f: provenance of the protection abilities in
    /// `keywords` after the last layer pass. Layer-derived and reset with
    /// `keywords` through the `GameObject` keyword methods. A `Protection(q)`
    /// in `keywords` with no entry for `q` came from a writer that runs before
    /// layer 6 and records none (printed, copy layer, stickers); none of those
    /// carries a rider. Retained abilities (layer 1,
    /// `RetainAllOtherAbilitiesFromSource`) record a rider-less entry.
    /// Not serialized: every layer flush rebuilds it. A decode starts with
    /// layers dirty (`GameState::layers_dirty` defaults to `Full`). Every
    /// persisted restore finalizes through
    /// `PreparedPersistedGameState::finish_after_rehydration` →
    /// `finalize_persisted_restore` → `finalize_rules_state` → `flush_layers`
    /// before the state is installed, so no reader sees the decoded empty list.
    /// The cast-undo restore instead marks layers full, and the next flush
    /// rebuilds it.
    #[serde(skip)]
    pub protection_provenance: Vec<ProtectionProvenance>,
    /// Display provenance rebuilt with the live keyword list on a layer pass.
    #[serde(skip)]
    pub keyword_origins: DisplayOnly<KeywordOrigins>,
    /// CR 702.95b-d: Soulbond pair relationship. Pairing is symmetric:
    /// if `A.paired_with == Some(B)`, then `B.paired_with == Some(A)`.
    /// This is independent from attachments; paired creatures are not
    /// attached to each other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_with: Option<ObjectId>,
    /// CR 702.95a + CR 702.95e: The player who controlled this creature when the
    /// soulbond pair was formed. A pair persists only while *both* creatures
    /// remain on the battlefield under their respective pairing controllers; if
    /// another player gains control of either, the pair must break. Comparing the
    /// two creatures' current controllers to each other (rather than to this
    /// recorded value) misses the case where one effect gains control of both
    /// halves at once. `None` when the creature is unpaired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_controller: Option<PlayerId>,

    // Counters
    #[serde(with = "counter_map_serde")]
    counters: HashMap<CounterType, u32>,

    /// Alchemy Intensity — a per-card escalating value (digital-only, no CR
    /// entry). Initialized from the card's "Starting intensity N" at first
    /// characteristic application and incremented by `Effect::Intensify`. Like
    /// `counters`, it persists across zone changes (the object keeps its id), so
    /// a card's intensity follows it through hand/library/stack/battlefield.
    #[serde(default, skip_serializing_if = "is_zero_u32_field")]
    pub intensity: u32,

    /// Alchemy "perpetually" modifications applied to this card (digital-only, no
    /// CR entry). Like `intensity`, these persist across zone changes (the object
    /// keeps its id) and serialization, so a perpetual edit follows the card
    /// through hand/library/stack/battlefield for the rest of the game.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub perpetual_mods: Vec<crate::types::ability::PerpetualModification>,
    /// The first origin of each perpetual keyword. Absent in legacy saves;
    /// an explicitly empty list ignores an inherited spell copy's edit history.
    #[serde(default, skip_serializing_if = "DisplayOnly::is_none")]
    perpetual_keyword_origins: DisplayOnly<Option<Arc<Vec<PerpetualKeywordRecord>>>>,

    // Characteristics
    pub name: String,
    power: Option<i32>,
    toughness: Option<i32>,
    /// CR 208.4b + CR 613.4a-b: Current base power after layer 7a/7b set effects.
    /// `base_power` remains the printed/copiable baseline; this derived carrier
    /// is reset from it at the start of each layer pass and is updated by
    /// layer-7a/7b setters, before layer-7c modifications are applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    layer_base_power: Option<i32>,
    /// CR 208.4b + CR 613.4a-b: Current base toughness after layer 7a/7b set
    /// effects. `base_toughness` remains the printed/copiable baseline; this
    /// carrier stays paired with `layer_base_power` through layer evaluation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    layer_base_toughness: Option<i32>,
    loyalty: Option<u32>,
    /// CR 306.5b: Printed loyalty is the entry-counter baseline; battlefield
    /// loyalty itself is counter-derived (CR 306.5c).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printed_loyalty: Option<PrintedLoyalty>,
    /// CR 310.4c: Defense of a battle on the battlefield — derived from defense
    /// counters. Kept in sync with `CounterType::Defense` by layer evaluation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    defense: Option<u32>,
    /// CR 111.10: printed rules text for predefined tokens (Lander, etc.).
    /// Populated at token creation so the frontend can render alt-text / an
    /// `aria-label` when the Scryfall token image is unavailable. `None` for
    /// non-predefined objects (their text comes from the printed card).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_rules_text: Option<String>,
    pub card_types: CardType,
    /// CR 718.1: Which d6 results visit this Attraction (from card variant data).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attraction_lights: Vec<u8>,
    /// CR 718.2: Object is in the supplementary Attraction deck (command zone),
    /// tracked via `Player::attraction_deck` rather than `command_zone`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub in_attraction_deck: bool,
    /// Unstable Contraptions: object is in the supplementary Contraption deck
    /// (command zone), tracked via `Player::contraption_deck`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub in_contraption_deck: bool,
    /// Horde enemy-deck token instance (casual Horde Magic variant): a token
    /// that IS a Horde deck card, so it lives outside the battlefield by
    /// design — library placeholders, the Boss pile, the command zone, and
    /// (in boss-deck games) graveyard instances awaiting recursion. While
    /// flagged it is exempt from the CR 704.5d cease-to-exist sweep
    /// (`check_token_cease_to_exist`) AND from the CR 111.8 "can't change
    /// zones" movement freeze (`token_cannot_change_zones`): boss-deck loops
    /// move these tokens by design (Events library↔graveyard, Shredder's
    /// Challenge returns, stage-clear exiles). Classic decks never move
    /// theirs, so the freeze carve-out is inert there. Not a CR-sanctioned
    /// rule; Horde Magic is casual, so the flag names the mechanism.
    /// (Renamed from `in_horde_library` when boss decks widened it past the
    /// library; the alias keeps old saves loading.) Skipped on the wire when
    /// false so hidden stubs of ordinary objects carry no horde marker.
    #[serde(
        default,
        alias = "in_horde_library",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub is_horde_deck_token: bool,
    /// The card's rarity while it sits in the Horde library, consulted by
    /// `WaveTermination::UntilRarityAtLeast` to decide when a reveal-and-resolve
    /// wave ends (the D&D Horde: a wave ends when an uncommon-or-better card is
    /// revealed). Set from the resolved card face's lowest printing rarity when
    /// the library is seeded; `None` for every non-Horde object and for library
    /// tokens (which have no rarity and never end a rarity wave). Not a CR
    /// concept — Horde Magic is a casual community format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub horde_library_rarity: Option<Rarity>,
    /// Unstable Contraptions: the sprocket this Contraption occupies on the
    /// battlefield. `None` when it is not assembled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contraption_sprocket: Option<u8>,
    /// CR 123.1 + CR 123.5: Stickers are object state, distinct from counters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stickers: Vec<AppliedSticker>,
    pub mana_cost: ManaCost,
    pub keywords: Vec<Keyword>,
    /// Live abilities after layer evaluation. Wrapped in `Arc<Vec<_>>` so
    /// `GameState::clone()` shares the ability list across cloned states
    /// (AI search); mutations go through `Arc::make_mut` for copy-on-write.
    pub abilities: Arc<Vec<AbilityDefinition>>,
    /// Live trigger definitions are identity-bearing entries. Parser and card-face
    /// data remain payload-only in `base_trigger_definitions` / `BackFaceData`.
    pub trigger_definitions: Definitions<TriggerEntry>,
    pub replacement_definitions: Definitions<ReplacementDefinition>,
    pub static_definitions: Definitions<StaticDefinition>,
    /// CR 613.7a: timestamps of live grants, indexed by the installed static.
    /// Derived during layer application, never persisted: the live granting
    /// effects already carry the authoritative timestamps.
    #[serde(skip)]
    pub static_grant_timestamps: smallvec::SmallVec<[(usize, u64); 1]>,
    /// CR 702.148a-b + CR 612: When this object is a cleave spell, the alternate
    /// ability set produced by removing every square-bracketed span from its
    /// rules text. Projected from `CardFace::cleave_variant`. The casting flow
    /// swaps this onto `abilities`/`trigger_definitions`/etc. before preparing
    /// the spell when it is cast for its cleave cost. `None` for every other
    /// object, keeping serialized state byte-identical for the rest of the corpus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleave_variant: Option<crate::types::card::CleaveVariant>,
    pub color: Vec<ManaColor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printed_ref: Option<PrintedCardRef>,
    /// The printing of the physical card this object represents, as its owner chose it.
    /// Display-only: CR 203.1 + CR 206.1, a printing has no effect on game play, so no rules or
    /// AI path reads it. Absent from the wire when empty.
    #[serde(default, skip_serializing_if = "DisplayOnly::is_none")]
    pub printing: DisplayOnly<Option<SharedPrinting>>,
    /// Exact token-art lookup metadata, populated only when the engine can
    /// identify one printed token catalog entry without guessing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_image_ref: Option<TokenImageRef>,
    /// Intrinsic token body for shape-based art lookup (see
    /// `TokenArtDescriptor`). Refreshed by the token creation injectors once
    /// the base is final, and carried by copy effects alongside
    /// `token_image_ref`. Absent for cards, non-token objects, and tokens
    /// from older snapshots — the client falls back to live fields there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_art: Option<TokenArtDescriptor>,
    /// MTGJSON token UUIDs linked from this printed source card. Display/catalog
    /// metadata copied from `CardFace`; game rules never read it directly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_related_token_ids: Vec<String>,

    /// Alchemy spellbook — the fixed list of card names this object can draft
    /// from, copied from `CardFace::metadata.spellbook`. Read by the
    /// `DraftFromSpellbook` resolver to present the choice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spellbook: Vec<String>,

    /// Parser diagnostics for the DISPLAYED face, copied verbatim from
    /// `CardFace::parse_warnings` by `game::printed_cards`. A transform swaps this
    /// along with the rest of the face, through [`BackFaceData::parse_warnings`] —
    /// the two faces parse independently, so a card can be clean on one and not the
    /// other, and reporting the wrong face's diagnostics is worse than reporting
    /// none.
    ///
    /// NOT a rules field, and it does not change how anything resolves. It is
    /// carried onto the object because a diagnostic is EVIDENCE ABOUT the rules
    /// content: it records that the parser saw printed text it could not turn
    /// into an `AbilityDefinition`. `game::coverage` already reads the same list
    /// off the face to decide whether a card is supported. Any consumer that
    /// wants to prove an object's printed rules text is fully modelled has to be
    /// able to see that the parse was lossy, and before this field existed that
    /// evidence stopped at the card database.
    ///
    /// `skip_serializing_if` keeps every existing dump byte-identical: the field
    /// is empty for a clean parse, which is the overwhelming majority of objects.
    ///
    /// DELIBERATELY ABSENT FROM `CopiableValues`. CR 707.2 gives a copy the
    /// copiable values of the original's CHARACTERISTICS, and CR 707.2a says why
    /// the abilities come along: "those values are derived from its rules text".
    /// A parse diagnostic is not derived from the rules text — it is a statement
    /// about this engine's READING of it — so it is not a characteristic and a
    /// copy does not acquire it. The consequence, stated rather than left to be
    /// discovered: a token copy carries the source's `abilities` but its own
    /// (empty) diagnostics. That is exactly the coverage a copy had before this
    /// field existed; the field narrows the gap for printed objects and leaves
    /// the copy case where it already was.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parse_warnings: Vec<crate::parser::oracle_ir::diagnostic::OracleDiagnostic>,

    // Back face data for double-faced cards (DFCs)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back_face: Option<BackFaceData>,

    /// CR 707.8a + CR 723.2b + CR 709.5b: the alternative characteristics a double-faced copy
    /// token's copied values carry — a prepare spell, or a Room's other half — which every other
    /// object keeps in `back_face`. A double-faced token's `back_face` holds its other face, so the
    /// copy-token materializer stores them here. Both faces share them: no printed double-faced
    /// card has a prepare spell or a Room half, so they reach a token only through values a copy
    /// effect gave the copied object, and CR 707.8a gives each face those values "as modified by
    /// any other copy effects that apply to that object". Written once at the token's birth.
    /// Read through `printed_cards::stored_alternative_face`, and by
    /// `transform::stored_double_face`'s Room gate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub double_faced_token_alternative: Option<BackFaceData>,

    /// Digital-only Specialize: specialized faces keyed by added color pip.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "crate::types::deterministic_serde::option_hash_map"
    )]
    pub specialize_faces: Option<super::specialize::SpecializeFaceMap>,

    /// Digital-only Specialize: set after specializing; prevents re-specializing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub specialized_color: Option<ManaColor>,

    // Base characteristics (for layer system)
    base_power: Option<i32>,
    base_toughness: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) perpetual_pt_bases: Option<Box<PerpetualPtBases>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_loyalty: Option<u32>,
    /// CR 306.5b: Printed-loyalty baseline restored after layered copy effects;
    /// live loyalty remains derived from counters on the battlefield (CR 306.5c).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_printed_loyalty: Option<PrintedLoyalty>,
    /// CR 310.4a: Printed defense number (off-battlefield defense).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_defense: Option<u32>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub base_card_types: CardType,
    #[serde(default, skip_serializing_if = "is_default")]
    pub base_mana_cost: ManaCost,
    pub base_keywords: Vec<Keyword>,
    /// CR 613.1: Printed baseline abilities. Wrapped in `Arc<Vec<_>>` so
    /// `GameState::clone()` (called constantly by the AI search) shares
    /// the printed-card slice instead of deep-cloning it per search node.
    /// Writes use `Arc::make_mut` for copy-on-write semantics.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base_abilities: Arc<Vec<AbilityDefinition>>,
    /// CR 613.1: Printed baselines captured at `GameObject` construction —
    /// the values on the card (or defined by the effect that created this
    /// object) before any continuous effects apply. They are rebuilt, not
    /// runtime-mutated, so they intentionally use plain `Vec<T>` rather
    /// than the `Definitions<T>` wrapper that gates live reads.
    /// Wrapped in `Arc` for structural sharing across cloned `GameState`s.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base_trigger_definitions: Arc<Vec<TriggerDefinition>>,
    /// Semantic printed origin for each materialized base trigger. Empty for an
    /// ordinary printed face (where `base_printed_ref` + local slot is enough);
    /// populated for copied values whose slots can come from several cards.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base_trigger_printed_origins: Vec<Option<TriggerPrintedOrigin>>,
    /// Current ordered printed/base trigger-set generation. This stays stable
    /// across ordinary layer resets and only changes when a caller intentionally
    /// installs a new base/face/cleave trigger set.
    #[serde(
        default = "GameObject::initial_trigger_base_set_instance",
        skip_serializing_if = "is_initial_trigger_base_set_instance"
    )]
    pub trigger_base_set_instance: TriggerBaseSetInstanceRef,
    /// Next object-local base-set generation. Never rewound or reused.
    #[serde(
        default = "GameObject::initial_next_trigger_base_set_instance",
        skip_serializing_if = "is_initial_next_trigger_base_set_instance"
    )]
    pub next_trigger_base_set_instance: u64,
    /// Recipient-local Layer-6 grant allocator and active producer table.
    #[serde(default, skip_serializing_if = "is_default")]
    pub trigger_occurrence_state: TriggerOccurrenceState,
    /// CR 613.1: printed-card baseline for replacement definitions. See
    /// `base_trigger_definitions`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base_replacement_definitions: Arc<Vec<ReplacementDefinition>>,
    /// CR 613.1: printed-card baseline for static definitions. See
    /// `base_trigger_definitions`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base_static_definitions: Arc<Vec<StaticDefinition>>,
    pub base_color: Vec<ManaColor>,
    /// Display-identity baseline for the layer system. `printed_ref` is the
    /// Scryfall image pointer (oracle id + displayed face name), NOT a CR 707.2
    /// copiable characteristic — but it must track the currently displayed
    /// identity, so it is reset to this baseline each layer pass and overridden
    /// by copy effects (see `ContinuousModification::CopyValues`). Mirrors the
    /// `base_name`/`name` pair so a temporary copy's art reverts on expiry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_printed_ref: Option<PrintedCardRef>,
    /// The physical card's submitted printing; transform, flip, control change and zone changes
    /// leave it unchanged. Paired with `printing` as `base_printed_ref` is with `printed_ref`,
    /// but card-level: no face install or copy changes it. Both printings are cleared by
    /// `conceal_printing` when the object becomes able to hide its name (turned face down, or
    /// merged) and no later face write returns them; the one authority that replays recorded
    /// values, the cast reversal (CR 734.1), can return the printing held before a cast. Deck
    /// loading never stamps a token; a token that is a resolved copy of a permanent spell
    /// (CR 707.10f) carries the printing cloned from the spell it copies. Display-only: CR 203.1 + CR 206.1, a printing has no effect on game
    /// play, so no rules or AI path reads it. Absent from the wire when empty.
    #[serde(default, skip_serializing_if = "DisplayOnly::is_none")]
    pub base_printing: DisplayOnly<Option<SharedPrinting>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub base_characteristics_initialized: bool,

    // Timestamp for layer ordering
    pub timestamp: u64,

    /// CR 400.7: Monotonic per-object incarnation, bumped on every real zone
    /// change (`bump_incarnation`) — battlefield entry via
    /// `reset_for_battlefield_entry`, plus every non-battlefield move in the zone
    /// movers. An object that leaves and re-enters any zone becomes a new object
    /// even though the engine reuses its `ObjectId` as storage identity. Pairing
    /// the id with this counter distinguishes the new object from the old one at
    /// the same id, so a pending ability that captured the previous incarnation no
    /// longer resolves its self-reference against the moved object (blink/flicker).
    #[serde(default, skip_serializing_if = "is_default")]
    pub incarnation: u64,

    // CR 603.6a: Turn on which this object entered the battlefield (global turn
    // counter). Used for "entered this turn" triggers and `EnteredThisTurn`
    // filters — NOT for summoning-sickness (see `summoning_sick`).
    pub entered_battlefield_turn: Option<u32>,

    // CR 702.187b: Global turn on which this card was put into a graveyard as a
    // result of a discard. Used by the Mayhem keyword's "as long as you
    // discarded this card this turn" gate. Compared against the current turn
    // number at query time, so it auto-expires when the turn advances; reset to
    // `None` whenever the object changes zones (a card that leaves the graveyard
    // and returns is a new object that was not discarded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discarded_turn: Option<u32>,

    /// CR 302.6: Summoning-sickness state flag. True when this permanent has
    /// NOT been continuously under its controller's control since that player's
    /// most recent turn began — i.e., it can't attack or pay `{T}`/`{Q}` costs
    /// (haste overrides at query time). Event-driven: set true on ETB; cleared
    /// to false at the start of controller's next turn (see `start_next_turn`).
    /// Query via `combat::has_summoning_sickness` which folds in Haste +
    /// non-creature short-circuits.
    #[serde(default, skip_serializing_if = "is_false")]
    pub summoning_sick: bool,

    /// CR 702.30a: Echo triggers at the controller's next upkeep after this
    /// permanent came under their control, then never again for the same object.
    #[serde(default, skip_serializing_if = "is_false")]
    pub echo_due: bool,

    /// CR 702.49 + CR 702.190a: Which alt-cost cast/activation variant was paid to put this
    /// permanent onto the battlefield, and on which turn. Used by trigger conditions and
    /// ability conditions that check "if its sneak/ninjutsu cost was paid this turn."
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cast_variant_paid: Option<(CastVariantPaid, u32)>,

    /// CR 400.7d: an ability of a permanent may reference what costs were paid to
    /// cast the spell that became it. This snapshots the object paid as a cost to
    /// cast that spell (e.g. the creature sacrificed to Emerge), copied from the
    /// resolving spell's `ResolvedAbility.cost_paid_object` at cast resolution and
    /// propagated into source-bound triggered abilities so an ETB trigger can
    /// reference "the sacrificed creature's toughness" via
    /// `ObjectScope::CostPaidObject`. Cleared on battlefield entry (CR 400.7) and
    /// restored across the entry reset via `CastLinkSnapshot`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cast_cost_paid_object: Option<CostPaidObjectSnapshot>,

    /// CR 603.6a + CR 400.7: When this permanent was put onto the battlefield as
    /// part of resolving an ability's effect, this is the `ObjectId` of that
    /// ability's source permanent. Set by `deliver_replaced_zone_change` on
    /// battlefield entry; `None` for entries that are not ability-effect-driven
    /// (normal land plays, spell resolution to battlefield, combat, etc.).
    /// Read by `TriggerCondition::PlacedByAbilitySource` to implement
    /// anti-recursion intervening-ifs ("if it wasn't put onto the battlefield
    /// with this ability"). Cleared on battlefield exit/entry per CR 400.7 —
    /// a re-entering permanent is a new object with no memory of how it arrived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entered_via_ability_source: Option<ObjectId>,

    /// CR 613.7m: the simultaneous battlefield entry this permanent took part in, named by the
    /// lowest timestamp among the permanents that entered together. Written only when the
    /// entry's logical zone-change group completes with two or more entrants
    /// (`triggers::stamp_entry_groups`); `None` for a permanent that did not enter with others. Two permanents with the same
    /// `Some` value entered at one moment, whose relative timestamp order the engine invented
    /// rather than the controller chose (it does not yet offer that choice). Read by the
    /// hand-size composition (`turns::entered_together`), on any later turn too. Cleared on
    /// battlefield entry and exit per CR 400.7: a re-entering permanent is a new object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_group: Option<u64>,

    /// CR 601.3b + CR 702.8a: Which cast-timing permission was used to cast
    /// the spell that became this permanent, and on which turn. Used by trigger
    /// conditions that care whether normal sorcery timing was bypassed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cast_timing_permission: Option<(CastTimingPermission, u32)>,

    /// CR 107.3m: The value of X paid when the spell that produced this object
    /// was cast. Populated by `finalize_cast` from the pending ability's
    /// `chosen_x` and survives the stack → battlefield transition so that
    /// ETB replacement effects ("enters with X counters") and ETB triggered
    /// abilities that refer to X resolve against the actual paid amount.
    /// Resolved via `QuantityRef::CostXPaid`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_x_paid: Option<u32>,

    /// CR 702.102b + CR 709.4d: `true` when this stack object is a *fused* split
    /// spell (both halves cast via Fuse), so its characteristics are the combined
    /// characteristics of both halves *while on the stack* — unlike a non-fused
    /// split spell, whose on-stack characteristics are those of the chosen half
    /// alone (CR 202.3d). Set at fuse finalize; only meaningful on the stack (off
    /// the stack a split card combines regardless, per CR 709.4). Read by
    /// [`GameObject::effective_mana_value`]/[`effective_colors`] so mana-value and
    /// color reads of a fused spell see both halves.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fused_split_spell: bool,

    /// CR 702.33d + CR 702.33f: Kicker payments declared while casting the
    /// spell that produced this permanent, in payment order. Mirrors
    /// `SpellContext.kickers_paid`; copied at cast resolution from the
    /// resolving spell's ability context so ETB replacement effects
    /// (`ReplacementCondition::CastViaKicker`) and ETB triggered abilities
    /// (`AbilityCondition::AdditionalCostPaid` with kicker variant or
    /// `min_count >= 2`) can evaluate against the paid kicker(s) after the
    /// spell has left the stack.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kickers_paid: Vec<crate::types::ability::KickerVariant>,
    /// CR 702.174a: Opponent chosen when this object's Gift cost was paid.
    /// Mirrors `SpellContext.gift_recipient`; stamped at cast finalize
    /// (kickers_paid pattern). Cleared by `reset_for_battlefield_exit` /
    /// `reset_for_battlefield_entry` (CR 400.7); restored across Stack→Battlefield
    /// only via `CastLinkSnapshot` (CR 400.7d).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gift_recipient: Option<PlayerId>,
    /// CR 601.2b/f/h + CR 702.157a: Count of non-kicker repeatable
    /// additional costs paid while casting the spell that produced this
    /// permanent. Kept separate from `kickers_paid` so Squad does not inherit
    /// Kicker semantics.
    #[serde(default, skip_serializing_if = "is_zero_u32_field")]
    pub additional_cost_payment_count: u32,
    /// CR 607.2g + CR 702.157b/702.175b: Per-instance non-kicker
    /// additional-cost payments that produced this permanent, copied from
    /// `SpellContext.additional_cost_payments` at cast resolution for linked
    /// ETB triggers such as Squad and Offspring.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_cost_payments: Vec<AdditionalCostInstancePayment>,
    /// CR 702.51c: Creatures tapped to pay the convoke cost of the spell that
    /// produced this object. Stored as object ids so future convoke-reference
    /// classes can inspect identity; `QuantityRef::ConvokedCreatureCount`
    /// currently resolves the count.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub convoked_creatures: Vec<ObjectId>,
    /// CR 700.2a + CR 700.2d: The modal-mode indices chosen for this spell as it
    /// was cast (ascending, with repeats per CR 700.2d), latched from
    /// `SpellContext.chosen_modes` at cast finalize and surviving on the stack
    /// object so cast-triggers resolving above it (Riku:
    /// `QuantityRef::EventContextSourceModesChosen`) read the mode count. Empty
    /// for non-modal spells.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chosen_modes: Vec<usize>,

    /// CR 702.103b + CR 702.103f: `Some(_)` while this object is in the
    /// "bestowed Aura" form. Set by `apply_bestow_aura_form`; cleared per
    /// CR 702.103e–g (illegal target, unattach, zone exit).
    #[serde(
        default,
        with = "bestow_form_serde",
        skip_serializing_if = "Option::is_none"
    )]
    pub bestow_form: Option<BestowFormState>,

    /// CR 702.160a: `Some(_)` while this object was cast prototyped. The
    /// layer system uses the stored secondary characteristics whenever the
    /// object is a creature; normal casts leave this unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prototype_form: Option<PrototypeFormState>,

    /// CR 702.140a-c: `Some(_)` while this object is a mutating creature spell on
    /// the stack (cast for its mutate cost). Set by `apply_mutate_form`; cleared
    /// by `revert_mutate_form` when the target is illegal at resolution
    /// (CR 702.140b). Does not persist onto the merged permanent.
    #[serde(
        default,
        with = "unit_marker_option_serde",
        skip_serializing_if = "Option::is_none"
    )]
    pub mutate_form: Option<MutateFormState>,

    /// CR 731.2 + CR 702.140c: The ordered list of card/token `ObjectId`s that
    /// represent this merged permanent. EMPTY for non-merged objects. Convention:
    /// element `[0]` is the TOPMOST component (supplies copiable characteristics
    /// per CR 731.2a); later elements are progressively lower in the stack. The
    /// merged permanent itself always keeps the original target creature's
    /// `ObjectId` (CR 731.2c continuity) regardless of which component is topmost.
    /// Each component retains its ORIGINAL owner so CR 731.3 routes each to the
    /// correct player's zone when the merged permanent leaves the battlefield.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merged_components: Vec<ObjectId>,

    /// CR 713.1c / CR 731.2: Which merge keyword produced this merged permanent
    /// (`Mutate` vs `Meld`), or `None` for a non-merged object. The transform
    /// guard (CR 713.1c) keys on `Some(MergeKind::Meld)` to forbid transforming a
    /// melded permanent WITHOUT also blocking a two-creature mutate pile (which
    /// also has `merged_components.len() == 2`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_kind: Option<MergeKind>,

    /// CR 731.2a + CR 702.140e: Stable id of the layer-1 copy effect that
    /// represents this merged permanent's topmost copiable values plus component
    /// ability union. `None` for non-merged objects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_layer_effect_id: Option<u64>,

    /// CR 731.2d: A merged permanent is a token only if its TOPMOST component is a
    /// token. The survivor keeps its own `ObjectId` (CR 731.2c) but adopts the
    /// topmost component's token-ness while merged; this captures the survivor's
    /// intrinsic `is_token` (once, on the first merge that overrides it) so
    /// `merge::split_merged_permanent_on_leave` can restore it when the pile
    /// leaves the battlefield. `None` when no override is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_merge_is_token: Option<bool>,

    /// CR 731.2e: this object's own face-down status as a component of the merged
    /// permanent it survives as, while `face_down` holds the topmost component's
    /// status, and the two differ. `None` otherwise. Written by
    /// `merge::merge_object_onto`; read through `is_face_down_component`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_face_down: Option<bool>,

    /// CR 731.3c: When a merged permanent leaves the battlefield it "becomes"
    /// multiple new objects (CR 731.3 / CR 400.7). Each absorbed component records
    /// the incarnation the surviving object holds after its leave move (CR 400.7)
    /// here, so that an effect which finds the object the merged permanent
    /// became — a flicker/blink referencing "it" — returns ALL of the
    /// components, not just the survivor (see
    /// `merge::expand_returned_merge_components`). Set when the component is split
    /// out on battlefield exit; cleared on any battlefield (re-)entry. `None` for
    /// objects that were never split out of a merged permanent this way. A
    /// survivor that changes zones again no longer matches, so the component is
    /// not collected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_from_merge_survivor: Option<ObjectIncarnationRef>,

    /// CR 702.148a-b + CR 612: `Some(_)` while this object's cleave
    /// text-changing effect is live (the spell was cast for its cleave cost).
    /// Carries the printed-form ability snapshot captured before the swap so the
    /// printed text can be restored when the spell leaves the stack. Set by
    /// `apply_cleave_text_change`; cleared by `revert_cleave_text_change` and by
    /// the zone-exit cleanup in `apply_zone_exit_cleanup` (CR 702.148a).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleave_form: Option<CleaveFormState>,

    // Coverage: lists unimplemented mechanics (computed for serialization, not persisted)
    #[serde(skip_deserializing, default, skip_serializing_if = "Vec::is_empty")]
    pub unimplemented_mechanics: Vec<String>,

    // Derived field: true when this creature can't attack/block due to summoning sickness.
    // Computed before serialization, not persisted.
    #[serde(skip_deserializing, default, skip_serializing_if = "is_false")]
    pub has_summoning_sickness: bool,

    // Derived field: devotion count for cards that reference devotion.
    // Computed before serialization based on DevotionColors in static params.
    #[serde(skip_deserializing, default, skip_serializing_if = "Option::is_none")]
    pub devotion: Option<u32>,

    // Derived field: true when this permanent has an activatable mana ability.
    // Computed before serialization, not persisted.
    #[serde(skip_deserializing, default, skip_serializing_if = "is_false")]
    pub has_mana_ability: bool,

    // Derived field: ability index of the first mana ability, for frontend dispatch.
    // Computed before serialization, not persisted.
    #[serde(skip_deserializing, default, skip_serializing_if = "Option::is_none")]
    pub mana_ability_index: Option<usize>,

    // Derived field: currently available mana pips for this object — typed
    // projection of every applicable `ManaProduction` variant. Always
    // serialized (even when empty) so the frontend can distinguish
    // "no producers" from "field absent" on the wire. Derived per-tick by
    // `display_land_mana_pips` from the source's mana abilities + activation
    // constraints.
    #[serde(skip_deserializing, default, skip_serializing_if = "Vec::is_empty")]
    pub available_mana_pips: Vec<ManaPip>,

    // CR 602.5: Derived read-out of which activated abilities on this object are
    // currently blocked from activation, and by what. Display-only — carries no
    // enforcement authority (the gates in `game::casting` remain the sole
    // authority). Recomputed per-tick by the `derived.rs` block sweep; omitted
    // from the wire when empty.
    #[serde(skip_deserializing, default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_abilities: Vec<AbilityBlockEntry>,

    /// CR 606.3 + CR 606.1: Per-permanent loyalty-ability activation count for
    /// the current turn. Default cap is 1 (CR 606.3 "once per turn"), or the value a
    /// `ModifyActivationLimit` static sets (Oath of Teferi); raised by two grants,
    /// both composed in `planeswalker::loyalty_activation_cap`: for
    /// the controller's planeswalkers by `GameState::extra_loyalty_activations_this_turn`
    /// (The Chain Veil class), and for this permanent's own characteristic loyalty
    /// abilities by `GameObject::extra_loyalty_activations_this_turn` (the
    /// Comet, Stellar Pup class). The gate logic lives in
    /// `planeswalker::can_activate_loyalty_ability`. The historical bool
    /// "loyalty_activated_this_turn" is replaced by `count > 0`. Cleared at
    /// turn start (CR 606.3 "that turn" reset) and on battlefield re-entry
    /// (CR 400.7 — a re-entering permanent is a new object with no memory).
    #[serde(skip_deserializing, default, skip_serializing_if = "is_zero_u32_field")]
    pub loyalty_activations_this_turn: u32,

    /// CR 606.3 + CR 101.1: Extra loyalty-ability activations a resolved
    /// `Effect::GrantExtraLoyaltyActivations { target: SelfRef }` granted to THIS
    /// permanent for the current turn. Added to the cap on top of the player-wide
    /// `GameState::extra_loyalty_activations_this_turn`, and only for this
    /// permanent's own characteristic loyalty abilities (the card's ruling, not
    /// CR text; a layer-6-gained ability is not covered, CR 613.1f).
    ///
    /// Runtime-only and never on the wire: `#[serde(skip)]` omits it from
    /// serialization, so serialized bytes are identical to a build without the
    /// field, and a restored object starts at 0 together with
    /// `loyalty_activations_this_turn` (which `skip_deserializing` also resets).
    /// Shares that counter's lifecycle: cleared at turn start (CR 514.2) and on
    /// battlefield re-entry (CR 400.7), and not copied (CR 707.2).
    #[serde(skip)]
    pub extra_loyalty_activations_this_turn: u32,

    // Commander: whether this object is a commander card
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_commander: bool,
    /// Oathbreaker RC: command-zone signature-spell role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature_spell: Option<SignatureSpellState>,

    /// CR 903.8: Commander tax — pre-computed {2} per previous cast from command zone.
    /// Display-only: computed by `derive_display_state()`.
    #[serde(skip_deserializing, default, skip_serializing_if = "Option::is_none")]
    pub commander_tax: Option<u32>,

    /// CR 702.112a: Whether this creature has become renowned.
    /// Set to true when renown triggers (damage dealt while not yet renowned).
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_renowned: bool,

    /// CR 114.5: Whether this object is an emblem (immune to removal, persists in command zone)
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_emblem: bool,

    /// CR 905: True when this game object represents a conspiracy card in the
    /// command zone. Stamped at creation so the object's identity as a conspiracy
    /// is preserved even while face down (CR 905.4a), when all rules characteristics
    /// (name, card types, abilities) are blanked (CR 315.5b). Not a characteristic:
    /// it is the public display classification, since a face-down card in the
    /// command zone is visibly a conspiracy without revealing which one.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_conspiracy: bool,

    /// CR 702.106a / CR 702.106f: How many card names this conspiracy's agenda
    /// secretly chooses (1 for hidden agenda, 2 for double agenda, 0 otherwise).
    /// Stamped at creation because a face-down conspiracy has no text to read.
    /// Private until revealed: CR 702.106f hides that more than one name exists.
    #[serde(default, skip_serializing_if = "is_zero_u8_field")]
    pub agenda_name_count: u8,

    /// CR 114: Display-only provenance of the source that created this emblem
    /// (planeswalker, spell, etc.). Populated at creation in `create_emblem`;
    /// `None` for every non-emblem object. See [`EmblemSource`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emblem_source: Option<EmblemSource>,

    /// CR 607.1d + CR 607.5 + CR 400.7: for an emblem, the exact object (storage
    /// id + incarnation) that was the source of the ability that created it — the
    /// object an emblem ability's "cards exiled with [that object]" refers to —
    /// and the copiable-value set of that ability, which its exile-performing
    /// partners must share. `None` for every non-emblem object, and for an emblem
    /// whose creating ability is not attributable. Written once in `create_emblem`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_ability_source: Option<LinkedAbilitySource>,

    /// CR 111.1: Whether this object is a token (not a card).
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_token: bool,

    /// CR 707.10 + CR 707.12a: Whether this object is a COPY of a card or spell
    /// and is therefore NOT "represented by a card". Set by copy-creation effects
    /// that keep `is_token = false` (notably `Effect::CastCopyOfCard`, used by
    /// Mizzix's Mastery and Cipher's recast); token copies are marked via
    /// `is_token` instead. Read through [`GameObject::is_represented_by_a_card`]
    /// by abilities gated on "if this spell is represented by a card" (e.g.
    /// Cipher's encode-on-resolution, CR 702.99a).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_copy: bool,

    /// CR 707.13 + CR 400.11: this object was created OUTSIDE the game (the copy
    /// Garth One-Eye creates "of the card with the chosen name"). Outside the game
    /// is not a zone, but every object carries a `zone`, so such a copy is staged
    /// in one (see `create_card_copy_by_name::STAGING_ZONE`); this marker is what
    /// tells every cast-origin reader that a cast of it (CR 601.2a) is NOT a cast
    /// from that staging zone. Read through [`GameObject::cast_origin_zone`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub created_outside_game: bool,

    /// Image-lookup routing hint for the display layer. See `DisplaySource`
    /// for the rationale. Independent of `is_token` — a token-copy of a
    /// real card carries `is_token = true` AND `DisplaySource::Card`.
    #[serde(default, skip_serializing_if = "is_default")]
    pub display_source: DisplaySource,

    /// Modal spell metadata ("Choose one —", etc.). Copied from CardFace at load time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modal: Option<ModalChoice>,

    /// Additional casting cost. Copied from CardFace at load time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_cost: Option<AdditionalCost>,

    /// CR 207.2c + CR 601.2f: Strive per-target surcharge cost. Copied from CardFace at load time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strive_cost: Option<ManaCost>,

    /// Spell-casting restrictions. Copied from CardFace at load time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub casting_restrictions: Vec<CastingRestriction>,

    /// Spell-casting options. Copied from CardFace at load time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub casting_options: Vec<SpellCastingOption>,

    /// CR 716.3d: Runtime casting permissions (e.g., Adventure creature castable from exile).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub casting_permissions: Vec<CastingPermission>,

    /// CR 702.143c-d: Whether this card in exile is foretold. Cleared when
    /// the card leaves exile because a zone change creates a new object.
    #[serde(default, skip_serializing_if = "is_false")]
    pub foretold: bool,

    /// CR 406.6 + CR 607.2b + CR 608.2c: The player who performed the exile
    /// that put this card into exile — the instruction's acting player, which
    /// is not necessarily the card's owner. Read by "cards *they* exiled with
    /// ~" permissions (`ExileCastGrantee::EachPlayerOwnExiles`). `None` when
    /// the card is not in exile or its exile was not attributed; cleared when
    /// the card leaves exile (CR 400.7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exiled_by: Option<PlayerId>,

    /// Choices made as this permanent entered (e.g., "choose a color").
    /// Persists for the object's lifetime on the battlefield.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chosen_attributes: Vec<ChosenAttribute>,

    /// CR 607.2d: the color answered as this permanent entered. Unlike a `Color`
    /// in `chosen_attributes`, no later choice of another ability changes it.
    #[serde(
        default = "LinkedColor::legacy",
        skip_serializing_if = "LinkedColor::is_legacy"
    )]
    pub linked_color: LinkedColor,

    /// CR 702.106a / CR 702.106f: Secretly chosen card names for face-down
    /// hidden-agenda / double-agenda conspiracies in the command zone.
    /// Kept secret from observers until the conspiracy is turned face up,
    /// at which point they are revealed and transferred to `chosen_attributes`
    /// as `ChosenAttribute::CardName` (CR 702.106c).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secret_chosen_names: Vec<String>,

    /// CR 701.15c: Which players have goaded this creature. A goaded creature must attack
    /// each combat if able and must attack a player other than the goading player(s) if able.
    /// Multiple players can goad the same creature, creating additional combat requirements.
    #[serde(
        default,
        skip_serializing_if = "std::collections::HashSet::is_empty",
        serialize_with = "crate::types::deterministic_serde::hash_set"
    )]
    pub goaded_by: std::collections::HashSet<PlayerId>,

    /// CR 701.35a: Which players have detained this permanent. A detained permanent
    /// can't attack or block and its activated abilities can't be activated until the
    /// detaining player's next turn. Cleared during layer evaluation like goaded_by.
    #[serde(
        default,
        skip_serializing_if = "std::collections::HashSet::is_empty",
        serialize_with = "crate::types::deterministic_serde::hash_set"
    )]
    pub detained_by: std::collections::HashSet<PlayerId>,

    /// CR 701.60a: Whether this creature is currently suspected.
    /// The designation is the source of truth; menace and CantBlock are derived
    /// via `base_keywords`/`base_static_definitions` (Option C architecture).
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_suspected: bool,

    /// CR 701.37b: Monstrous designation. Stays until the permanent leaves the battlefield.
    /// Not an ability or copiable value — purely a marker for monstrosity and related abilities.
    #[serde(default, skip_serializing_if = "is_false")]
    pub monstrous: bool,

    /// CR 701.64b: Harnessed designation. Once a permanent becomes harnessed it
    /// stays harnessed until it leaves the battlefield. Like `monstrous`, this is
    /// a pure marker — neither an ability nor part of copiable values. Only
    /// permanents can be harnessed. Read by the ∞ (Infinity) static-ability gate
    /// (CR 702.186b: "∞ — [Ability]" grants [Ability] as long as harnessed).
    #[serde(default, skip_serializing_if = "is_false")]
    pub harnessed: bool,

    /// CR 702.xxx: Prepared (Strixhaven) designation. Present only on a
    /// permanent whose printed-card layout is `CardLayout::Prepare(a, b)`.
    /// While prepared, its linked face-`b` copy remains in exile and the
    /// controller may cast it (CR 723.3c); becoming cast unprepares the source.
    /// Cleared by `reset_for_battlefield_exit` (CR 400.7 —
    /// a permanent that leaves the battlefield becomes a new object with no
    /// memory of its previous existence). `Option<PreparedState>` over a bool
    /// per project idiom (no bool flags). Assign when WotC publishes SOS CR
    /// update.
    #[serde(
        default,
        with = "unit_marker_option_serde",
        skip_serializing_if = "Option::is_none"
    )]
    pub prepared: Option<PreparedState>,

    /// CR 723.3c: Back-link carried only by the prepare-spell copy created in
    /// exile when a permanent becomes prepared. This lets the Prepare authority
    /// retain, cast, and clean up that exact copy without name/card-id guesses.
    /// CR 723.3d: the marker also survives the cast onto the stack and is
    /// inherited by spell copies, so on a Stack-zone object it marks a spell
    /// cast as a prepare spell (or a copy of one); `FilterProp::PrepareSpell`
    /// reads it there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared_copy_source: Option<ObjectId>,

    /// CR 702.171b: Saddled designation. A permanent stays saddled until the end
    /// of the turn or it leaves the battlefield. Not a copiable value — purely
    /// a marker for saddle-triggered abilities and "saddled Mount" filters.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_saddled: bool,

    /// CR 702.171c + CR 400.7: Each creature that saddled this permanent, at its
    /// incarnation when tapped to pay the saddle cost. Cleared in lockstep with
    /// `is_saddled` at end of turn or when the permanent leaves the battlefield.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_saddle_riders"
    )]
    pub saddled_by: Vec<ObjectIncarnationRef>,

    /// CR 510.1a + CR 101.1 + CR 613.11: Which characteristic this creature
    /// uses to assign combat damage in place of its power. `Some`
    /// carries the active rule's basis; `None` uses power. Set after
    /// object-characteristic layers; `Toughness` takes precedence over
    /// `PositivePower` when both rules apply (Loot ruling 2026-08-21).
    ///
    /// Legacy saves carried the toughness rule as the sibling bool
    /// `assigns_damage_from_toughness`; the field alias and adapter decode it
    /// as `Some(Toughness)`.
    #[serde(
        default,
        alias = "assigns_damage_from_toughness",
        deserialize_with = "damage_assignment_basis_serde::deserialize",
        serialize_with = "damage_assignment_basis_serde::serialize",
        skip_serializing_if = "Option::is_none"
    )]
    pub damage_assignment_basis: Option<DamageAssignmentBasis>,

    /// CR 510.1c: This creature assigns combat damage as though it weren't blocked.
    /// Set after object-characteristic layers.
    #[serde(default, skip_serializing_if = "is_false")]
    pub assigns_damage_as_though_unblocked: bool,

    /// CR 510.1a: This creature assigns no combat damage.
    /// Set after object-characteristic layers (e.g., "~ assigns no combat damage").
    #[serde(default, skip_serializing_if = "is_false")]
    pub assigns_no_combat_damage: bool,

    /// CR 720.3b: a permanent retains its solved designation even if it stops being a Case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub case_state: Option<CaseState>,

    /// CR 709.5c: Unlocked door designations for shared-type-line Room
    /// permanents. Present only on permanents with the Room subtype.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_unlocks: Option<RoomUnlockState>,

    /// CR 707.2 + CR 709.5b + CR 613.1a: the Room half data the winning
    /// Layer-1a copy effect carried (`CopiableValues::room_halves`).
    /// Layer-derived: set by `apply_copiable_values`, cleared by the Step-1
    /// seed — so it expires with the copy effect. `room::effective_room_halves`
    /// prefers it over the object's own printed halves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copied_room_halves: Option<crate::types::ability::RoomCopiableHalves>,

    /// CR 723.2b + CR 707.2 + CR 613.1a: the prepare spell the winning Layer-1a
    /// copy effect carried (`CopiableValues::prepare_face`). Layer-derived: set
    /// by `apply_copiable_values`, cleared by the Step-1 seed so it expires with
    /// the copy effect. Read only through
    /// `printed_cards::effective_prepare_face`, which prefers it over the
    /// object's own stored `back_face` while a copy effect applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copied_prepare_face: Option<Arc<BackFaceData>>,
    /// CR 707.2a: ability data from the winning Layer-1 copy, cleared when it ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copied_solve_condition: Option<Arc<SolveCondition>>,

    /// CR 707.9b: where the LAST Layer-1 copy naming of this object came
    /// from this pass — `None` when no copy effect named it. An `Exception`
    /// ("except its name is X") is the copy's final copiable name, so the
    /// Room door gate must not replace it. Layer-derived: assigned by every
    /// applied copy (`apply_copiable_values`) and by the `SetName` arm,
    /// cleared by the Step-1 seed — a LATER ordinary copy therefore resets
    /// an earlier exception (CR 613.1a timestamp order).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer1_name_origin: Option<crate::types::ability::CopiedNameOrigin>,

    /// CR 613.1f + CR 607.1: index of the first live `abilities` slot that is not
    /// one of this object's characteristic abilities. Layer 6 appends granted
    /// abilities after the layer-1 set; an ability-removing effect (CR 613.1f) or a
    /// basic-land-type set (CR 305.7) empties the characteristic prefix. `None` =
    /// every live slot is characteristic. Layer-derived: reset with `abilities`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granted_abilities_from: Option<usize>,
    /// CR 607.1a + CR 607.5 + CR 613.1f: live `abilities` slots installed by
    /// this object's own printed static abilities (not foreign grants,
    /// re-donated abilities, or transient effects). Layer-derived: reset with
    /// `abilities` and cleared/shifted with `granted_abilities_from`. Kept
    /// separate from [`Self::activated_ability_provenance`] so emblem
    /// attribution (CR 607.1d) stays fail-closed for all layer-6 grants.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub self_granted_ability_slots: std::collections::BTreeSet<usize>,
    /// CR 607.5: live `abilities` slots installed by a transient effect
    /// (`effect.transient_id`), mapped to that effect's id so linked abilities
    /// acquired together from one temporary grant (e.g. Grell Philosopher
    /// targeting Shell of the Last Kappa) share an origin while a separate
    /// grant of the same donor gets a distinct id. Layer-derived: reset with
    /// `abilities` and cleared/shifted alongside `self_granted_ability_slots`.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub transient_granted_ability_effects: std::collections::BTreeMap<usize, u64>,
    /// CR 613.1a + CR 607.5: the winning layer-1 copy effect whose copiable values
    /// supplied the characteristic `abilities` this pass; `None` = the object's
    /// own. Layer-derived: set by the layer-1 `CopyValues` arm, cleared by the
    /// Step-1 seed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer1_copy_effect: Option<crate::types::ability::CopyEffectInstanceRef>,

    /// CR 707.9b: the BASE name's origin for a MATERIALIZED object (duplicate
    /// conjure / copy-token creation of an exception-named copy) — persistent,
    /// unlike the layer-derived marker above. The Step-1 seed restores the
    /// runtime marker from this, so the exception outlives every later layer
    /// pass. `None` for every ordinarily printed object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_name_origin: Option<crate::types::ability::CopiedNameOrigin>,

    /// CR 717.3: Class enchantment level. Present only on Class permanents.
    /// Class level is NOT a counter (CR 717) — proliferate/counter manipulation must not interact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class_level: Option<u8>,

    /// CR 400.7d: Transient field tracking the zone a spell was cast from.
    /// Set when a spell resolves to a permanent; consumed by ETB trigger processing
    /// to evaluate conditions like "if you cast it from your hand".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cast_from_zone: Option<Zone>,

    /// CR 707.12 + CR 400.1: where the object this copy was made from was when
    /// the copy was created: its zone and that zone's owner (the original's
    /// owner, CR 400.3). A copy of a card is created in that zone and, if cast,
    /// is cast from there, so the copy's own origin restrictions
    /// (`CastingRestriction::OnlyFromZones`, including whose graveyard) are
    /// checked against it. Written once by the copy-creating effects
    /// (`CopySpell`, `CastCopyOfCard`); `None` on every object that isn't such
    /// a copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copied_from_zone: Option<CastOrigin>,

    /// CR 601.2i + CR 707.10: Exact turn-journal coordinate of this cast while
    /// it remains a spell on the stack. Cleared on every Stack exit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cast_occurrence: Option<CastOccurrence>,

    /// CR 614.1d + CR 607.1c + CR 707.10: the "if you cast a spell this way,
    /// that artifact enters tapped" rider of the graveyard permission this
    /// spell was cast through (Edgar, Master Machinist), written at
    /// finalization from the announced permission's latch. Offered as a
    /// CR 616.1 replacement candidate when this spell resolves onto the
    /// battlefield. Stack-scoped like `cast_occurrence`: cleared on every
    /// Stack exit and on a copy (a copy of a spell isn't cast).
    #[serde(
        default,
        skip_serializing_if = "crate::types::zones::EtbTapState::is_unspecified"
    )]
    pub cast_permission_enter_tapped: crate::types::zones::EtbTapState,

    /// CR 601.2a + CR 400.7: this spell's identity while it is announced and on
    /// the stack (`GameState::mint_spell_announcement`). Survives the
    /// origin→stack move at finalization; cleared on stack exit and on a
    /// cancelled cast (CR 734.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spell_announcement: Option<crate::types::game_state::SpellAnnouncement>,

    /// CR 601.2a + CR 603.4: Transient field tracking the player who cast the
    /// spell that became this permanent. Paired with `cast_from_zone` for
    /// intervening-if clauses such as "if you cast it from your graveyard".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cast_controller: Option<PlayerId>,

    /// CR 611.2f: Spell keywords effective AT CAST TIME (printed + statically /
    /// transiently granted), snapshotted during `finalize_cast` BEFORE
    /// `record_spell_cast_from_zone` increments the turn's spell history. Cast-time
    /// "first qualifying spell each turn" grants (a `SpellsCast == 0`-gated
    /// `CastWithKeyword` static) must attach to THIS spell at the moment it is put
    /// on the stack; re-querying the grant in `process_triggers` (post-record)
    /// would see the spell already counted and wrongly drop the grant. Consumed by
    /// the post-record SpellCast trigger seams (Cascade, Demonstrate). Transient:
    /// cleared on zone change, mirroring `cast_from_zone`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cast_spell_keywords: Vec<Keyword>,

    /// CR 611.3b + CR 702.153b: the permanents whose casualty grant still
    /// applied to this spell at the `cast_spell_keywords` snapshot. A granted
    /// casualty payment triggers only while its `grant_source` is listed here.
    /// Transient like `cast_spell_keywords`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cast_casualty_grant_sources: Vec<ObjectId>,

    /// CR 614.1a + CR 608.2n + CR 607.2b + CR 406.6: While present, this spell
    /// is exiled instead of being put into its owner's graveyard as it resolves,
    /// and the resulting exile is recorded as "exiled with" the stored source
    /// incarnation, the object whose ability stamped the rider (CR 400.7).
    /// Set by `Effect::ExileResolvingSpellInsteadOfGraveyard` (Rod of
    /// Absorption's "exile it instead of putting it into a graveyard as it
    /// resolves" rider); consumed by the stack-resolution router.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exile_from_stack_linked_source: Option<ObjectIncarnationRef>,

    /// CR 603.7a + CR 614.1a + CR 702.170c: While set alongside the
    /// exile-instead rider, the stack-resolution router applies the "If you do,
    /// ..." consequence at the moment the replacement is actually APPLIED (the
    /// spell lands in exile), per CR 603.7a — arming Feather, the Redeemed's
    /// return-to-hand delayed trigger, or granting Lilah, Undefeated
    /// Slickshot's plotted permission. Set by
    /// `Effect::ExileResolvingSpellInsteadOfGraveyard { on_exile: Some(..) }`.
    /// Transient: cleared on any zone exit, so a spell countered or fizzled
    /// before it would have resolved never takes the consequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exile_from_stack_rider: Option<ExiledSpellRider>,

    /// CR 305.1 + CR 603.4: Transient field tracking the zone a land was played
    /// from. Consumed by ETB trigger processing for conditions like "without
    /// being played"; permanents put onto the battlefield by effects leave this
    /// unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub played_from_zone: Option<Zone>,

    /// CR 601.2h: Whether mana was actually spent to cast this object.
    /// Set during casting finalization when mana is paid. Used for trigger conditions
    /// like "if no mana was spent to cast it" (e.g., Satoru, the Infiltrator).
    #[serde(default, skip_serializing_if = "is_false")]
    pub mana_spent_to_cast: bool,

    /// CR 601.2h: Per-color breakdown of mana spent to cast this object.
    /// Populated during casting finalization; consumed by trigger conditions
    /// like Adamant (CR 207.2c) and spend-color ETB riders ("if {W}{W} was
    /// spent to cast it", Emptiness — issue #5943). Unlike the transient
    /// `mana_spent_to_cast` boolean, this tally SURVIVES post-collection
    /// cleanup for objects on the Battlefield or Stack so CR 603.4
    /// intervening-if re-checks read it at resolution
    /// (`triggers::clear_post_collection_transients`); it is cleared in other
    /// zones there, and at battlefield exit via `clear_cast_payment_stamps`.
    #[serde(default, skip_serializing_if = "ColoredManaCount::is_empty")]
    pub colors_spent_to_cast: ColoredManaCount,

    /// CR 601.2h: Total amount of mana actually spent to cast this object
    /// (sum across all colors and generic). Populated during casting
    /// finalization alongside `mana_spent_to_cast` and `colors_spent_to_cast`.
    /// Consumed by spent-mana quantity refs for intervening-if
    /// comparisons (Increment, CR 603.4) and self-referential spell effects
    /// for spell-resolution effects that read their own cost (Molten Note,
    /// "deals damage equal to the amount of mana spent to cast this spell").
    ///
    /// Unlike the transient `mana_spent_to_cast` boolean, this field SURVIVES
    /// post-collection cleanup for objects on the Battlefield or Stack — it is
    /// a historical fact about the object that remains valid through spell
    /// resolution (`triggers::clear_post_collection_transients`); like the
    /// other payment stamps it is cleared in all other zones there (a
    /// countered/fizzled spell loses its payment record at the next
    /// collection pass), and at battlefield exit via
    /// `clear_cast_payment_stamps` (CR 400.7: a re-entering permanent is a
    /// new object with no payment record). Set once at cast finalization;
    /// initialized to 0 by `GameObject::new`.
    #[serde(default, skip_serializing_if = "is_zero_u32_field")]
    pub mana_spent_to_cast_amount: u32,

    /// CR 702.150a: Number of this object's Phyrexian mana symbols that the
    /// caster chose to pay with **life** (2 life each). Set at cast finalization
    /// from the `ShardChoice::PayLife` selections; read when the object enters as
    /// a planeswalker with `Keyword::Compleated` to reduce its entering loyalty by
    /// two per symbol. Like `mana_spent_to_cast_amount`, this is a historical cast
    /// fact that persists through resolution; initialized to 0 by `GameObject::new`.
    #[serde(default, skip_serializing_if = "is_zero_u32_field")]
    pub phyrexian_life_paid: u32,

    /// CR 106.3 + CR 601.2h: Source snapshots for each mana spent to cast this
    /// object. One entry per spent mana lets source-qualified dynamic quantities
    /// count "mana from a Cave/Treasure/artifact source" without depending on
    /// the mana source still existing or retaining the same characteristics.
    /// Rides the shared cast-payment-stamp lifecycle: survives post-collection
    /// cleanup on the Battlefield/Stack, cleared in all other zones by
    /// `triggers::clear_post_collection_transients` and at battlefield exit,
    /// both via `clear_cast_payment_stamps` (CR 400.7).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mana_spent_source_snapshots: Vec<crate::types::game_state::ManaSpentSourceSnapshot>,

    /// CR 702.26b / CR 702.26d: Phasing status. A phased-out permanent stays
    /// on the battlefield but is treated as though it doesn't exist for almost
    /// all rules queries. Defaults to `PhasedIn` for replay compatibility.
    #[serde(default, skip_serializing_if = "is_default")]
    pub phase_status: PhaseStatus,

    /// CR 106.1b + CR 602.2b (issue #6504): Mana type(s) spent to pay this
    /// object's own activated-ability mana cost, and each unit's source, stamped by
    /// `pay_ability_mana_cost_with_choices_excluding_and_parent` at
    /// activation-time payment. PURELY A BRIDGE: `push_ability_entry` (the
    /// single authority where an activated ability reaches the stack)
    /// synchronously drains this field — via `std::mem::take` — into that
    /// specific activation's own `ResolvedAbility::noted_mana_payment`
    /// (paired with the source's live incarnation at that same moment)
    /// immediately after cost payment completes, before any later activation
    /// of this permanent could occur. Nothing reads this field at resolution
    /// time; `Effect::NoteManaSpent` reads the per-activation snapshot
    /// instead, so a permanent untapped and reactivated with a different
    /// payment while an earlier activation still sits unresolved on the
    /// stack cannot corrupt what that earlier instance observed. Always
    /// empty except transiently between the payment stamp and the very next
    /// `push_ability_entry` call for the same source.
    #[serde(
        default,
        skip_serializing_if = "crate::types::ability::ActivationManaSpend::is_empty"
    )]
    pub mana_spent_to_activate: crate::types::ability::ActivationManaSpend,
}

/// CR 104.4b compile-time totality guard for `objects_content_eq`/`object_content_eq`
/// (types/game_state.rs). Exact `PartialEq` also compares timestamps and
/// incarnations for scratch-cache reuse. Constant-depth loop detection must
/// omit those axes, so its row comparator remains hand-rolled and needs this
/// no-`..` destructure: adding a field breaks the build until it is classified into a
/// bucket (compared / omitted-safe-by-write-site / immutable / projected). Fail-
/// closed — a new per-object accumulator cannot silently escape the partition.
#[cfg(test)]
fn _gameobject_partition_is_total(o: &GameObject) {
    let GameObject {
        id: _,
        card_id: _,
        owner: _,
        base_controller: _,
        controller: _,
        zone: _,
        display_visible_to_viewer: _,
        tapped: _,
        face_down: _,
        face_down_cause: _,
        face_down_marks_public: _,
        class_level_public: _,
        case_solved_public: _,
        flipped: _,
        transformed: _,
        transformation_count: _,
        modal_back_face: _,
        // #7565: transient cast-conversation bookkeeping, same bucket as
        // `modal_back_face` — not a copiable value.
        cast_face_committed: _,
        damage_marked: _,
        dealt_deathtouch_damage: _,
        dealt_damage_kinds: _,
        attached_to: _,
        attachments: _,
        paired_with: _,
        pair_controller: _,
        counters: _,
        intensity: _,
        perpetual_mods: _,
        perpetual_keyword_origins: _,
        name: _,
        power: _,
        toughness: _,
        layer_base_power: _,
        layer_base_toughness: _,
        loyalty: _,
        printed_loyalty: _,
        defense: _,
        token_rules_text: _,
        card_types: _,
        attraction_lights: _,
        in_attraction_deck: _,
        in_contraption_deck: _,
        contraption_sprocket: _,
        stickers: _,
        mana_cost: _,
        keywords: _,
        abilities: _,
        trigger_definitions: _,
        replacement_definitions: _,
        static_definitions: _,
        // Derived from the same layer inputs as static_definitions.
        static_grant_timestamps: _,
        cleave_variant: _,
        color: _,
        printed_ref: _,
        // OMITTED, DISPLAY-ONLY: CR 203.1 + CR 206.1, a printing has no effect on game play, and
        // `DisplayOnly` is always equal, so no comparator could tell two printings apart.
        printing: _,
        token_image_ref: _,
        token_art: _,
        source_related_token_ids: _,
        spellbook: _,
        // OMITTED, SAFE BY WRITE SITE. Every write is a FACE INSTALL:
        // `printed_cards::apply_card_face_to_object` (front) and
        // `apply_back_face_to_object` (the face a transform swaps in), each a verbatim
        // clone of that face's own diagnostics, plus the two `game::visibility`
        // redactions which act on a projected copy and never on stored state. So the
        // field is a function of WHICH FACE IS DISPLAYED, and `transformed` — compared
        // above — is that same function's discriminator: two states this comparator
        // calls equal are showing the same face of the same card, and therefore agree
        // here. Nothing accumulates in it, so it cannot become the per-iteration drift
        // the §5.2c ADD set exists to catch.
        parse_warnings: _,
        back_face: _,
        // OMITTED, SAFE BY WRITE SITE: written only at a double-faced copy token's birth
        // (`materialize_token_copy_body`) and cleared by the prepared-copy strip; nothing
        // mutates it while the object exists, so two compared states of one object agree on it.
        double_faced_token_alternative: _,
        specialize_faces: _,
        specialized_color: _,
        base_power: _,
        base_toughness: _,
        perpetual_pt_bases: _,
        base_name: _,
        base_loyalty: _,
        base_printed_loyalty: _,
        base_defense: _,
        base_card_types: _,
        base_mana_cost: _,
        base_keywords: _,
        base_abilities: _,
        base_trigger_definitions: _,
        base_trigger_printed_origins: _,
        trigger_base_set_instance: _,
        next_trigger_base_set_instance: _,
        trigger_occurrence_state: _,
        base_replacement_definitions: _,
        base_static_definitions: _,
        base_color: _,
        base_printed_ref: _,
        // OMITTED, DISPLAY-ONLY (see `printing`).
        base_printing: _,
        base_characteristics_initialized: _,
        timestamp: _,
        incarnation: _,
        entered_battlefield_turn: _,
        discarded_turn: _,
        summoning_sick: _,
        echo_due: _,
        cast_variant_paid: _,
        cast_cost_paid_object: _,
        entered_via_ability_source: _,
        entry_group: _,
        cast_timing_permission: _,
        cost_x_paid: _,
        fused_split_spell: _,
        kickers_paid: _,
        gift_recipient: _,
        additional_cost_payment_count: _,
        additional_cost_payments: _,
        convoked_creatures: _,
        chosen_modes: _,
        bestow_form: _,
        prototype_form: _,
        mutate_form: _,
        merged_components: _,
        merge_kind: _,
        merge_layer_effect_id: _,
        pre_merge_is_token: _,
        component_face_down: _,
        split_from_merge_survivor: _,
        cleave_form: _,
        unimplemented_mechanics: _,
        has_summoning_sickness: _,
        devotion: _,
        has_mana_ability: _,
        mana_ability_index: _,
        available_mana_pips: _,
        blocked_abilities: _,
        loyalty_activations_this_turn: _,
        // Per-turn accumulator, omitted from the strict comparator like the sibling
        // above: runtime-only and wire-skipped, compensated analysis-locally by
        // `loyalty_activation_counts_match`.
        extra_loyalty_activations_this_turn: _,
        is_commander: _,
        signature_spell: _,
        commander_tax: _,
        is_renowned: _,
        is_emblem: _,
        is_conspiracy: _,
        agenda_name_count: _,
        emblem_source: _,
        // omitted-safe-by-write-site: written once at emblem creation, immutable after.
        linked_ability_source: _,
        is_token: _,
        is_copy: _,
        created_outside_game: _,
        display_source: _,
        modal: _,
        additional_cost: _,
        strive_cost: _,
        casting_restrictions: _,
        casting_options: _,
        casting_permissions: _,
        foretold: _,
        exiled_by: _,
        chosen_attributes: _,
        linked_color: _,
        secret_chosen_names: _,
        goaded_by: _,
        detained_by: _,
        is_suspected: _,
        monstrous: _,
        harnessed: _,
        prepared: _,
        prepared_copy_source: _,
        is_saddled: _,
        saddled_by: _,
        damage_assignment_basis: _,
        assigns_damage_as_though_unblocked: _,
        assigns_no_combat_damage: _,
        case_state: _,
        room_unlocks: _,
        copied_room_halves: _,
        copied_prepare_face: _,
        copied_solve_condition: _,
        layer1_name_origin: _,
        granted_abilities_from: _,
        self_granted_ability_slots: _,
        transient_granted_ability_effects: _,
        layer1_copy_effect: _,
        base_name_origin: _,
        class_level: _,
        cast_from_zone: _,
        // omitted-safe-by-write-site: written once when a copy is created.
        copied_from_zone: _,
        // COMPARED: finalized-cast provenance can affect resolution semantics while
        // this object remains a spell on the stack (types/game_state.rs).
        cast_occurrence: _,
        // COMPARED: which spell on the stack this object is (CR 601.2a).
        spell_announcement: _,
        // COMPARED: the cast-this-way enters-tapped rider changes how this
        // spell's entry resolves (CR 614.1d) while it is on the stack.
        cast_permission_enter_tapped: _,
        cast_controller: _,
        cast_spell_keywords: _,
        cast_casualty_grant_sources: _,
        exile_from_stack_linked_source: _,
        exile_from_stack_rider: _,
        played_from_zone: _,
        mana_spent_to_cast: _,
        colors_spent_to_cast: _,
        mana_spent_to_cast_amount: _,
        phyrexian_life_paid: _,
        mana_spent_source_snapshots: _,
        phase_status: _,
        protection_start_snapshots: _,
        // OMITTED, LEGACY DECODE ONLY: emptied by the persisted-restore migration.
        legacy_protection_start_exempt_attachments: _,
        // OMITTED, LAYER-DERIVED: re-derived with `keywords` by every layer flush.
        protection_provenance: _,
        keyword_origins: _,
        protection_start_grants: _,
        // Activation-cost-payment latch — same omission class as
        // `mana_spent_to_cast`/`colors_spent_to_cast` above: drained
        // synchronously by `push_ability_entry` into the resolving
        // `ResolvedAbility`'s own `noted_mana_payment` snapshot (§5.2c).
        mana_spent_to_activate: _,
        // Horde-deck-token provenance: compared in `object_content_eq`
        // (fail-closed — the flag flips alongside the zone change on reveal,
        // and rarity is immutable display info).
        is_horde_deck_token: _,
        horde_library_rarity: _,
    } = o;
}

/// Digital-only Alchemy (no CR entry): the power and toughness of the shown and of the
/// stored face (`back_face`) without the perpetual bonus baked into them (CR 208.4b). A
/// face is `None` when it has no such base. An object with power and toughness edits in
/// `perpetual_mods` but no record is from a save that did not record it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PerpetualPtBases {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shown: Option<(i32, i32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stored: Option<(i32, i32)>,
}

/// CR 606.3: per-object rule state the ordinary object decoder never reads back
/// (`skip_deserializing` / `serde(skip)`). Unlike the derived read-outs it is
/// authoritative, so a serde reconstruction of game state carries it as this
/// one unit. A skipped `GameObject` field that is not derived again belongs here;
/// `decoder_skipped_object_fields_are_carried_or_derived` fails closed otherwise.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UndecodedObjectRules {
    loyalty_activations_this_turn: u32,
    extra_loyalty_activations_this_turn: u32,
}

impl GameObject {
    pub(crate) fn undecoded_rules(&self) -> UndecodedObjectRules {
        UndecodedObjectRules {
            loyalty_activations_this_turn: self.loyalty_activations_this_turn,
            extra_loyalty_activations_this_turn: self.extra_loyalty_activations_this_turn,
        }
    }

    pub(crate) fn restore_undecoded_rules(&mut self, rules: UndecodedObjectRules) {
        let UndecodedObjectRules {
            loyalty_activations_this_turn,
            extra_loyalty_activations_this_turn,
        } = rules;
        self.loyalty_activations_this_turn = loyalty_activations_this_turn;
        self.extra_loyalty_activations_this_turn = extra_loyalty_activations_this_turn;
    }
}

/// The typed read authority for a live object's power, toughness, loyalty,
/// defense, marked damage and counters (`game::object_reads`).
impl GameObject {
    #[inline]
    pub fn power(&self, _by: Reader) -> Option<i32> {
        self.power
    }

    #[inline]
    pub fn set_power(&mut self, power: Option<i32>) {
        self.power = power;
    }

    #[inline]
    pub fn toughness(&self, _by: Reader) -> Option<i32> {
        self.toughness
    }

    #[inline]
    pub fn set_toughness(&mut self, toughness: Option<i32>) {
        self.toughness = toughness;
    }

    /// The perpetual bonus in the power and toughness in force. Digital-only Alchemy,
    /// no CR entry.
    fn perpetual_pt_bonus(&self) -> (i32, i32) {
        if self.zone != Zone::Battlefield {
            return self.baked_perpetual_pt_bonus();
        }
        // CR 613.4b + CR 613.4c: layers 7a and 7b apply before 7c, so the live values
        // are still the base plus the bonus, for copied values (CR 613.1a) too.
        let over = |total: Option<i32>, base: Option<i32>| match (total, base) {
            (Some(total), Some(base)) => total.saturating_sub(base),
            _ => 0,
        };
        (
            over(self.power, self.layer_base_power),
            over(self.toughness, self.layer_base_toughness),
        )
    }

    /// The perpetual bonus baked into the persistent base.
    fn baked_perpetual_pt_bonus(&self) -> (i32, i32) {
        match (
            self.shown_perpetual_base(),
            self.base_power,
            self.base_toughness,
        ) {
            (Some(base), Some(power), Some(toughness)) => (
                power.saturating_sub(base.0),
                toughness.saturating_sub(base.1),
            ),
            _ => (0, 0),
        }
    }

    pub(crate) fn shown_perpetual_base(&self) -> Option<(i32, i32)> {
        self.perpetual_pt_bases.as_ref()?.shown
    }

    pub(crate) fn stored_perpetual_base(&self) -> Option<(i32, i32)> {
        self.perpetual_pt_bases.as_ref()?.stored
    }

    pub(crate) fn set_shown_perpetual_base(&mut self, base: Option<(i32, i32)>) {
        if base.is_some() || self.perpetual_pt_bases.is_some() {
            self.ensure_perpetual_pt_record().shown = base;
        }
    }

    pub(crate) fn set_stored_perpetual_base(&mut self, base: Option<(i32, i32)>) {
        if base.is_some() || self.perpetual_pt_bases.is_some() {
            self.ensure_perpetual_pt_record().stored = base;
        }
    }

    pub(crate) fn ensure_perpetual_pt_record(&mut self) -> &mut PerpetualPtBases {
        self.perpetual_pt_bases.get_or_insert_default()
    }

    /// Set live power to `value` plus the perpetual bonus. CR 613.4c: an effect
    /// that modifies without setting applies after layers 7a and 7b.
    pub(crate) fn set_power_with_perpetual_bonus(&mut self, value: i32) {
        self.power = Some(saturating_pt_add(value, self.perpetual_pt_bonus().0));
    }

    /// Toughness counterpart of [`Self::set_power_with_perpetual_bonus`]
    /// (CR 613.4c).
    pub(crate) fn set_toughness_with_perpetual_bonus(&mut self, value: i32) {
        self.toughness = Some(saturating_pt_add(value, self.perpetual_pt_bonus().1));
    }

    /// CR 510.1a + CR 101.1 + CR 613.11: Record a rule effect that changes the
    /// basis this creature uses to assign combat damage. Toughness takes
    /// precedence when both bases apply (Loot, the Anomaly ruling 2026-08-21),
    /// independent of effect order.
    pub fn apply_damage_assignment_basis(&mut self, basis: DamageAssignmentBasis) {
        self.damage_assignment_basis = Some(match basis {
            DamageAssignmentBasis::Toughness => basis,
            DamageAssignmentBasis::PositivePower => self.damage_assignment_basis.unwrap_or(basis),
        });
    }

    /// CR 707.2: the copiable baseline each layer pass starts from.
    #[inline]
    pub fn copiable_base_power(&self, _by: Reader) -> Option<i32> {
        self.base_power
    }

    /// A new base has no perpetual bonus baked into it.
    #[inline]
    pub fn set_copiable_base_power(&mut self, power: Option<i32>) {
        self.base_power = power;
        self.set_shown_perpetual_base(None);
    }

    /// CR 707.2: the copiable baseline each layer pass starts from.
    #[inline]
    pub fn copiable_base_toughness(&self, _by: Reader) -> Option<i32> {
        self.base_toughness
    }

    /// A new base has no perpetual bonus baked into it.
    #[inline]
    pub fn set_copiable_base_toughness(&mut self, toughness: Option<i32>) {
        self.base_toughness = toughness;
        self.set_shown_perpetual_base(None);
    }

    #[inline]
    pub fn layer_base_power(&self, _by: Reader) -> Option<i32> {
        self.layer_base_power
    }

    #[inline]
    pub fn set_layer_base_power(&mut self, power: Option<i32>) {
        self.layer_base_power = power;
    }

    #[inline]
    pub fn layer_base_toughness(&self, _by: Reader) -> Option<i32> {
        self.layer_base_toughness
    }

    #[inline]
    pub fn set_layer_base_toughness(&mut self, toughness: Option<i32>) {
        self.layer_base_toughness = toughness;
    }

    /// CR 208.4b + CR 613.4a + CR 613.4b: base power is the value after layers
    /// 7a and 7b, which is the copiable baseline when no layer pass set it.
    #[inline]
    pub fn effective_base_power(&self, _by: Reader) -> Option<i32> {
        self.layer_base_power.or(self.base_power)
    }

    /// CR 208.4b + CR 613.4a + CR 613.4b: base toughness is the value after
    /// layers 7a and 7b, which is the copiable baseline when no layer pass set it.
    #[inline]
    pub fn effective_base_toughness(&self, _by: Reader) -> Option<i32> {
        self.layer_base_toughness.or(self.base_toughness)
    }

    #[inline]
    pub fn loyalty(&self, _by: Reader) -> Option<u32> {
        self.loyalty
    }

    #[inline]
    pub fn set_loyalty(&mut self, loyalty: Option<u32>) {
        self.loyalty = loyalty;
    }

    #[inline]
    pub fn defense(&self, _by: Reader) -> Option<u32> {
        self.defense
    }

    #[inline]
    pub fn set_defense(&mut self, defense: Option<u32>) {
        self.defense = defense;
    }

    #[inline]
    pub fn damage_marked(&self, _by: Reader) -> u32 {
        self.damage_marked
    }

    #[inline]
    pub fn set_damage_marked(&mut self, damage: u32) {
        self.damage_marked = damage;
    }

    #[inline]
    pub fn counters(&self, _by: Reader) -> &HashMap<CounterType, u32> {
        &self.counters
    }

    /// Tagged because the returned map can be read as well as written.
    #[inline]
    pub fn counters_mut(&mut self, _by: Reader) -> &mut HashMap<CounterType, u32> {
        &mut self.counters
    }
}

/// CR 205.2 + CR 205.2a: Resolve a stored card-type choice from a chosen-attribute
/// slice. The generic "choose a card type" persists as a `CardType` attribute; a
/// restricted card-type choice ("Choose creature or land", Winding Way) parses as
/// a `Labeled` modal option list and persists as a capitalized `Label`, which is
/// parsed back to its `CoreType`. Shared by `GameObject::chosen_card_type` and
/// the `FilterProp::IsChosenCardType` matcher so both forms bind uniformly.
pub(crate) fn chosen_card_type_of(attrs: &[ChosenAttribute]) -> Option<CoreType> {
    attrs.iter().find_map(|a| match a {
        ChosenAttribute::CardType(t) => Some(*t),
        ChosenAttribute::Label(label) => label.parse::<CoreType>().ok(),
        _ => None,
    })
}

impl GameObject {
    /// CR 109.4 + CR 108.4a: Objects on the stack or battlefield have a
    /// controller; when an effect asks for the controller of a card that has
    /// none, use its owner instead. CR 109.4c: emblems are the explicitly
    /// modeled command-zone exception that retains their controller.
    pub(crate) fn controller_or_owner(&self) -> PlayerId {
        match self.zone {
            Zone::Battlefield | Zone::Stack => self.controller,
            Zone::Command if self.is_emblem => self.controller,
            Zone::Command => self.owner,
            Zone::Library | Zone::Hand | Zone::Graveyard | Zone::Exile => self.owner,
        }
    }

    const fn initial_trigger_base_set_instance() -> TriggerBaseSetInstanceRef {
        TriggerBaseSetInstanceRef::INITIAL
    }

    const fn initial_next_trigger_base_set_instance() -> u64 {
        2
    }

    /// Allocates an intentionally-new printed/base trigger-set generation.
    /// This is the sole mutation site for the serialized base-set counter.
    pub fn allocate_trigger_base_set_instance(&mut self) -> Result<(), &'static str> {
        let next = self.next_trigger_base_set_instance;
        self.next_trigger_base_set_instance = next
            .checked_add(1)
            .ok_or("trigger base-set allocator exhausted")?;
        self.trigger_base_set_instance = TriggerBaseSetInstanceRef(next);
        Ok(())
    }

    /// Appends one trigger that belongs to this object's own printed/base set,
    /// keeping `base_trigger_definitions` and the live list in lockstep and
    /// stamping a real `Printed` occurrence ref for the new slot.
    ///
    /// This is the single authority for "this object gains a trigger that is
    /// part of what it *is*" (CR 111.3 token abilities, synthesized printed
    /// riders). One that a copy effect adds (CR 707.9a) goes through
    /// [`Self::push_copy_exception_trigger`]. It exists so callers never push a
    /// bare `TriggerDefinition` into the live list: that conversion stamps
    /// `TriggerDefinitionOccurrenceRef::Unmaterialized`, which
    /// [`Self::validate_trigger_definitions`] rejects from an observable state
    /// and which `#[serde(skip_serializing)]` turns into a hard serialization
    /// failure at the WASM bridge.
    ///
    /// Grants from a *separate* source are not printed slots — those go through
    /// the grant authority (`install_trigger_candidate`) so they carry a
    /// `Granted`/`ExpandedGrant` producer key instead.
    pub fn push_printed_trigger(&mut self, definition: TriggerDefinition) {
        let base_set = self.trigger_base_set_instance;
        let printed_index = self.push_base_trigger(definition.clone(), |object, printed_index| {
            object
                .base_printed_ref
                .clone()
                .map(|printed_ref| TriggerPrintedOrigin {
                    printed_ref,
                    printed_occurrence: printed_index,
                })
        });
        self.trigger_definitions.push(TriggerEntry::new(
            TriggerDefinitionOccurrenceRef::Printed {
                base_set,
                printed_index,
            },
            definition,
        ));
    }

    /// CR 707.9a: appends one trigger that a copy effect adds to the copy
    /// ("except it has ..."). It is one of the copy's copiable values, but no
    /// card's printed slot, so its origin is `None`.
    ///
    /// A copy of a card without triggers has no origin list, and the added trigger
    /// would count as the first one printed on that card. The list is therefore
    /// written out.
    pub(crate) fn push_copy_exception_trigger(&mut self, definition: TriggerDefinition) {
        let origins = crate::game::printed_cards::base_trigger_printed_origins(self);
        self.push_printed_trigger(definition);
        if self.base_printed_ref.is_some() || !self.base_trigger_printed_origins.is_empty() {
            self.base_trigger_printed_origins = origins.iter().cloned().chain([None]).collect();
        }
    }

    /// Appends one trigger that is not a printed slot of any card, such as the
    /// one CR 702.152a gives a permanent whose blitz cost was paid, and rebuilds
    /// the live list from the base triggers.
    ///
    /// An explicit origin list gets `None` for it: an invented "this card,
    /// trigger number n" could name another trigger that the card really prints.
    /// An object without such a list still derives an origin for every slot,
    /// this one included.
    pub(crate) fn push_synthesized_trigger(&mut self, definition: TriggerDefinition) {
        self.push_base_trigger(definition, |_, _| None);
        self.materialize_base_trigger_definitions();
    }

    /// Appends one base trigger and returns its slot. `origin` is asked only when
    /// this object carries an origin list; an empty list stays empty, because it
    /// means that every origin is derived.
    fn push_base_trigger(
        &mut self,
        definition: TriggerDefinition,
        origin: impl FnOnce(&Self, usize) -> Option<TriggerPrintedOrigin>,
    ) -> usize {
        let printed_index = self.base_trigger_definitions.len();
        Arc::make_mut(&mut self.base_trigger_definitions).push(definition);
        if !self.base_trigger_printed_origins.is_empty() {
            let origin = origin(self, printed_index);
            self.base_trigger_printed_origins.push(origin);
        }
        printed_index
    }

    /// Refreshes the live entry for a printed slot that already exists in
    /// `base_trigger_definitions`, reusing that slot's index so the occurrence
    /// ref stays provable. Returns `false` when no matching base slot exists.
    pub fn relive_printed_trigger(&mut self, matches: impl Fn(&TriggerDefinition) -> bool) -> bool {
        let Some(printed_index) = self.base_trigger_definitions.iter().position(matches) else {
            return false;
        };
        let base_set = self.trigger_base_set_instance;
        if self.trigger_definitions.iter_all().any(|entry| {
            matches!(
                &entry.occurrence,
                TriggerDefinitionOccurrenceRef::Printed {
                    base_set: entry_base_set,
                    printed_index: entry_printed_index,
                } if *entry_base_set == base_set && *entry_printed_index == printed_index
            )
        }) {
            return true;
        }
        let definition = self.base_trigger_definitions[printed_index].clone();
        self.trigger_definitions.push(TriggerEntry::new(
            TriggerDefinitionOccurrenceRef::Printed {
                base_set,
                printed_index,
            },
            definition,
        ));
        true
    }

    /// Re-materializes the live base slots without changing their generation.
    /// Ordinary full/incremental layer resets and same-face rehydration use this
    /// path, preserving each printed slot's occurrence identity.
    pub fn materialize_base_trigger_definitions(&mut self) {
        self.trigger_definitions = self
            .base_trigger_definitions
            .iter()
            .cloned()
            .enumerate()
            .map(|(printed_index, definition)| {
                TriggerEntry::new(
                    TriggerDefinitionOccurrenceRef::Printed {
                        base_set: self.trigger_base_set_instance,
                        printed_index,
                    },
                    definition,
                )
            })
            .collect();
    }

    /// CR 611.2a + CR 614.3 + CR 613.1: install a replacement effect created by the
    /// resolution of a spell or ability onto this object as its host, including a
    /// cast-grant redirect attached when the spell commits to the stack.
    ///
    /// THE single authority for resolution-time object installs. Callers must never
    /// push onto `replacement_definitions` or `base_replacement_definitions`
    /// directly: a raw live push is reset away at the next layer pass (CR 613.1,
    /// `layers::seed_live_characteristics_from_base`), and a base push would put a
    /// second, unaddressable copy behind the pipeline's `ReplacementId` index and
    /// resurrect the def's runtime state — CR 615.3 "used up", CR 615.7 depletion,
    /// CR 701.19a regeneration consumption — on the next reseed.
    ///
    /// INVARIANT: a `Resolution`-origin def is never present in
    /// `base_replacement_definitions`. Violating it double-applies the effect, and
    /// it is also what makes the carry-over idempotent under mid-pass re-entry
    /// (see `reseed_replacements_carrying_resolution_effects`).
    pub(crate) fn install_resolution_replacement(&mut self, mut def: ReplacementDefinition) {
        // CR 614.3 / CR 615.3: a `Resolution`-origin def is carried across every CR 613.1
        // reset. Only carry effects with a scheduled end: an explicit expiry
        // or a stack-bound cast redirect. CR 400.7h: stack-exit cleanup retires
        // the redirect by purpose when its host leaves the stack. Effects
        // without either lifetime stay live-only and fall away at reseed.
        let expires_on_stack_exit = self.zone == Zone::Stack
            && def.purpose
                == Some(crate::types::ability::ReplacementPurpose::CastGrantedGraveyardRedirect)
            && def.active_zones.as_slice() == [Zone::Stack];
        if def.expiry.is_none() && !expires_on_stack_exit {
            self.replacement_definitions.push(def);
            return;
        }
        // Asserts the ACTUAL precondition of the carry-over: base holds no
        // `Resolution`-origin member at all. That is what
        // `reseed_replacements_carrying_resolution_effects` needs to stay
        // idempotent, and violating it causes unbounded per-pass duplication.
        //
        // Deliberately NOT `base.contains(&def)`. That form compares the
        // incoming def — necessarily still `Characteristic` at this point, since the
        // stamp is applied below — against base by full structural equality, so it
        // can collide with an identical `Characteristic` definition already in the
        // baseline. Structural equality cannot distinguish that legitimate base
        // member from a `Resolution`-origin member that would violate the invariant.
        //
        // Placed after the fail-closed return because an unbounded def is never
        // stamped and so cannot break the invariant either way. This form would also
        // have caught the transform round-trip that seeded base with a `Resolution`
        // def (issue #8485 round 5) on the next install onto that object.
        debug_assert!(
            !self
                .base_replacement_definitions
                .iter()
                .any(|d| d.is_resolution_installed()),
            "base must never hold a `Resolution`-origin replacement: the CR 613.1 \
             carry-over would then re-add it every pass, duplicating the effect"
        );
        def.origin = crate::types::ability::DefinitionOrigin::Resolution;
        self.replacement_definitions.push(def);
    }

    /// Installs a new intentional base/face/cleave trigger set and then
    /// materializes its ordered printed slots. Allocation occurs before the
    /// live entries become observable.
    pub fn install_trigger_base_definitions(
        &mut self,
        definitions: Arc<Vec<TriggerDefinition>>,
    ) -> Result<(), &'static str> {
        self.allocate_trigger_base_set_instance()?;
        self.base_trigger_definitions = definitions;
        self.base_trigger_printed_origins.clear();
        self.materialize_base_trigger_definitions();
        self.restore_token_art_baseline();
        Ok(())
    }

    /// Installs a base trigger set materialized from CR 707 copiable values,
    /// preserving each slot's semantic printed-card origin across future layer
    /// resets. An empty origin vector is the legacy/ordinary printed shape.
    pub fn install_copiable_trigger_base_definitions(
        &mut self,
        definitions: Arc<Vec<TriggerDefinition>>,
        printed_origins: Arc<Vec<Option<TriggerPrintedOrigin>>>,
    ) -> Result<(), &'static str> {
        if !printed_origins.is_empty() && printed_origins.len() != definitions.len() {
            return Err("copiable trigger origins must align with base definitions");
        }
        self.allocate_trigger_base_set_instance()?;
        self.base_trigger_definitions = definitions;
        self.base_trigger_printed_origins = printed_origins.as_ref().clone();
        self.materialize_base_trigger_definitions();
        self.restore_token_art_baseline();
        Ok(())
    }

    /// CR 708.2a + CR 315.5b: turning a permanent or a conspiracy face down
    /// clears its underlying trigger text. Empties the base triggers, their
    /// origins and the live list. Another effect can still grant a trigger to
    /// the face-down object; the next layer pass adds it to the live list.
    ///
    /// This is not a new base set, so no generation is allocated: an empty set
    /// has no slot to tell apart, and turning the object face up installs one.
    pub(crate) fn clear_trigger_base_definitions(&mut self) {
        self.base_trigger_definitions = Arc::new(Vec::new());
        self.base_trigger_printed_origins.clear();
        self.trigger_definitions = Definitions::default();
    }

    /// Keeps the base triggers that satisfy `keep`, each with its own origin,
    /// and gives the live entries of the kept ones their new slot number.
    ///
    /// The base set stays the same generation. Live entries that are not slots
    /// of this set (granted or copied ones) are left alone.
    pub(crate) fn retain_trigger_base_definitions(
        &mut self,
        keep: impl Fn(&TriggerDefinition) -> bool,
    ) {
        if self.base_trigger_definitions.iter().all(&keep) {
            return;
        }
        // Indexed by old slot: its new slot, or `None` for a dropped trigger.
        let mut kept = 0;
        let new_slots: Vec<Option<usize>> = self
            .base_trigger_definitions
            .iter()
            .map(|definition| {
                keep(definition).then(|| {
                    kept += 1;
                    kept - 1
                })
            })
            .collect();

        let mut slots = new_slots.iter();
        Arc::make_mut(&mut self.base_trigger_definitions)
            .retain(|_| slots.next().is_some_and(Option::is_some));
        // An empty origin list means that every origin is derived; it stays empty.
        let mut slots = new_slots.iter();
        self.base_trigger_printed_origins
            .retain(|_| slots.next().is_some_and(Option::is_some));

        let current_set = self.trigger_base_set_instance;
        self.trigger_definitions = self
            .trigger_definitions
            .iter_all()
            .cloned()
            .filter_map(|mut entry| {
                if let TriggerDefinitionOccurrenceRef::Printed {
                    base_set,
                    printed_index,
                } = &mut entry.occurrence
                {
                    if *base_set == current_set {
                        *printed_index = new_slots.get(*printed_index).copied().flatten()?;
                    }
                }
                Some(entry)
            })
            .collect();
    }

    /// Returns the exact source-side identity for a currently materialized
    /// trigger entry.
    pub fn trigger_definition_ref(
        &self,
        entry: &TriggerEntry,
    ) -> crate::types::ability::TriggerDefinitionRef {
        crate::types::ability::TriggerDefinitionRef {
            source: crate::types::identifiers::ObjectIncarnationRef::from_object(self),
            occurrence: entry.occurrence.clone(),
        }
    }

    /// True only for the same live source and materialized trigger occurrence.
    pub(crate) fn carries_trigger_definition(
        &self,
        reference: &crate::types::ability::TriggerDefinitionRef,
    ) -> bool {
        self.id == reference.source.object_id
            && self.incarnation == reference.source.incarnation
            && self
                .trigger_definitions
                .iter_all()
                .any(|entry| self.trigger_definition_ref(entry) == *reference)
    }

    /// Validates the object-local portion of trigger occurrence provenance.
    pub fn validate_trigger_definitions(&self) -> Result<(), &'static str> {
        if !self.base_trigger_printed_origins.is_empty()
            && self.base_trigger_printed_origins.len() != self.base_trigger_definitions.len()
        {
            return Err("copiable trigger origins do not align with the active base set");
        }
        for entry in self.trigger_definitions.iter_all() {
            match &entry.occurrence {
                TriggerDefinitionOccurrenceRef::Printed {
                    base_set,
                    printed_index,
                } => {
                    if *base_set != self.trigger_base_set_instance {
                        return Err("printed trigger refers to a noncurrent base set");
                    }
                    if self.base_trigger_definitions.get(*printed_index) != Some(&entry.definition)
                    {
                        return Err("printed trigger slot does not match the active base set");
                    }
                }
                TriggerDefinitionOccurrenceRef::Unmaterialized => {
                    return Err("observable trigger entry lacks occurrence provenance");
                }
                TriggerDefinitionOccurrenceRef::CopiedValue { .. }
                | TriggerDefinitionOccurrenceRef::KeywordCompanion { .. }
                | TriggerDefinitionOccurrenceRef::CopyRetained { .. }
                | TriggerDefinitionOccurrenceRef::Granted { .. }
                | TriggerDefinitionOccurrenceRef::ExpandedGrant { .. } => {}
            }
        }
        Ok(())
    }

    /// CR 708.2a: older saves hold face-down permanents whose triggers were
    /// cleared but whose printed origins were not. Clears those origins.
    ///
    /// Only for the shape that turning one permanent face down left behind: no
    /// base trigger, and exactly the origins that its real face, stored in
    /// `back_face`, also has. With no base trigger there is nothing left for an
    /// origin to name, and turning the permanent face up reads the stored face.
    ///
    /// Any other mismatch is left for [`Self::validate_trigger_definitions`] to
    /// refuse. A stored face with origins, but not one per trigger, can't be
    /// turned face up, and a merged permanent also has copy values that can hold
    /// a wrong origin.
    fn clear_leftover_face_down_trigger_origins(&mut self) {
        let Some(real_face) = &self.back_face else {
            return;
        };
        if self.zone == Zone::Battlefield
            && self.face_down
            && self.merged_components.is_empty()
            && self.component_face_down.is_none()
            && self.base_trigger_definitions.is_empty()
            && real_face.trigger_definitions.len() == real_face.trigger_printed_origins.len()
            && self.base_trigger_printed_origins == real_face.trigger_printed_origins
        {
            self.base_trigger_printed_origins.clear();
        }
    }

    /// Promotes a legacy payload-only live list only when its persisted base
    /// slots prove the exact ordered printed mapping. Copied and granted
    /// runtime payloads are rejected rather than guessed from equal definition
    /// bytes.
    pub fn migrate_legacy_trigger_definitions(&mut self) -> Result<(), &'static str> {
        self.clear_leftover_face_down_trigger_origins();
        let mut entries = self.trigger_definitions.iter_all().cloned().collect();
        materialize_legacy_printed_trigger_entries(
            &mut entries,
            self.base_trigger_definitions.as_slice(),
            self.trigger_base_set_instance,
        )?;
        if entries
            == self
                .trigger_definitions
                .iter_all()
                .cloned()
                .collect::<Vec<_>>()
        {
            return self.validate_trigger_definitions();
        }
        self.trigger_definitions = entries.into();
        self.validate_trigger_definitions()
    }

    fn install_perpetual_base_keyword(&mut self, keyword: &Keyword) {
        let already_present = self.base_keywords.contains(keyword);
        let records = self
            .perpetual_keyword_origins
            .get_mut()
            .get_or_insert_with(|| {
                let mut records: Vec<PerpetualKeywordRecord> = Vec::new();
                for old in self.perpetual_mods.iter().flat_map(perpetual_keywords) {
                    if !records.iter().any(|record| &record.keyword == old) {
                        records.push(PerpetualKeywordRecord {
                            keyword: old.clone(),
                            origin: PerpetualKeywordOrigin::Unknown,
                        });
                    }
                }
                Arc::new(records)
            });
        if !records.iter().any(|record| &record.keyword == keyword) {
            Arc::make_mut(records).push(PerpetualKeywordRecord {
                keyword: keyword.clone(),
                origin: if already_present {
                    PerpetualKeywordOrigin::AlreadyPresent
                } else {
                    PerpetualKeywordOrigin::Added
                },
            });
        }
        if !already_present {
            self.base_keywords.push(keyword.clone());
        }
    }

    /// CR 707.2: the spell copy's copied keywords are its own values, not
    /// instances of the original's grants. Do not change the rules ledger.
    pub(crate) fn reset_copied_keyword_origins(&mut self) {
        self.keyword_origins = DisplayOnly::default();
        static EMPTY_HISTORY: LazyLock<Arc<Vec<PerpetualKeywordRecord>>> =
            LazyLock::new(|| Arc::new(Vec::new()));
        self.perpetual_keyword_origins =
            DisplayOnly::new((!self.perpetual_mods.is_empty()).then(|| Arc::clone(&EMPTY_HISTORY)));
    }

    pub(super) fn has_perpetual_keyword_origins(&self) -> bool {
        !self.perpetual_keyword_origins.is_none()
    }

    pub(crate) fn perpetual_keyword_origins_forget(&mut self) {
        self.perpetual_keyword_origins = DisplayOnly::default();
    }

    fn perpetual_keyword_origin(&self, keyword: &Keyword) -> Option<KeywordGrantSource> {
        match self.perpetual_keyword_origins.get() {
            Some(records) => match records
                .iter()
                .find(|record| &record.keyword == keyword)?
                .origin
            {
                PerpetualKeywordOrigin::Added => Some(KeywordGrantSource::Unnamed),
                PerpetualKeywordOrigin::AlreadyPresent => None,
                PerpetualKeywordOrigin::Unknown => Some(KeywordGrantSource::Unknown),
            },
            None => self
                .perpetual_mods
                .iter()
                .flat_map(perpetual_keywords)
                .any(|old| old == keyword)
                .then_some(KeywordGrantSource::Unknown),
        }
    }

    /// Replace the persistent base power and toughness, keeping the perpetual bonus
    /// that is baked into it. CR 613.4b + CR 613.4c: a new base does not remove an
    /// effect that modifies without setting.
    fn bake_perpetual_base_pt(&mut self, power: i32, toughness: i32) {
        let (power_bonus, toughness_bonus) = self.baked_perpetual_pt_bonus();
        self.base_power = Some(saturating_pt_add(power, power_bonus));
        self.base_toughness = Some(saturating_pt_add(toughness, toughness_bonus));
        self.set_shown_perpetual_base(Some((power, toughness)));
    }

    /// CR 208.4b: start current base power and toughness from the persistent base,
    /// without the perpetual bonus baked into it.
    pub(crate) fn reset_layer_base_pt(&mut self) {
        (self.layer_base_power, self.layer_base_toughness) = match self.shown_perpetual_base() {
            Some((power, toughness)) => (Some(power), Some(toughness)),
            None => (self.base_power, self.base_toughness),
        };
    }

    /// Return live power and toughness, and their current base, to the persistent base.
    pub(crate) fn reset_pt_to_base(&mut self) {
        self.power = self.base_power;
        self.toughness = self.base_toughness;
        self.reset_layer_base_pt();
    }

    /// Apply an Alchemy "perpetually" modification to this card: record it on the
    /// object (so it persists across zones/serialization and can be re-applied
    /// after a copy rebuilds base characteristics) and edit the corresponding
    /// persistent characteristic. Increment 1: base power/toughness. A +N/+M bonus
    /// is baked into the base, and `perpetual_pt_bases` keeps the base without it.
    pub fn apply_perpetual_modification(
        &mut self,
        modification: &crate::types::ability::PerpetualModification,
        all_creature_types: &[String],
    ) {
        use crate::types::ability::{
            PerpetualGrantModification, PerpetualModification, QuantityExpr,
        };
        use crate::types::card_type::CoreType;
        match modification {
            PerpetualModification::SetBasePowerToughness { power, toughness } => {
                // The base_* fields are the persistent baseline the layer pass
                // copies into live P/T each recalc, so editing them here makes the
                // change permanent and zone-independent.
                self.bake_perpetual_base_pt(*power, *toughness);
            }
            PerpetualModification::ModifyPowerToughness {
                power,
                toughness,
                keywords,
            } => {
                // Digital-only Alchemy (no CR entry): live (non-`Fixed`)
                // exprs cannot be installed — this installer has no game
                // state to evaluate against. `effects/perpetual.rs` (the
                // single caller) freezes exprs to `Fixed` first. A live
                // expr reaching here is a bug: refuse to install AND refuse
                // to record (the post-match `perpetual_mods` push must never
                // persist an uninstalled mod — cf. the `GrantAbility`
                // wildcard note below).
                let (
                    QuantityExpr::Fixed { value: power_delta },
                    QuantityExpr::Fixed {
                        value: toughness_delta,
                    },
                ) = (power, toughness)
                else {
                    debug_assert!(
                        false,
                        "live P/T exprs must be frozen by effects/perpetual.rs"
                    );
                    return;
                };
                let base_power = self.base_power.or(self.power).unwrap_or(0);
                let base_toughness = self.base_toughness.or(self.toughness).unwrap_or(0);
                // CR 208.4b: the bonus modifies without setting, so it is not base.
                self.ensure_perpetual_pt_record()
                    .shown
                    .get_or_insert((base_power, base_toughness));
                self.base_power = Some(base_power.saturating_add(*power_delta));
                self.base_toughness = Some(base_toughness.saturating_add(*toughness_delta));
                // Mixed "perpetually gets +N/+M and gains [keywords]" (Jaheira):
                // same live+base grant as the standalone GrantKeywords arm.
                for keyword in keywords {
                    if !self.keywords.contains(keyword) {
                        self.keywords.push(keyword.clone());
                    }
                    self.install_perpetual_base_keyword(keyword);
                }
            }
            PerpetualModification::GrantKeywords { keywords } => {
                for keyword in keywords {
                    if !self.keywords.contains(keyword) {
                        self.keywords.push(keyword.clone());
                    }
                    // CR 613.1: perpetual keyword grants must survive the layer
                    // pass's `keywords = base_keywords.clone()` reset — mirror
                    // base_* P/T edits and the crew-keyword test seeding pattern.
                    self.install_perpetual_base_keyword(keyword);
                }
            }
            PerpetualModification::Become {
                creature_subtypes,
                power,
                toughness,
                keywords,
            } => {
                // CR 613.1d + CR 613.1f + CR 613.4b: update the persistent
                // type, keyword, and base-P/T baselines while retaining
                // non-creature subtypes (Artifact, Aura, etc.).
                self.sync_missing_base_characteristics();
                if !self
                    .base_card_types
                    .core_types
                    .contains(&CoreType::Creature)
                {
                    self.base_card_types.core_types.push(CoreType::Creature);
                }
                self.base_card_types.subtypes.retain(|subtype| {
                    !all_creature_types
                        .iter()
                        .any(|creature_type| creature_type.eq_ignore_ascii_case(subtype))
                });
                for subtype in creature_subtypes {
                    if !self
                        .base_card_types
                        .subtypes
                        .iter()
                        .any(|existing| existing.eq_ignore_ascii_case(subtype))
                    {
                        self.base_card_types.subtypes.push(subtype.clone());
                    }
                }
                self.bake_perpetual_base_pt(*power, *toughness);
                for keyword in keywords {
                    self.install_perpetual_base_keyword(keyword);
                }
            }
            PerpetualModification::ModifyCost { mode, amount } => {
                // CR 601.2f: realize the perpetual self-cost modifier as a
                // synthetic self-spell `ModifyCost` static. The self-spell cost collector
                // reads LIVE `static_definitions` (casting.rs `collect_self_spell_cost_modifiers`)
                // and the hand-zone layer pass re-syncs only `keywords` from base
                // (layers.rs) — so push to BOTH live and base, mirroring the GrantKeywords
                // arm (keywords + base_keywords): the live copy makes it visible to a
                // from-hand cast immediately; the base copy survives the battlefield layer
                // reset (`static_definitions = base.clone()`). `apply_perpetual_modification`
                // runs once per `ApplyPerpetual` resolution (single caller, effects/perpetual.rs)
                // so there is no double-injection; multiple distinct grants intentionally stack.
                use crate::types::ability::TargetFilter;
                use crate::types::statics::StaticMode;
                self.sync_missing_base_characteristics();
                let synthetic =
                    crate::types::ability::StaticDefinition::new(StaticMode::ModifyCost {
                        mode: *mode,
                        amount: amount.clone(),
                        spell_filter: None,
                        dynamic_count: None,
                        // CR 118.7b: no printed perpetual modifier carries the
                        // colored-only rider, so the rules default applies.
                        reach: crate::types::statics::CostReductionReach::SpillsToGeneric,
                    })
                    .affected(TargetFilter::SelfRef)
                    .active_zones(crate::types::zones::self_spell_cost_mod_active_zones());
                self.static_definitions.push(synthetic.clone());
                Arc::make_mut(&mut self.base_static_definitions).push(synthetic);
            }
            PerpetualModification::GrantAbility { modifications } => {
                // Digital-only Alchemy (no CR entry for "perpetually"): install
                // each classified quoted-ability grant onto the persistent
                // baseline so it survives every layer/zone reset, mirroring the
                // `GrantKeywords` (base_keywords) and `ModifyCost`
                // (base_static_definitions) arms above.
                //
                // Architectural note (no CR citation -- this describes the
                // Rust match's exhaustiveness, not a rule): the match below is
                // EXHAUSTIVE over `PerpetualGrantModification` -- the closed,
                // typed set of kinds this installer handles (`types/ability.rs`).
                // It carries no wildcard arm on purpose: the parser cannot
                // construct a `GrantAbility` holding an uninstallable kind
                // (`PerpetualGrantModification::try_from` is the single gate, and
                // rejects `classify_quoted_inner`'s other outputs --
                // `GrantReplacement` -- closing the whole parse),
                // and widening that gate is a compile error here until the new
                // kind is installed. A wildcard would let a widened gate record
                // the modification in `perpetual_mods` while installing nothing.
                use crate::types::ability::TargetFilter;
                use crate::types::statics::StaticMode;
                self.sync_missing_base_characteristics();
                for granted in modifications {
                    match granted {
                        PerpetualGrantModification::AddKeyword { keyword } => {
                            if !self.keywords.contains(keyword) {
                                self.keywords.push(keyword.clone());
                            }
                            self.install_perpetual_base_keyword(keyword);
                        }
                        PerpetualGrantModification::AddStaticMode { mode } => {
                            let mut synthetic =
                                crate::types::ability::StaticDefinition::new(mode.clone())
                                    .affected(TargetFilter::SelfRef);
                            // CR 113.6 + CR 601.2f: a granted self-spell cost
                            // modifier (a quoted "This spell costs {N}
                            // less/more to cast." body, classified here via
                            // `classify_quoted_inner`'s static-line path --
                            // Chronicler of Worship's own granted text is this
                            // exact shape, though Chronicler's OWN card fails
                            // closed upstream in `parse_perpetual_self_subject`
                            // for lack of a legitimate "it" antecedent and so
                            // never actually reaches this arm; see the runtime
                            // test `perpetual_grant_modify_cost_after_conjure_installs_on_conjured_object_and_reduces_cast_cost`
                            // in `effects/perpetual.rs` for a card shape that
                            // DOES reach it) must function from every zone the
                            // recipient card could be CAST from -- hand, and
                            // the other alternative-cast zones -- not just the
                            // battlefield-only default (CR 113.6b): the
                            // recipient is a card sitting in a non-battlefield
                            // zone, and `self_spell_cost_modifier_applies_before_targets`
                            // (casting.rs) gates on `active_zones` containing
                            // the spell's current zone before it ever reads
                            // the static's `StaticMode::ModifyCost` payload.
                            // Without this opt-in the installed static is a
                            // silent no-op -- Blocker 1 (review round on PR
                            // #8494). Mirrors the sibling
                            // `PerpetualModification::ModifyCost` arm above
                            // verbatim. Scoped to the self-spell cost shapes only
                            // (`ModifyCost`, plus the quoted self alternative-cost
                            // grant "You may pay {N} rather than pay this spell's
                            // mana cost" — CR 118.9 + CR 113.6e: an ability that
                            // modifies how that particular object can be played
                            // or cast functions in any zone from which it could
                            // be played or cast and also on the stack, so the
                            // recipient card carries the offer from hand): other
                            // `StaticMode` kinds this arm installs (a granted
                            // "can't block" restriction, CR 509.1b) are
                            // legitimately battlefield-only and must keep the
                            // empty (battlefield-default) `active_zones`.
                            // `affected` is forced to `SelfRef` above, so the
                            // mode match alone identifies the self-cost shape.
                            if matches!(
                                mode,
                                StaticMode::ModifyCost { .. }
                                    | StaticMode::CastWithAlternativeCost { .. }
                            ) {
                                synthetic = synthetic.active_zones(
                                    crate::types::zones::self_spell_cost_mod_active_zones(),
                                );
                            }
                            self.static_definitions.push(synthetic.clone());
                            Arc::make_mut(&mut self.base_static_definitions).push(synthetic);
                        }
                        // CR 113.3a + CR 113.3b: the quoted body classified to a
                        // full spell/activated ability -- Topsoil Turner's "{T}:
                        // Add {G}{G}." and Ethereal Grasp's "{8}: Untap this
                        // creature." (both CR 113.3b activated abilities: a cost
                        // and an effect) reach here. A quoted body that instead
                        // reads as a STATIC (CR 113.3d) but was misclassified by
                        // `classify_quoted_inner`'s spell/activated fallback --
                        // a `GenericEffect`-wrapped static smuggled in as a
                        // costless spell-kind body (Agent of Raffine's "You may
                        // spend mana as though it were mana of any color to cast
                        // this spell." used to be one; it is now the standalone
                        // concession gap) -- never reaches this arm:
                        // `PerpetualGrantModification::try_from`
                        // (`types/ability.rs`) rejects that shape upstream,
                        // since this installer has no step that would extract
                        // the nested static into `static_definitions` /
                        // `base_static_definitions`. Mirrors the NON-perpetual
                        // layer-6 `GrantAbility` apply (`game/layers.rs`): push
                        // onto BOTH the live `abilities` (so a from-hand cast
                        // sees it immediately — this grant typically lands on a
                        // card sitting in hand, not on the battlefield, so
                        // there is no layer pass to populate it from base) and
                        // `base_abilities` (so it survives the battlefield
                        // layer reset's `abilities = base_abilities.clone()`).
                        // No granter stamp: unlike an aura/equipment donor, a
                        // perpetual self-grant has no separate granting object
                        // for `GrantingObject` to name. Dedup by structural equality,
                        // matching every other perpetual-grant arm's
                        // idempotency (this function runs once per
                        // `ApplyPerpetual` resolution).
                        PerpetualGrantModification::GrantAbility { definition } => {
                            if !self.abilities.iter().any(|a| a == definition.as_ref()) {
                                Arc::make_mut(&mut self.abilities).push(*definition.clone());
                            }
                            if !self.base_abilities.iter().any(|a| a == definition.as_ref()) {
                                Arc::make_mut(&mut self.base_abilities).push(*definition.clone());
                            }
                        }
                        // Digital-only Alchemy (no CR entry for "perpetually"):
                        // the quoted body classified to a triggered ability --
                        // Jessie Zane's "When this creature enters, draw a
                        // card." Installed as a PRINTED slot via the single
                        // authority: perpetual edits are intrinsic, copiable,
                        // base-set characteristics (CR 707.9a class) that must
                        // survive the granting source -- not `Granted`, whose
                        // lifetime ties to the producer. The installed
                        // trigger's source is the recipient object; the inner
                        // "~"/"this creature" was normalized card-wide before
                        // classification, so no pronoun rebinding is needed at
                        // install. No structural-equality dedup: CR 113.2c (verified:
                        // "If an object has multiple instances of the same
                        // ability, each instance functions independently") --
                        // each `ApplyPerpetual` resolution installs one
                        // occurrence, so two independent grants of equal bodies
                        // (Oglor granting the same card twice) yield two
                        // triggers. `push_printed_trigger` mints a distinct
                        // `Printed` occurrence ref per call, and layer
                        // re-materialization rebuilds the live list
                        // slot-for-slot, so one recorded grant stays exactly
                        // one occurrence while independent grants stack.
                        PerpetualGrantModification::GrantTrigger { trigger } => {
                            self.push_printed_trigger(trigger.as_ref().clone());
                        }
                    }
                }
            }
        }
        self.perpetual_mods.push(modification.clone());
        if matches!(
            modification,
            PerpetualModification::SetBasePowerToughness { .. }
                | PerpetualModification::ModifyPowerToughness { .. }
                | PerpetualModification::Become { .. }
        ) {
            self.reset_layer_base_pt();
        }
        // Every arm above rewrites printed-base inputs: restore the derived
        // art baseline so the layer reseed can reuse live state.
        self.restore_token_art_baseline();
    }

    pub fn instance_payment_count(&self, origin: AdditionalCostOrigin) -> u32 {
        additional_cost_instance_payment_count(&self.additional_cost_payments, origin)
    }

    pub fn instance_payment_count_for_ordinal(
        &self,
        origin: AdditionalCostOrigin,
        origin_ordinal: u32,
    ) -> u32 {
        additional_cost_instance_payment_count_for_ordinal(
            &self.additional_cost_payments,
            origin,
            origin_ordinal,
        )
    }

    /// Oathbreaker RC: true for the command-zone signature spell role.
    pub fn is_signature_spell(&self) -> bool {
        self.signature_spell.is_some()
    }

    /// Oathbreaker RC: mark this command-zone object as a signature spell.
    pub fn mark_signature_spell(&mut self) {
        self.signature_spell = Some(SignatureSpellState {});
    }

    /// CR 903 + Oathbreaker RC: command-zone cards that use commander tax and
    /// zone-return handling.
    pub fn uses_command_zone_rules(&self) -> bool {
        self.is_commander || self.is_signature_spell()
    }

    /// CR 202.3d + CR 709.4/709.4b/709.4d: A split card's mana value and colors
    /// are the COMBINED value of both halves off the stack, AND for a *fused*
    /// split spell on the stack (CR 702.102b — both halves were cast). A *non-fused*
    /// split spell on the stack uses only the chosen half. When this returns
    /// `Some(bf)`, `bf` is the *other* half's back-face data (its `mana_cost`/
    /// `color` describe the half NOT stored in `self`), and the caller should
    /// combine it with `self`.
    ///
    /// CR 709.5 / CR 709.5c: A Room permanent ON THE BATTLEFIELD is characterized
    /// by its unlocked-half static abilities (the "left/right half unlocked"
    /// designations are battlefield-only, CR 709.5c), NOT this naive combine, so a
    /// Room on the battlefield is gated out here and falls through to the
    /// single-face path. A Room card OFF the battlefield still combines per
    /// CR 709.4. `room_unlocks` is populated on any Room card regardless of zone
    /// (see `apply_card_face_to_object`), so the gate keys on the actual zone —
    /// a Room card in hand/graveyard/exile has `zone != Battlefield` and combines.
    pub(super) fn split_half_to_combine(&self, zone: Zone) -> Option<&BackFaceData> {
        let bf = self.back_face.as_ref()?;
        if bf.layout_kind != Some(LayoutKind::Split) {
            return None;
        }
        // CR 709.5c: a Room on the battlefield is characterized by its unlocked
        // halves, not a naive combine.
        let is_battlefield_room = zone == Zone::Battlefield && self.room_unlocks.is_some();
        if is_battlefield_room {
            return None;
        }
        // CR 202.3d + CR 709.4d: combine off the stack, or on the stack when this
        // is a fused split spell. A non-fused split spell on the stack keeps the
        // chosen half only.
        let combine = zone != Zone::Stack || self.fused_split_spell;
        combine.then_some(bf)
    }

    /// CR 709.4c: whether this object has card type `core`, on either half for
    /// a split card. Once a half is elected for a cast, only that half is
    /// evaluated (CR 709.3a). A face-down object keeps its own type line: its
    /// real face is only stashed in `back_face`.
    pub(super) fn has_core_type(&self, core: CoreType) -> bool {
        self.card_types.core_types.contains(&core)
            || (!self.face_down && !self.cast_face_committed)
                .then(|| self.split_half_to_combine(self.zone))
                .flatten()
                .is_some_and(|half| half.card_types.core_types.contains(&core))
    }

    /// CR 709.3a + CR 709.4b: An elected split half may lose the other
    /// half's mana value and colors as it moves to the stack.
    pub(super) fn cast_changes_own_targeting_characteristics(&self) -> bool {
        self.split_half_to_combine(self.zone).is_some()
            != self.split_half_to_combine(Zone::Stack).is_some()
    }

    /// CR 202.3d + CR 709.4b: This object's mana value accounting for the split
    /// card rule. Off the stack, a split card's mana value is the combined mana
    /// value of both halves. A nonmodal back-face permanent uses its front mana cost
    /// under CR 202.3b, subject to the copy exception. Other objects use their
    /// applicable current cost (including announced X on the stack, CR 202.3e). Every off-stack
    /// mana-value read for a split-capable object must route through here rather
    /// than reading `self.mana_cost.mana_value()` directly.
    pub fn effective_mana_value(&self) -> u32 {
        // CR 202.3b + CR 707.8a: a nonmodal double-faced permanent uses its
        // own front cost, including a two-faced token. A layer-1 effect copying
        // another permanent's face supplies that face's cost instead.
        if self.zone == Zone::Battlefield
            && self.merge_kind.is_none()
            && !self.face_down
            && self.layer1_copy_effect.is_none()
            && super::transform::face_up(self) == CopiedFaceUp::TransformedBack
        {
            if let Some(front) = super::transform::stored_double_face(self)
                .filter(|face| matches!(face.layout_kind, None | Some(LayoutKind::Transform)))
            {
                return front.mana_cost.mana_value();
            }
        }
        match self.split_half_to_combine(self.zone) {
            // CR 202.3e: X = 0 off the stack, so `mana_value()` (X treated as 0)
            // on each half is the correct combined off-stack mana value. A fused
            // split spell on the stack also reaches this arm; no printed Fuse card
            // has {X} in either half, so summing X-as-0 mana values is exact there.
            Some(bf) => self.mana_cost.mana_value() + bf.mana_cost.mana_value(),
            None => self
                .mana_cost
                .mana_value_with_x(self.zone, self.cost_x_paid),
        }
    }

    /// CR 202.3d + CR 709.4/709.4b: This object's colors accounting for the split
    /// card rule. Off the stack, a split card's colors are determined from the
    /// combined mana cost of both halves; otherwise they are this object's own
    /// colors. The union is de-duplicated in canonical WUBRG order
    /// (`ManaColor::ALL`) so the result is deterministic and order-stable.
    pub fn effective_colors(&self) -> Vec<ManaColor> {
        match self.split_half_to_combine(self.zone) {
            Some(half) => self.combined_split_colors(half).collect(),
            None => self.color.clone(),
        }
    }

    pub(crate) fn with_effective_colors<T>(&self, read: impl FnOnce(&[ManaColor]) -> T) -> T {
        self.with_effective_colors_in_zone(self.zone, read)
    }

    pub(super) fn with_effective_colors_in_zone<T>(
        &self,
        zone: Zone,
        read: impl FnOnce(&[ManaColor]) -> T,
    ) -> T {
        match self.split_half_to_combine(zone) {
            Some(bf) => {
                let colors: smallvec::SmallVec<[ManaColor; 5]> =
                    self.combined_split_colors(bf).collect();
                read(&colors)
            }
            None => read(&self.color),
        }
    }

    fn combined_split_colors<'a>(
        &'a self,
        half: &'a BackFaceData,
    ) -> impl Iterator<Item = ManaColor> + 'a {
        ManaColor::ALL
            .into_iter()
            .filter(move |color| self.color.contains(color) || half.color.contains(color))
    }

    /// The other Split half to combine when this object is being cast as a FUSED
    /// split spell (CR 702.102b). `None` for non-fused casts and non-split objects,
    /// so callers combine both halves ONLY for a fused spell. Distinct from
    /// `split_half_to_combine`, which also fires for ANY split card off the stack
    /// (the object-characteristic rule, CR 709.4). `fused` is the caller's
    /// determination — either the persisted `fused_split_spell` marker
    /// (already-finalized casts) OR a pre-payment `CastingVariant::Fuse` override,
    /// which is not yet reflected in the marker while enumerating / preparing on an
    /// immutable `&GameState`. The single-face guard (`layout_kind == Split`) still
    /// applies, so a non-split object returns `None` even when `fused == true`.
    fn fused_split_half_for(&self, fused: bool) -> Option<&BackFaceData> {
        if !fused {
            return None;
        }
        self.back_face
            .as_ref()
            .filter(|bf| bf.layout_kind == Some(LayoutKind::Split))
    }

    /// CR 202.3d + CR 709.4d + CR 702.102b + CR 202.3e: The mana value of the SPELL
    /// this object represents while being cast / on the stack. For a FUSED split
    /// spell (both halves cast) this is the COMBINED mana value of both halves; for
    /// every other object it is the object's own cost, honoring announced X on the
    /// stack. Distinct from [`effective_mana_value`](Self::effective_mana_value),
    /// which ALSO combines a split card merely SITTING off the stack: mid-cast the
    /// spell is still in its origin zone yet must be characterized as its single
    /// (chosen) half unless it was fused, so restricted-mana payment metadata and
    /// spell-cast history must key on the fuse marker, not the zone. The
    /// `fused_split_spell` marker is set BEFORE mana payment so both consumers see
    /// the combined value.
    pub fn spell_mana_value(&self) -> u32 {
        self.spell_mana_value_for(self.fused_split_spell)
    }

    /// Variant-aware sibling of [`spell_mana_value`](Self::spell_mana_value).
    /// `fused` lets a pre-payment caller (option enumeration / cast preparation on
    /// an immutable `&GameState`, where the `fused_split_spell` marker is not yet
    /// set) request the COMBINED mana value a fused split spell would present to
    /// spell filters (CR 202.3d + CR 702.102b + CR 709.4d). The public
    /// [`spell_mana_value`](Self::spell_mana_value) delegates with the persisted
    /// marker so its existing callers stay byte-identical.
    pub fn spell_mana_value_for(&self, fused: bool) -> u32 {
        match self.fused_split_half_for(fused) {
            // Fuse cards carry no {X} in either half, so summing X-as-0 mana values
            // is exact (CR 202.3e is moot here).
            Some(bf) => self.mana_cost.mana_value() + bf.mana_cost.mana_value(),
            None => self
                .mana_cost
                .mana_value_with_x(self.zone, self.cost_x_paid),
        }
    }

    /// CR 601.2a + CR 202.3e: The mana value of the spell this object represents
    /// once its caster has announced `x` for the `{X}` in its mana cost. A spell
    /// being cast is on the stack (CR 601.2a), so its announced X counts — even
    /// though the engine keeps the card in its origin zone until the cast is
    /// finalized and only stamps `cost_x_paid` after payment. Casting-legality
    /// checks that read the spell's qualities after the X announcement project
    /// the mana value through here rather than through the zone-gated
    /// [`spell_mana_value_for`](Self::spell_mana_value_for).
    pub fn spell_mana_value_with_announced_x(&self, fused: bool, x: u32) -> u32 {
        match self.fused_split_half_for(fused) {
            // Fuse cards carry no {X} in either half (see `spell_mana_value_for`).
            Some(bf) => self.mana_cost.mana_value() + bf.mana_cost.mana_value(),
            None => self.mana_cost.mana_value_with_x(Zone::Stack, Some(x)),
        }
    }

    /// CR 202.3d + CR 709.4d + CR 702.102b: The colors of the SPELL this object
    /// represents while being cast / on the stack — the COMBINED colors of both
    /// halves for a fused split spell, otherwise the object's own colors. See
    /// [`spell_mana_value`](Self::spell_mana_value) for why this keys on the
    /// `fused_split_spell` marker rather than the zone gate used by
    /// `effective_colors`.
    pub fn spell_colors(&self) -> Vec<ManaColor> {
        self.spell_colors_for(self.fused_split_spell)
    }

    /// Variant-aware sibling of [`spell_colors`](Self::spell_colors). `fused`
    /// requests the COMBINED colors (CR 202.3d + CR 702.102b) a fused split spell
    /// would present pre-payment, before the `fused_split_spell` marker is set.
    /// The public [`spell_colors`](Self::spell_colors) delegates with the marker.
    pub fn spell_colors_for(&self, fused: bool) -> Vec<ManaColor> {
        match self.fused_split_half_for(fused) {
            Some(bf) => ManaColor::ALL
                .into_iter()
                .filter(|c| self.color.contains(c) || bf.color.contains(c))
                .collect(),
            None => self.color.clone(),
        }
    }

    /// CR 708.4 + CR 702.37c / CR 702.168b: Whether the SPELL this object
    /// represents is being cast FACE DOWN — a morph/megamorph/disguise card put
    /// on the stack as a blank 2/2 creature spell for {3} — as opposed to merely
    /// carrying `face_down = true`.
    ///
    /// Those differ, and the difference is why this must not read raw
    /// `face_down`: CR 702.143a exiles a foretold card "from their hand face
    /// down" and then lets its owner cast it — hideaway and other exile/library
    /// concealment work the same way — so `face_down` is set while the card
    /// waits in exile, yet nothing grants that cast the CR 708.4 permission to
    /// be turned face down, and the spell goes on the stack face up. The
    /// discriminator is
    /// `face_down && back_face.is_some()`: `continue_cast_face_down` is the only
    /// path that presents a spell with a blanked object, because it turns the
    /// object face down through `apply_face_down_entry_profile`, which stashes
    /// the real card in `back_face` (CR 708.2 copiable-value blank). A
    /// foretold/hideaway object keeps `back_face = None` — its characteristics
    /// are intact in exile, it is not blanked — and a DFC / adventure / transform
    /// object carries `back_face` with `face_down = false`, so neither side
    /// reads `true` here. Manifest and cloak objects are face-down permanents put
    /// onto the battlefield by effects, never cast, so they never reach a spell
    /// seam at all.
    ///
    /// Single authority for that question: the restricted-mana payment seam
    /// (`build_spell_meta` → `SpellMeta::is_face_down`, CR 106.6) and the
    /// spell-filter projection (`spell_cast_record_from_object_for`) both ask
    /// here rather than each re-deriving it.
    pub fn spell_is_cast_face_down(&self) -> bool {
        self.face_down && self.back_face.is_some()
    }

    /// CR 702.102b + CR 709.4d: Restore the combined card types and colors of
    /// a fused split spell after a characteristic reset. The fusion marker is
    /// cast-state, while the union is a derived stack characteristic and must
    /// therefore be re-applied on every layer pass.
    pub fn restore_fused_split_characteristics(&mut self) {
        if self.zone != Zone::Stack || !self.fused_split_spell {
            return;
        }
        let right_half_characteristics = self
            .back_face
            .as_ref()
            .filter(|back| back.layout_kind == Some(LayoutKind::Split))
            .map(|back| (back.card_types.core_types.clone(), back.color.clone()));
        if let Some((core_types, colors)) = right_half_characteristics {
            for core_type in core_types {
                if !self.card_types.core_types.contains(&core_type) {
                    self.card_types.core_types.push(core_type);
                }
            }
            for color in colors {
                if !self.color.contains(&color) {
                    self.color.push(color);
                }
            }
        }
    }

    /// CR 603.10 + CR 400.7: Snapshot this object's public characteristics
    /// for a zone-change event. The record captures state *at the moment of
    /// the move* so zone-change trigger filters and past-tense conditions
    /// evaluate against the event-time object, not its post-move shape.
    pub fn snapshot_for_zone_change(
        &self,
        object_id: ObjectId,
        from: Option<Zone>,
        to: Zone,
    ) -> crate::types::game_state::ZoneChangeRecord {
        crate::types::game_state::ZoneChangeRecord {
            object_id,
            name: self.name.clone(),
            core_types: self.card_types.core_types.clone(),
            subtypes: self.card_types.subtypes.clone(),
            supertypes: self.card_types.supertypes.clone(),
            keywords: self.keywords.clone(),
            trigger_definitions: self.trigger_definitions.iter_all().cloned().collect(),
            departure_copy: None,
            pile_hand_controller: None,
            trigger_source_context: Some(TriggerSourceContext {
                identity: ObjectIdentityBinding::new(
                    ObjectIncarnationRef::from_object(self),
                    from.unwrap_or(self.zone),
                ),
                lki: self.snapshot_public_characteristics(),
                card_id: self.card_id,
                printed_ref: self.printed_ref.clone(),
                printing: self.printing.clone(),
                is_token: self.is_token,
                created_outside_game: self.created_outside_game,
                face_down: self.face_down,
                mana_cost: self.mana_cost.clone(),
                transformed: self.transformed,
                // CR 701.27h: latch the authority's answer for this incarnation; the raw bit
                // above stays for reconstruction.
                transformed_permanent: crate::game::transform::is_transformed_permanent(self),
                is_renowned: self.is_renowned,
                is_saddled: self.is_saddled,
                echo_due: self.echo_due,
                harnessed: self.harnessed,
                saddled_by: self.saddled_by.clone(),
                convoked_creatures: self.convoked_creatures.clone(),
                case_state: crate::game::printed_cards::effective_case_state(self),
                class_level: self.class_level,
                trigger_entries: self.trigger_definitions.iter_all().cloned().collect(),
                timestamp: self.timestamp,
                entered_battlefield_turn: self.entered_battlefield_turn,
                paired_with: self.paired_with,
                pair_controller: self.pair_controller,
                attached_to: self.attached_to,
                attachments: Vec::new(),
                linked_exile_snapshot: Vec::new(),
                cards_exiled_this_turn: Vec::new(),
                combat_status: Default::default(),
                cast_from_zone: self.cast_from_zone,
                played_from_zone: self.played_from_zone,
                entered_via_ability_source: self.entered_via_ability_source,
                cast_controller: self.cast_controller,
                phase_status: self.phase_status,
                cast_variant_paid: self.cast_variant_paid,
                cast_timing_permission: self.cast_timing_permission,
                cost_x_paid: self.cost_x_paid,
                cast_spell_keywords: self.cast_spell_keywords.clone(),
                // `cast_casualty_grant_sources` is not carried: the casualty
                // copy trigger reads the live spell on the stack.
                mana_spent_to_cast: self.mana_spent_to_cast,
                colors_spent_to_cast: self.colors_spent_to_cast.clone(),
                mana_spent_to_cast_amount: self.mana_spent_to_cast_amount,
                // CR 400.7d + CR 603.4: latched WITH the bool/color/amount
                // stamps above — a source-qualified rider ("mana from a
                // Treasure spent to cast it") reads this vector at its
                // resolution re-check after the source has left and the live
                // vector was cleared at the exit boundary (CR 400.7).
                mana_spent_source_snapshots: self.mana_spent_source_snapshots.clone(),
                kickers_paid: self.kickers_paid.clone(),
                additional_cost_payment_count: self.additional_cost_payment_count,
                additional_cost_payments: self.additional_cost_payments.clone(),
                gift_recipient: self.gift_recipient,
                cast_cost_paid_object: self.cast_cost_paid_object.clone(),
                granting_object: None,
                subject_scope: crate::types::game_state::SubjectIncarnationScope::Live,
            }),
            power: (self.power).into(),
            toughness: (self.toughness).into(),
            // CR 208.4b + CR 613.4b: Snapshot the layer-7b base values the same
            // way `power`/`toughness` capture the post-layer-7 current values,
            // so `PtComparison { scope: Base }` look-back filters read the
            // event-time base (a base-1/1 with a +1/+1 counter records base 1,
            // current 2).
            base_power: (self.effective_base_power(Reader::Bookkeeping)).into(),
            base_toughness: (self.effective_base_toughness(Reader::Bookkeeping)).into(),
            // CR 709.4b: Off the stack, a split card's colors are the combined
            // colors of both halves (`effective_colors` no-ops for single-face).
            colors: self.effective_colors(),
            // CR 202.3d + CR 202.3e: On the stack, X equals the announced value
            // and a split spell's mana value is the chosen half; off the stack a
            // split card's mana value is the combined value of both halves.
            mana_value: self.effective_mana_value(),
            controller: self.controller,
            owner: self.owner,
            library_pile_seat: Default::default(),
            arrival: crate::types::game_state::ArrivalIdentity {
                owner: self.owner,
                controller: self.controller,
            },
            from_zone: from,
            cast_from_zone: self.cast_from_zone,
            played_from_zone: self.played_from_zone,
            to_zone: to,
            attachments: Vec::new(),
            linked_exile_snapshot: Vec::new(),
            // CR 111.1: Token-ness is a stable identity of the object,
            // snapshotted for post-LTB trigger-filter evaluation (e.g.,
            // "whenever a creature token dies").
            is_token: self.is_token,
            combat_status: Default::default(),
            // CR 509.1g: filled in by the zone-change authority from live combat
            // (`combat::live_block_pairs_of`); the object alone cannot answer it.
            block_pairs: Vec::new(),
            co_departed: Vec::new(),
            co_entered: Vec::new(),
            instruction_lead: None,
            attached_to: self.attached_to,
            // CR 400.7: filled in by `move_to_zone` from the live object AFTER the
            // battlefield-entry incarnation bump; `None` here (pre-entry snapshot).
            entered_incarnation: None,
            turn_zone_change_index: 0,
            recorded_turn_number: 0,
            // CR 701.60b: Snapshot suspected status at the moment of the move,
            // before `move_to_zone` resets the live flag — so an LTB / cost-paid
            // look-back ("the sacrificed creature was suspected") reads it.
            is_suspected: self.is_suspected,
            // CR 723.3a + CR 603.4: Snapshot the prepared designation at the
            // moment of the move, before `move_to_zone` clears it — so a
            // departed source's intervening-if recheck ("isn't prepared")
            // reads the exit-time value through the LKI record.
            was_prepared: self.prepared.is_some(),
            departed_face_down: Some(FaceState::from_face_down(self.face_down)),
            // CR 800.4a: stamped by the player-leaves-game procedure, which owns
            // that fact; every other move is an ordinary move.
            departure: crate::types::game_state::ZoneDeparture::Moved,
        }
    }

    pub fn sync_missing_base_characteristics(&mut self) {
        if self.base_characteristics_initialized {
            return;
        }

        if self.base_power.is_none() && self.power.is_some() {
            self.base_power = self.power;
        }
        if self.layer_base_power.is_none() {
            self.layer_base_power = self.base_power;
        }
        if self.base_toughness.is_none() && self.toughness.is_some() {
            self.base_toughness = self.toughness;
        }
        if self.layer_base_toughness.is_none() {
            self.layer_base_toughness = self.base_toughness;
        }
        if self.base_loyalty.is_none() && self.loyalty.is_some() {
            self.base_loyalty = self.loyalty;
        }
        if self.base_printed_loyalty.is_none() && self.printed_loyalty.is_some() {
            self.base_printed_loyalty = self.printed_loyalty;
        }
        if self.base_name.is_empty() && !self.name.is_empty() {
            self.base_name = self.name.clone();
        }
        if self.base_card_types == CardType::default() && self.card_types != CardType::default() {
            self.base_card_types = self.card_types.clone();
        }
        if self.base_mana_cost == ManaCost::default() && self.mana_cost != ManaCost::default() {
            self.base_mana_cost = self.mana_cost.clone();
        }
        if self.base_keywords.is_empty() && !self.keywords.is_empty() {
            self.base_keywords = self.keywords.clone();
        }
        if self.base_abilities.is_empty() && !self.abilities.is_empty() {
            // Both sides are `Arc<Vec<_>>` — refcount-only clone.
            self.base_abilities = Arc::clone(&self.abilities);
        }
        #[cfg(any(test, feature = "test-support"))]
        self.materialize_test_fixture_trigger_base();
        if self.base_replacement_definitions.is_empty() && !self.replacement_definitions.is_empty()
        {
            // CR 613.1: a layer baseline back-fill must not capture a live
            // resolution-created replacement. Doing so would put it in base AND
            // in the carried set, double-applying it and resurrecting its
            // consumed/depleted runtime state at the next reseed. This function is
            // the ONLY production path in the tree
            // that can copy the live store into base; the filter is what makes
            // `reseed_replacements_carrying_resolution_effects`'s idempotence
            // invariant ("no baseline ever contains a `Resolution` member")
            // unconditional rather than true only in practice. Reachable only on a
            // fixture whose base was never initialized (the function is gated on
            // `base_characteristics_initialized`).
            let carried: Vec<ReplacementDefinition> = self
                .replacement_definitions
                .iter_all()
                .filter(|d| !d.is_resolution_installed())
                .cloned()
                .collect();
            if !carried.is_empty() {
                self.base_replacement_definitions = Arc::new(carried);
            }
        }
        if self.base_static_definitions.is_empty() && !self.static_definitions.is_empty() {
            self.base_static_definitions =
                Arc::new(self.static_definitions.iter_all().cloned().collect());
        }
        if self.base_color.is_empty() && !self.color.is_empty() {
            self.base_color = self.color.clone();
        }
        if self.base_printed_ref.is_none() && self.printed_ref.is_some() {
            self.base_printed_ref = self.printed_ref.clone();
        }

        self.base_characteristics_initialized = true;
        // Base inputs may have been back-filled above: restore the derived
        // art baseline so later reseeds reuse coherent live state.
        self.restore_token_art_baseline();
    }

    /// Test-fixture-only construction seam for pre-identity unit fixtures.
    ///
    /// Production restore never calls this: deserialization instead requires
    /// `migrate_legacy_trigger_definitions` to prove every legacy payload from
    /// persisted printed slots. Keeping the compatibility path behind the same
    /// `test-support` boundary as scenario construction makes that distinction
    /// explicit rather than dependent on layer-flush call order.
    #[cfg(any(test, feature = "test-support"))]
    pub fn materialize_test_fixture_trigger_base(&mut self) {
        if self.base_trigger_definitions.is_empty() && !self.trigger_definitions.is_empty() {
            self.base_trigger_definitions = Arc::new(
                self.trigger_definitions
                    .iter_all()
                    .map(|entry| entry.definition.clone())
                    .collect(),
            );
            self.materialize_base_trigger_definitions();
        }
    }

    pub fn new(id: ObjectId, card_id: CardId, owner: PlayerId, name: String, zone: Zone) -> Self {
        GameObject {
            id,
            card_id,
            owner,
            base_controller: Some(owner),
            controller: owner,
            zone,
            display_visible_to_viewer: false,
            tapped: false,
            face_down: false,
            face_down_cause: None,
            face_down_marks_public: None,
            class_level_public: false,
            case_solved_public: false,
            flipped: false,
            transformed: false,
            transformation_count: 0,
            modal_back_face: false,
            cast_face_committed: false,
            damage_marked: 0,
            dealt_deathtouch_damage: false,
            dealt_damage_kinds: DealtDamageKinds::default(),
            attached_to: None,
            attachments: Vec::new(),
            protection_start_snapshots: HashMap::new(),
            legacy_protection_start_exempt_attachments: HashMap::new(),
            protection_provenance: Vec::new(),
            keyword_origins: DisplayOnly::default(),
            protection_start_grants: Vec::new(),
            paired_with: None,
            pair_controller: None,
            counters: HashMap::new(),
            intensity: 0,
            perpetual_mods: Vec::new(),
            perpetual_keyword_origins: DisplayOnly::default(),
            name: name.clone(),
            power: None,
            toughness: None,
            layer_base_power: None,
            layer_base_toughness: None,
            loyalty: None,
            printed_loyalty: None,
            defense: None,
            token_rules_text: None,
            card_types: CardType::default(),
            attraction_lights: Vec::new(),
            in_attraction_deck: false,
            in_contraption_deck: false,
            is_horde_deck_token: false,
            horde_library_rarity: None,
            contraption_sprocket: None,
            stickers: Vec::new(),
            mana_cost: ManaCost::default(),
            keywords: Vec::new(),
            abilities: Arc::new(Vec::new()),
            trigger_definitions: Definitions::default(),
            replacement_definitions: Definitions::default(),
            static_definitions: Definitions::default(),
            static_grant_timestamps: smallvec::SmallVec::new(),
            color: Vec::new(),
            printed_ref: None,
            printing: DisplayOnly::default(),
            base_printed_ref: None,
            base_printing: DisplayOnly::default(),
            token_image_ref: None,
            token_art: None,
            source_related_token_ids: Vec::new(),
            spellbook: Vec::new(),
            parse_warnings: Vec::new(),
            back_face: None,
            double_faced_token_alternative: None,
            specialize_faces: None,
            specialized_color: None,
            base_power: None,
            base_toughness: None,
            perpetual_pt_bases: None,
            base_name: name.clone(),
            base_loyalty: None,
            base_printed_loyalty: None,
            base_defense: None,
            base_card_types: CardType::default(),
            base_mana_cost: ManaCost::default(),
            base_keywords: Vec::new(),
            base_abilities: Arc::new(Vec::new()),
            base_trigger_definitions: Default::default(),
            base_trigger_printed_origins: Vec::new(),
            trigger_base_set_instance: TriggerBaseSetInstanceRef::INITIAL,
            next_trigger_base_set_instance: 2,
            trigger_occurrence_state: TriggerOccurrenceState::default(),
            base_replacement_definitions: Default::default(),
            base_static_definitions: Default::default(),
            base_color: Vec::new(),
            base_characteristics_initialized: false,
            timestamp: 0,
            incarnation: 0,
            entered_battlefield_turn: None,
            discarded_turn: None,
            summoning_sick: false,
            echo_due: false,
            cast_variant_paid: None,
            cast_cost_paid_object: None,
            entered_via_ability_source: None,
            entry_group: None,
            cast_timing_permission: None,
            cost_x_paid: None,
            fused_split_spell: false,
            kickers_paid: Vec::new(),
            gift_recipient: None,
            additional_cost_payment_count: 0,
            additional_cost_payments: Vec::new(),
            convoked_creatures: Vec::new(),
            chosen_modes: Vec::new(),
            bestow_form: None,
            prototype_form: None,
            mutate_form: None,
            merged_components: Vec::new(),
            merge_kind: None,
            pre_merge_is_token: None,
            component_face_down: None,
            merge_layer_effect_id: None,
            split_from_merge_survivor: None,
            cleave_form: None,
            cleave_variant: None,
            unimplemented_mechanics: Vec::new(),
            has_summoning_sickness: false,
            has_mana_ability: false,
            mana_ability_index: None,
            devotion: None,
            available_mana_pips: Vec::new(),
            blocked_abilities: Vec::new(),
            loyalty_activations_this_turn: 0,
            extra_loyalty_activations_this_turn: 0,
            is_commander: false,
            signature_spell: None,
            commander_tax: None,
            is_renowned: false,
            is_emblem: false,
            is_conspiracy: false,
            agenda_name_count: 0,
            emblem_source: None,
            linked_ability_source: None,
            is_token: false,
            is_copy: false,
            created_outside_game: false,
            display_source: DisplaySource::Card,
            modal: None,
            additional_cost: None,
            strive_cost: None,
            casting_restrictions: Vec::new(),
            casting_options: Vec::new(),
            casting_permissions: Vec::new(),
            foretold: false,
            exiled_by: None,
            chosen_attributes: Vec::new(),
            linked_color: LinkedColor::Undefined,
            secret_chosen_names: Vec::new(),
            goaded_by: std::collections::HashSet::new(),
            detained_by: std::collections::HashSet::new(),
            is_suspected: false,
            monstrous: false,
            harnessed: false,
            prepared: None,
            prepared_copy_source: None,
            is_saddled: false,
            saddled_by: Vec::new(),
            damage_assignment_basis: None,
            assigns_damage_as_though_unblocked: false,
            assigns_no_combat_damage: false,
            case_state: None,
            room_unlocks: None,
            copied_room_halves: None,
            copied_prepare_face: None,
            copied_solve_condition: None,
            layer1_name_origin: None,
            granted_abilities_from: None,
            self_granted_ability_slots: std::collections::BTreeSet::new(),
            transient_granted_ability_effects: std::collections::BTreeMap::new(),
            layer1_copy_effect: None,
            base_name_origin: None,
            class_level: None,
            cast_from_zone: None,
            copied_from_zone: None,
            cast_occurrence: None,
            cast_permission_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            spell_announcement: None,
            cast_controller: None,
            cast_spell_keywords: Vec::new(),
            cast_casualty_grant_sources: Vec::new(),
            exile_from_stack_linked_source: None,
            exile_from_stack_rider: None,
            played_from_zone: None,
            mana_spent_to_cast: false,
            colors_spent_to_cast: ColoredManaCount::default(),
            mana_spent_to_cast_amount: 0,
            phyrexian_life_paid: 0,
            mana_spent_source_snapshots: Vec::new(),
            phase_status: PhaseStatus::PhasedIn,
            mana_spent_to_activate: crate::types::ability::ActivationManaSpend::default(),
        }
    }

    /// CR 708.2 + CR 708.5: forget the physical card's printing on the authoritative object at the
    /// moment the object becomes able to hide its name (turned face down, or merged). Nothing writes a
    /// printing after an object is created except a clone of an existing object, so a concealed
    /// printing stays concealed through every later face rewrite (turn up, flip, specialize,
    /// transform, reload) and every capture of the object carries none.
    pub(crate) fn conceal_printing(&mut self) {
        self.printing = DisplayOnly::default();
        self.base_printing = DisplayOnly::default();
    }

    /// Capture public object characteristics for event-time look-back queries.
    pub fn snapshot_public_characteristics(&self) -> LKISnapshot {
        LKISnapshot {
            name: self.name.clone(),
            token_image_ref: self.token_image_ref.clone(),
            power: (self.power).into(),
            toughness: (self.toughness).into(),
            // CR 208.4b + CR 613.4b: Layer-7b base values, mirroring how
            // `power`/`toughness` capture the post-layer-7 current values.
            base_power: (self.effective_base_power(Reader::Bookkeeping)).into(),
            base_toughness: (self.effective_base_toughness(Reader::Bookkeeping)).into(),
            // CR 202.3d + CR 709.4b: combined mana value / colors for a split card
            // off the stack (no-op for single-face, on-stack, and battlefield
            // Rooms, which gate out) so look-back queries read the CR-correct
            // characteristics — mirrors `snapshot_for_zone_change`.
            mana_value: self.effective_mana_value(),
            controller: self.controller,
            owner: self.owner,
            card_types: self.card_types.core_types.clone(),
            subtypes: self.card_types.subtypes.clone(),
            supertypes: self.card_types.supertypes.clone(),
            keywords: self.keywords.clone(),
            colors: self.effective_colors(),
            chosen_attributes: self.chosen_attributes.clone(),
            counters: (self.counters.clone()).into(),
            // CR 110.5: Capture live tap status. This snapshot is taken while the
            // object is still in its public zone (mana-spent / attack-declaration
            // captures), so `self.tapped` is authoritative.
            tapped: self.tapped,
            // CR 701.60b: Capture live suspected status. Taken while the object is
            // still on the battlefield (cost-paid snapshot precedes the sacrifice
            // zone-change that resets the flag), so `self.is_suspected` is authoritative.
            is_suspected: self.is_suspected,
            // CR 723.3a: Capture the live prepared designation. Taken while the
            // object is still in its public zone, so `self.prepared` is
            // authoritative.
            was_prepared: self.prepared.is_some(),
            // CR 701.54b: the designation lives in game state, which this
            // object-only snapshot cannot read; the protection matcher reads a
            // departed source's exit snapshot (`zones::capture_exit_lki`), not this.
            ring_bearer_of: None,
            // Empty by construction, NOT by choice: classifying an attachment as
            // Aura/Equipment requires looking each attached object up in `GameState`
            // (see `zones::capture_attachment_snapshot`), and this method has only
            // `&self`. Callers that need the attachment look-back (the CR 608.2h
            // battlefield-exit LKI) go through `apply_zone_exit_cleanup`, which does
            // have `&GameState` and populates it. The damage-source and mana-spent
            // snapshots that use this method never ask an attachment predicate, so an
            // empty set here is the same fail-closed answer they got before.
            attachments: Vec::new(),
            // Empty by construction, NOT by choice: CR 106.7 needs `&GameState`
            // (e.g. a Reflecting Pool's could-produce set reads the lands its
            // controller controls). State-aware captures fill it via
            // `mana_sources::snapshot_with_produceable_mana_types`.
            produceable_mana_types: Vec::new(),
            // CR 608.2h: the trigger-time copy a latched source falls back to
            // when no exit record survives for its incarnation.
            intensity: self.intensity,
        }
    }

    /// CR 603.10 + CR 400.7: write an observed projection's characteristics and battlefield
    /// status onto this object — the field-for-field inverse of the `TriggerSourceContext`
    /// `snapshot_for_zone_change` builds. Builds a read-only view for filter evaluation; never
    /// applied to an object in `GameState`.
    ///
    /// Abilities (`trigger_entries`) are not projected; the base object supplies them. The
    /// projection's state-level relationships with no `GameObject` counterpart
    /// (`linked_exile_snapshot`, `cards_exiled_this_turn`, `combat_status`, `granting_object`)
    /// are left to their state-level authorities.
    /// `transformed_permanent` is a derived rules answer with no `GameObject` field and is not
    /// written back; the skeleton view in `filter::matches_target_filter_on_entry_observation`
    /// installs it.
    pub(crate) fn overlay_source_projection(&mut self, context: &TriggerSourceContext) {
        let lki = &context.lki;
        // Identity.
        self.incarnation = context.identity.reference.incarnation;
        // allow-raw-zone: writes a detached read-only view for filter evaluation, never an object in `GameState`; no zone change occurs (CR 603.10).
        self.zone = context.identity.expected_zone;
        self.card_id = context.card_id;
        self.printed_ref = context.printed_ref.clone();
        self.token_image_ref = lki.token_image_ref.clone();
        // Public characteristics (layer-applied at observation time).
        self.name = lki.name.clone();
        self.power = lki.power.read(Reader::Bookkeeping);
        self.toughness = lki.toughness.read(Reader::Bookkeeping);
        self.layer_base_power = lki.base_power.read(Reader::Bookkeeping);
        self.layer_base_toughness = lki.base_toughness.read(Reader::Bookkeeping);
        self.controller = lki.controller;
        self.owner = lki.owner;
        self.card_types.core_types = lki.card_types.clone();
        self.card_types.subtypes = lki.subtypes.clone();
        self.card_types.supertypes = lki.supertypes.clone();
        self.keywords = lki.keywords.clone();
        self.color = lki.colors.clone();
        self.chosen_attributes = lki.chosen_attributes.clone();
        self.counters = lki.counters.read(Reader::Bookkeeping).clone();
        self.tapped = lki.tapped;
        self.is_suspected = lki.is_suspected;
        self.intensity = lki.intensity;
        // Relationships.
        self.attachments = context
            .attachments
            .iter()
            .map(|attachment| attachment.object_id)
            .collect();
        self.attached_to = context.attached_to;
        self.paired_with = context.paired_with;
        self.pair_controller = context.pair_controller;
        // Object status and as-cast / as-entered facts.
        self.is_token = context.is_token;
        self.created_outside_game = context.created_outside_game;
        self.face_down = context.face_down;
        self.mana_cost = context.mana_cost.clone();
        self.transformed = context.transformed;
        self.is_renowned = context.is_renowned;
        self.is_saddled = context.is_saddled;
        self.echo_due = context.echo_due;
        self.harnessed = context.harnessed;
        self.saddled_by = context.saddled_by.clone();
        self.convoked_creatures = context.convoked_creatures.clone();
        self.case_state = context.case_state.clone();
        self.class_level = context.class_level;
        self.timestamp = context.timestamp;
        self.entered_battlefield_turn = context.entered_battlefield_turn;
        self.cast_from_zone = context.cast_from_zone;
        self.played_from_zone = context.played_from_zone;
        self.entered_via_ability_source = context.entered_via_ability_source;
        self.cast_controller = context.cast_controller;
        self.phase_status = context.phase_status;
        self.cast_variant_paid = context.cast_variant_paid;
        self.cast_timing_permission = context.cast_timing_permission;
        self.cost_x_paid = context.cost_x_paid;
        self.cast_spell_keywords = context.cast_spell_keywords.clone();
        self.mana_spent_to_cast = context.mana_spent_to_cast;
        self.colors_spent_to_cast = context.colors_spent_to_cast.clone();
        self.mana_spent_to_cast_amount = context.mana_spent_to_cast_amount;
        self.mana_spent_source_snapshots = context.mana_spent_source_snapshots.clone();
        self.kickers_paid = context.kickers_paid.clone();
        self.additional_cost_payment_count = context.additional_cost_payment_count;
        self.additional_cost_payments = context.additional_cost_payments.clone();
        self.gift_recipient = context.gift_recipient;
        self.cast_cost_paid_object = context.cast_cost_paid_object.clone();
    }

    /// CR 106.3 + CR 601.2h: the distinct type lines of the sources whose mana was
    /// spent to cast this spell.
    pub(crate) fn mana_source_types(&self) -> Vec<CardType> {
        let mut types: Vec<CardType> = Vec::new();
        for snapshot in &self.mana_spent_source_snapshots {
            let source = CardType {
                supertypes: snapshot.lki.supertypes.clone(),
                core_types: snapshot.lki.card_types.clone(),
                subtypes: snapshot.lki.subtypes.clone(),
            };
            if !types.contains(&source) {
                types.push(source);
            }
        }
        types
    }

    /// CR 106.3 + CR 601.2h: Capture the public source characteristics needed
    /// by source-qualified "mana spent to cast" effects.
    pub fn snapshot_for_mana_spent(&self) -> LKISnapshot {
        self.snapshot_public_characteristics()
    }

    /// CR 508.1a: Capture the public characteristics of a creature when it is
    /// declared as an attacker, so later "attacked with <quality> this turn"
    /// queries do not depend on the attacker still existing.
    pub fn snapshot_for_attack_declaration(&self, object_id: ObjectId) -> AttackDeclarationRecord {
        AttackDeclarationRecord {
            object_id,
            incarnation: Some(self.incarnation),
            ordinal_this_turn: None,
            lki: self.snapshot_public_characteristics(),
            is_token: self.is_token,
            is_commander: self.is_commander,
        }
    }

    /// CR 400.7: Advance this object's incarnation epoch by one. The single bump
    /// primitive — every real zone change (battlefield entry via
    /// `reset_for_battlefield_entry`, and every non-battlefield move in the zone
    /// movers) routes through here so a self-reference captured for the previous
    /// incarnation no longer matches the new object.
    pub fn bump_incarnation(&mut self) {
        self.incarnation += 1;
    }

    /// CR 400.7: Reset transient battlefield state when a permanent enters the battlefield.
    /// A permanent entering the battlefield is a new object with no memory of its previous
    /// existence. Callers that need enter_tapped=true override `tapped` after this call.
    ///
    /// A Room entering this way is a Room card's own printed halves
    /// (`RoomDoorAssignment::PrintedHalves`).
    pub fn reset_for_battlefield_entry(&mut self, turn_number: u32, timestamp: u64) {
        self.reset_for_battlefield_entry_with_room_text(
            turn_number,
            timestamp,
            RoomDoorAssignment::PrintedHalves,
        );
    }

    /// CR 400.7: `reset_for_battlefield_entry`, with where a Room's door
    /// assignment comes from (CR 709.5).
    pub(crate) fn reset_for_battlefield_entry_with_room_text(
        &mut self,
        turn_number: u32,
        timestamp: u64,
        room_text: RoomDoorAssignment,
    ) {
        // CR 400.7: This (re-)entry creates a new object at the same storage id.
        // Bump the incarnation so self-references captured by abilities created
        // for the previous incarnation no longer match this permanent.
        self.bump_incarnation();
        // CR 613.7d: an object receives a timestamp when it enters a zone. Stage 2
        // stamps battlefield entries only; all-zone entry stamping (graveyard/exile-
        // functioning statics) is a deferred hook (see scope boundary).
        self.timestamp = timestamp;
        self.base_controller = Some(self.owner);
        self.controller = self.owner;
        self.entered_battlefield_turn = Some(turn_number);
        // CR 731.3c + CR 400.7: a split-out merge component that (re-)enters the
        // battlefield is a fresh permanent — drop the survivor back-link so it is
        // not re-collected by a later continuity-reference return.
        self.split_from_merge_survivor = None;
        // CR 302.6: A permanent that enters the battlefield has not been
        // continuously under its controller's control since that player's
        // most recent turn began. Cleared at controller's next turn start
        // (see `turns::start_next_turn`). Haste is folded in at query time
        // by `combat::has_summoning_sickness`, so the flag is set
        // unconditionally here; the query short-circuits for non-creatures.
        self.summoning_sick = true;
        self.echo_due = self
            .keywords
            .iter()
            .any(|kw| matches!(kw, Keyword::Echo(_)));
        self.tapped = false;
        self.damage_marked = 0;
        self.dealt_deathtouch_damage = false;
        self.loyalty_activations_this_turn = 0;
        // CR 400.7 + CR 606.3: a re-entering permanent is a new object, so a
        // per-permanent extra-activation grant made to its previous incarnation
        // does not carry over.
        self.extra_loyalty_activations_this_turn = 0;
        self.is_suspected = false;
        self.is_renowned = false;
        self.monstrous = false;
        // CR 701.64b: Harnessed clears when a permanent leaves the battlefield.
        self.harnessed = false;
        self.foretold = false;
        // CR 702.xxx: Prepared (Strixhaven) is a new-object-on-entry reset, per
        // CR 400.7. A re-entering permanent has no memory of a prior prepared
        // state. Assign when WotC publishes SOS CR update.
        self.prepared = None;
        self.prepared_copy_source = None;
        self.is_saddled = false;
        self.saddled_by.clear();
        self.paired_with = None;
        self.pair_controller = None;
        self.chosen_attributes.clear();
        self.linked_color = LinkedColor::Undefined;
        self.cast_variant_paid = None;
        // CR 400.7d: the cast-cost-paid object (e.g. the emerge-sacrificed
        // creature) is bound to the casting event that produced this object. A
        // re-entering permanent has no memory of it — clear here and let the
        // cast resolution path restore it via `CastLinkSnapshot`.
        self.cast_cost_paid_object = None;
        // CR 400.7 + CR 603.6a: Ability-placement provenance is per-entry. Clear
        // it here so the set-block in `deliver_replaced_zone_change` repopulates
        // it only for ability-effect-driven entries (Kodama anti-recursion guard).
        self.entered_via_ability_source = None;
        self.entry_group = None;
        self.cast_timing_permission = None;
        // CR 400.7d + CR 702.33d: cast provenance and kicker payments are
        // bound to the casting event that produced this object. A re-entering
        // permanent has no memory of prior cast links — clear before the cast
        // resolution path repopulates from the resolving spell's context.
        self.cast_from_zone = None;
        self.cast_controller = None;
        // CR 611.2f: the cast-time keyword snapshot is bound to the same casting
        // event as `cast_from_zone`; clear it on zone change for the same reason.
        self.cast_spell_keywords.clear();
        self.cast_casualty_grant_sources.clear();
        self.kickers_paid.clear();
        // CR 400.7 + CR 702.174a: Gift recipient is cast-link provenance (who was
        // promised the gift when this permanent was cast). A re-entering object
        // has no memory of a prior Gift promise — clear before CastLinkSnapshot
        // restores it for Stack→Battlefield cast resolution only.
        self.gift_recipient = None;
        self.additional_cost_payment_count = 0;
        self.additional_cost_payments.clear();
        // CR 400.7 + CR 702.51c: convoked-creature history is tied to the
        // spell-resolution event that created this object. A re-entering
        // permanent has no memory of a prior convoke payment.
        self.convoked_creatures.clear();
        self.goaded_by.clear();
        self.detained_by.clear();

        // CR 400.7: A Class that re-enters is a new object at level 1.
        if self.class_level.is_some() {
            self.class_level = Some(1);
        }
        // CR 720.3b: Solved designation stays until it leaves the battlefield.
        if let Some(ref mut cs) = self.case_state {
            cs.is_solved = false;
        }
        if self.card_types.subtypes.iter().any(|s| s == "Room") {
            self.room_unlocks = Some(RoomUnlockState::default());
            match room_text {
                RoomDoorAssignment::PrintedHalves => self.install_room_door_text(),
                // CR 707.2 + CR 709.5 + CR 707.9a: the copiable values assign the doors.
                RoomDoorAssignment::CopiableValues => {}
            }
        }
    }

    /// CR 709.5 + CR 709.5h: stamp each Room half's trigger and static
    /// definitions with its door and install the OTHER half's alongside the
    /// live face's — into the BASE sets, so layer recomputation and base
    /// re-materialization preserve them. Which half's text currently
    /// *functions* is then decided by the unlock designations
    /// (`room::door_text_functions`, applied by
    /// `functioning_abilities::active_trigger_definitions`, the statics
    /// gathers, and the layers continuous-effect gather), not by face
    /// residency; the unlock trigger matcher additionally fires a stamped
    /// trigger only for its own door's event.
    ///
    /// The live face's door follows the cast orientation (`modal_back_face`
    /// records that the right half is showing — the CR 709.5d mapping,
    /// see `room::live_face_door`). The assignment itself is
    /// `room::door_assigned_text`, the single door-assignment authority this
    /// entry and an off-battlefield Room's copiable values share; it is
    /// idempotent.
    ///
    /// CR 709.5b + CR 707.8a: the other half is read where the object stores its
    /// alternative characteristics (`printed_cards::stored_alternative_face`). A
    /// double-faced copy token keeps a copied Room's other half there as identity
    /// only, because its copied values already carry both halves' door-stamped
    /// text; its `back_face` is its other face, whose text is that same copied
    /// text, so installing from it would give the token a second copy of a door's
    /// text under the other door.
    fn install_room_door_text(&mut self) {
        let text = crate::game::room::door_assigned_text(self);
        self.base_trigger_definitions = text.triggers;
        self.base_trigger_printed_origins = text.trigger_printed_origins;
        self.materialize_base_trigger_definitions();
        self.base_static_definitions = text.statics;
        self.static_definitions = Arc::clone(&self.base_static_definitions).into();
        self.static_grant_timestamps.clear();
    }

    /// CR 613.1a + CR 607.5: the copiable-value set that supplies this object's
    /// characteristic abilities this layer pass — the winning layer-1 copy
    /// effect's, else the object's own.
    pub fn characteristic_set(&self) -> CharacteristicSetRef {
        self.layer1_copy_effect
            .map_or(CharacteristicSetRef::Own, CharacteristicSetRef::Copied)
    }

    /// CR 607.2a + CR 607.5: bind a printed reader to its one producer in the
    /// selected characteristic set, including a currently suppressed occurrence.
    pub fn bind_linked_exile_reader(
        &self,
        creator: ObjectIncarnationRef,
        provenance: Option<AbilityProvenance>,
        locator: &crate::types::ability::PrintedTriggerLocator,
    ) -> Option<PairedExileSupplier> {
        let AbilityProvenance::Characteristic(characteristic_set) = provenance? else {
            return None;
        };
        if creator != ObjectIncarnationRef::from_object(self)
            || characteristic_set != self.characteristic_set()
        {
            return None;
        }
        let matches_origin = |origin: &TriggerPrintedOrigin| {
            origin.printed_ref.face_name == locator.face_name
                && origin.printed_occurrence == locator.printed_index
        };
        let slot = match characteristic_set {
            CharacteristicSetRef::Own => {
                // The intrinsic set survives independent suppression of its trigger.
                let printed_index = if self.base_trigger_printed_origins.is_empty() {
                    if self
                        .base_printed_ref
                        .as_ref()
                        .is_some_and(|face| face.face_name != locator.face_name)
                    {
                        return None;
                    }
                    self.base_trigger_definitions.get(locator.printed_index)?;
                    locator.printed_index
                } else {
                    let mut slots = (0..self.base_trigger_definitions.len()).filter(|index| {
                        crate::types::game_state::printed_trigger_origin(self, *index)
                            .as_ref()
                            .is_some_and(matches_origin)
                    });
                    let index = slots.next()?;
                    if slots.next().is_some() {
                        return None;
                    }
                    index
                };
                CharacteristicTriggerSlot::Printed {
                    base_set: self.trigger_base_set_instance,
                    printed_index,
                }
            }
            CharacteristicSetRef::Copied(effect) => {
                let mut slots =
                    self.trigger_definitions.iter_all().filter_map(|entry| {
                        match &entry.occurrence {
                            TriggerDefinitionOccurrenceRef::CopiedValue {
                                copy_effect,
                                copied_slot,
                                printed_origin: Some(origin),
                            } => (*copy_effect == effect && matches_origin(origin))
                                .then_some(*copied_slot),
                            TriggerDefinitionOccurrenceRef::Printed { .. }
                            | TriggerDefinitionOccurrenceRef::CopiedValue {
                                printed_origin: None,
                                ..
                            }
                            | TriggerDefinitionOccurrenceRef::KeywordCompanion { .. }
                            | TriggerDefinitionOccurrenceRef::CopyRetained { .. }
                            | TriggerDefinitionOccurrenceRef::Granted { .. }
                            | TriggerDefinitionOccurrenceRef::ExpandedGrant { .. }
                            | TriggerDefinitionOccurrenceRef::Unmaterialized => None,
                        }
                    });
                let copied_slot = slots.next()?;
                if slots.next().is_some() {
                    return None;
                }
                CharacteristicTriggerSlot::CopiedValue { copied_slot }
            }
        };
        Some(PairedExileSupplier {
            pair: LinkedAbilitySource {
                creator,
                characteristic_set,
            },
            slot: Some(slot),
        })
    }

    /// CR 607.1a + CR 607.5 + CR 613.1f: whether the live activated-ability slot
    /// `index` was granted to this object by one of its own printed static
    /// abilities (not a foreign grant, re-donated ability, or transient effect).
    pub fn is_printed_self_granted_ability(&self, index: usize) -> bool {
        self.self_granted_ability_slots.contains(&index)
    }

    /// CR 607.5: the transient effect id that installed live activated-ability
    /// slot `index`, if it came from a transient layer-6 grant.
    pub fn transient_granted_ability_effect(&self, index: usize) -> Option<u64> {
        self.transient_granted_ability_effects.get(&index).copied()
    }

    /// CR 607.1 + CR 607.5 + CR 613.1f: whether the live activated-ability slot
    /// `index` is one of this object's characteristic abilities (of its current
    /// copiable-value set) or one gained in layer 6. An index past the live
    /// `abilities` (a runtime-granted cycling/graveyard/plot/equip slot, or no
    /// such slot at all) is `Granted` — fail closed.
    pub fn activated_ability_provenance(&self, index: usize) -> AbilityProvenance {
        if index >= self.abilities.len()
            || self
                .granted_abilities_from
                .is_some_and(|from| index >= from)
        {
            AbilityProvenance::Granted
        } else {
            AbilityProvenance::Characteristic(self.characteristic_set())
        }
    }

    /// CR 702.16 + CR 613.1f: replace the live keyword set with the printed
    /// baseline and drop the provenance that described the previous live set.
    pub(crate) fn reset_keywords_to_base(&mut self) {
        self.keywords.clone_from(&self.base_keywords);
        self.protection_provenance.clear();
        self.keyword_origins = DisplayOnly::default();
        if self.zone == Zone::Battlefield
            && (self.bestow_form.is_some() || !self.perpetual_mods.is_empty())
        {
            let grants: Vec<_> = self
                .base_keywords
                .iter()
                .filter_map(|keyword| {
                    // Bestow's installed Enchant is a grant, not printed text.
                    let source =
                        if self.bestow_form.is_some() && matches!(keyword, Keyword::Enchant(_)) {
                            KeywordGrantSource::Unnamed
                        } else {
                            self.perpetual_keyword_origin(keyword)?
                        };
                    Some(KeywordGrant {
                        keyword: keyword.clone(),
                        source,
                    })
                })
                .collect();
            if !grants.is_empty() {
                self.keyword_origins.get_mut().0 =
                    KeywordOriginState::Tracked(Arc::new(TrackedKeywordOrigins {
                        characteristic: None,
                        grants,
                    }));
            }
        }
        self.protection_start_grants.clear();
    }

    /// CR 613.1f: separate the characteristics established before ability grants
    /// from earlier materialized grants (for example, ability stickers).
    pub(crate) fn capture_characteristic_keywords(&mut self) {
        let state = &mut self.keyword_origins.get_mut().0;
        if let KeywordOriginState::Tracked(origins) = state {
            let origins = Arc::make_mut(origins);
            // Early grants consume the last equal occurrences. Clone only
            // the keywords that survive into the characteristic set.
            let keywords = &self.keywords;
            let grants = &origins.grants;
            origins.characteristic = Some(
                keywords
                    .iter()
                    .enumerate()
                    .filter(|&(index, keyword)| {
                        let granted = grants.iter().filter(|g| &g.keyword == keyword).count();
                        granted == 0
                            || keywords[index + 1..]
                                .iter()
                                .filter(|later| *later == keyword)
                                .count()
                                >= granted
                    })
                    .map(|(_, keyword)| keyword.clone())
                    .collect(),
            );
        } else {
            *state = KeywordOriginState::OwnPrefix(self.keywords.len());
        }
    }

    pub(crate) fn push_granted_keyword(&mut self, keyword: Keyword, source: KeywordGrantSource) {
        self.keywords.push(keyword);
        if self.zone == Zone::Battlefield {
            self.record_keyword_grant(self.keywords.len() - 1, source);
        }
    }

    pub(crate) fn grant_layer_keyword(&mut self, keyword: Keyword, source: KeywordGrantSource) {
        let track = self.zone == Zone::Battlefield;
        if track
            && keyword.grant_policy()
                == crate::types::keywords::KeywordGrantPolicy::ReplaceSameVariant
        {
            let variant = std::mem::discriminant(&keyword);
            self.retain_keyword_origins(|old| std::mem::discriminant(old) != variant);
        }
        if super::keywords::grant_keyword_instance_into(
            &mut self.keywords,
            keyword,
            |keyword| keyword,
            super::keywords::RedundantGrant::KeepEarlier,
        ) && track
        {
            self.record_keyword_grant(self.keywords.len() - 1, source);
        }
    }

    fn record_keyword_grant(&mut self, index: usize, source: KeywordGrantSource) {
        let grant = KeywordGrant {
            keyword: self.keywords[index].clone(),
            source,
        };
        let state = &mut self.keyword_origins.get_mut().0;
        let characteristic = match state {
            KeywordOriginState::Tracked(origins) => {
                Arc::make_mut(origins).grants.push(grant);
                return;
            }
            KeywordOriginState::Uncaptured => None,
            KeywordOriginState::OwnPrefix(len) => Some(self.keywords[..(*len).min(index)].to_vec()),
        };
        *state = KeywordOriginState::Tracked(Arc::new(TrackedKeywordOrigins {
            characteristic,
            grants: vec![grant],
        }));
    }

    pub(super) fn rewrite_keyword_origins(&mut self, mut rewrite: impl FnMut(&mut Keyword)) {
        if let KeywordOriginState::Tracked(origins) = &mut self.keyword_origins.get_mut().0 {
            let origins = Arc::make_mut(origins);
            if let Some(characteristic) = &mut origins.characteristic {
                characteristic.iter_mut().for_each(&mut rewrite);
            }
            for grant in &mut origins.grants {
                rewrite(&mut grant.keyword);
            }
        }
    }

    fn retain_keyword_origins(&mut self, keep: impl Fn(&Keyword) -> bool) {
        match &mut self.keyword_origins.get_mut().0 {
            KeywordOriginState::Uncaptured => {}
            KeywordOriginState::OwnPrefix(len) => {
                *len = self.keywords[..(*len).min(self.keywords.len())]
                    .iter()
                    .filter(|keyword| keep(keyword))
                    .count();
            }
            KeywordOriginState::Tracked(origins) => {
                let origins = Arc::make_mut(origins);
                if let Some(characteristic) = &mut origins.characteristic {
                    characteristic.retain(&keep);
                }
                origins.grants.retain(|grant| keep(&grant.keyword));
            }
        }
    }

    /// CR 613.1f: remove every live keyword and the provenance that described it.
    /// `protection_start_grants` is kept: an effect that removes abilities does
    /// not stop a protection grant from applying, so its CR 702.16p start
    /// snapshot must survive. Only the per-pass reset
    /// (`reset_keywords_to_base`) clears it.
    pub(crate) fn clear_keywords(&mut self) {
        self.keywords.clear();
        self.protection_provenance.clear();
        self.keyword_origins = DisplayOnly::new(KeywordOrigins(KeywordOriginState::OwnPrefix(0)));
    }

    /// CR 613.1a + CR 707.2: replace the live keyword set with another
    /// object's or face's values, and drop the provenance that described the
    /// replaced set. A later copy effect in the same pass can overwrite a
    /// protection keyword an earlier one retained; its provenance must not
    /// outlive it. `protection_start_grants` is kept, as in `clear_keywords`.
    pub(crate) fn replace_keywords(&mut self, keywords: Vec<Keyword>) {
        self.keywords = keywords;
        self.protection_provenance.clear();
        self.keyword_origins = DisplayOnly::default();
    }

    /// CR 613.1f: keep only the live keywords `keep` accepts, and drop the
    /// provenance of every protection instance it removed.
    pub(crate) fn retain_keywords(&mut self, keep: impl Fn(&Keyword) -> bool) {
        self.retain_keyword_origins(&keep);
        self.keywords.retain(&keep);
        self.protection_provenance
            .retain(|entry| keep(&Keyword::Protection(entry.quality.clone())));
    }

    /// CR 702.16m + CR 702.16n: record one surviving protection instance before
    /// its keyword is pushed. When the quality is already live with no recorded
    /// instance (printed or copiable protection), record a rider-less instance
    /// first, so a ridered co-contributor cannot exempt an Aura on its own.
    pub(crate) fn record_protection_provenance(
        &mut self,
        quality: crate::types::keywords::ProtectionTarget,
        rider: Option<ProtectionRiderGrant>,
    ) {
        let keyword = Keyword::Protection(quality.clone());
        if self.keywords.contains(&keyword)
            && !self
                .protection_provenance
                .iter()
                .any(|entry| entry.quality == quality)
        {
            self.protection_provenance.push(ProtectionProvenance {
                quality: quality.clone(),
                rider: None,
            });
        }
        self.protection_provenance
            .push(ProtectionProvenance { quality, rider });
    }

    /// CR 613.1 + CR 400.7: Revert layer-derived characteristics to the object's
    /// printed baseline. Mirrors the per-object reset in `evaluate_layers` Step 1
    /// (layers.rs) but runs at zone-exit time so off-battlefield objects — e.g. a
    /// Vesuva copy sacrificed to the legend rule — do not retain copied name, types,
    /// or abilities in the graveyard after copy effects are pruned.
    pub fn revert_layered_characteristics_to_base(&mut self) {
        self.sync_missing_base_characteristics();
        self.name = self.base_name.clone();
        self.power = self.base_power;
        self.toughness = self.base_toughness;
        self.reset_layer_base_pt();
        self.loyalty = self.base_loyalty;
        self.printed_loyalty = self.base_printed_loyalty;
        // CR 310.4a + CR 400.7: Battle defense reverts to printed baseline off the battlefield.
        self.defense = self.base_defense;
        self.card_types = self.base_card_types.clone();
        self.mana_cost = self.base_mana_cost.clone();
        self.reset_keywords_to_base();
        self.abilities = Arc::clone(&self.base_abilities);
        self.granted_abilities_from = None;
        self.self_granted_ability_slots.clear();
        self.transient_granted_ability_effects.clear();
        self.layer1_copy_effect = None;
        self.copied_prepare_face = None;
        self.copied_solve_condition = None;
        self.materialize_base_trigger_definitions();
        self.replacement_definitions = Arc::clone(&self.base_replacement_definitions).into();
        self.static_definitions = Arc::clone(&self.base_static_definitions).into();
        self.static_grant_timestamps.clear();
        self.color = self.base_color.clone();
        self.printed_ref = self.base_printed_ref.clone();
        self.controller = self.base_controller.unwrap_or(self.owner);
        self.damage_assignment_basis = None;
        self.assigns_damage_as_though_unblocked = false;
        self.assigns_no_combat_damage = false;
        // The copy marker is cleared above; restore the art baseline with it
        // so a departed copy never carries its source's descriptor with no
        // marker flagging the overwrite.
        self.restore_token_art_baseline();
    }

    /// CR 613.7a: retain the grant's live timestamp when materializing a static.
    /// A structurally deduplicated slot represents every identical grant, so
    /// its latest contributor determines its timestamp. Ungranted definitions
    /// continue to use the object's timestamp.
    pub(crate) fn install_granted_static_definition(
        &mut self,
        definition: StaticDefinition,
        timestamp: u64,
    ) {
        let existing = self
            .static_definitions
            .iter_all()
            .position(|current| current == &definition);
        let index = existing.unwrap_or_else(|| {
            let index = self.static_definitions.len();
            self.static_definitions.push(definition);
            index
        });
        if let Some((_, current)) = self
            .static_grant_timestamps
            .iter_mut()
            .find(|(slot, _)| *slot == index)
        {
            *current = (*current).max(timestamp);
        } else {
            self.static_grant_timestamps.push((index, timestamp));
        }
    }

    /// CR 613.7a: a granted static uses the later recipient/grant timestamp.
    pub(crate) fn static_definition_timestamp(&self, index: usize) -> u64 {
        self.static_grant_timestamps
            .iter()
            .find(|(slot, _)| *slot == index)
            .map_or(self.timestamp, |(_, grant)| self.timestamp.max(*grant))
    }

    /// Keep the timestamp slots aligned when ability removal compacts statics.
    pub(crate) fn retain_resolution_static_definitions(&mut self) {
        let definitions = &self.static_definitions;
        self.static_grant_timestamps.retain_mut(|(index, _)| {
            let old_index = *index;
            if !definitions[old_index].is_resolution_installed() {
                return false;
            }
            *index = definitions
                .iter_all()
                .take(old_index)
                .filter(|definition| definition.is_resolution_installed())
                .count();
            true
        });
        self.static_definitions
            .retain(|definition| definition.is_resolution_installed());
    }

    /// Derive this token's intrinsic art body from its printed (`base_*`)
    /// characteristics. Grants never contribute: pumps, color setters, and
    /// anthem keyword grants live on the mutable axes, while every store read
    /// here is a printed baseline.
    ///
    /// This is the ONE source of intrinsic art metadata. The live `token_art`
    /// cache is restored from here: eagerly by every authority that mutates
    /// the printed base (token creation injectors, perpetual modifications,
    /// face-down install/uninstall, face application, base sync/install
    /// entry points, zone-exit reset), and by the layer baseline reseed only
    /// when live state cannot still be valid (absent, or overwritten by a
    /// copy last pass). No other derivation site may exist; parallel caches
    /// drift.
    ///
    /// `token_rules_text` is deliberately NOT consulted: it can mirror catalog
    /// text for abilities that were suppressed from functional injection (the
    /// Pilot-crew display-mirror case), which would misreport a functionally
    /// vanilla token as ability-bearing.
    pub(crate) fn intrinsic_token_art(&self) -> TokenArtDescriptor {
        #[cfg(any(test, feature = "test-support"))]
        TOKEN_ART_DERIVATION_COUNT.with(|count| count.set(count.get() + 1));
        let mut keywords = Vec::new();
        for keyword in self.base_keywords.iter() {
            let name = art_keyword_family_name(keyword);
            if !name.is_empty() && !keywords.contains(&name) {
                keywords.push(name);
            }
        }
        TokenArtDescriptor {
            power: self.base_power,
            toughness: self.base_toughness,
            colors: self.base_color.clone(),
            subtypes: self.base_card_types.subtypes.clone(),
            keywords,
            has_abilities: !self.base_keywords.is_empty()
                || !self.base_abilities.is_empty()
                || !self.base_trigger_definitions.is_empty()
                || !self.base_replacement_definitions.is_empty()
                || !self.base_static_definitions.is_empty(),
        }
    }

    /// Eagerly restore `token_art` to this object's own intrinsic baseline:
    /// the derived body for a true token, `None` for everything else. Called
    /// by every baseline authority that mutates the printed base, so the
    /// layer reseed can reuse live state on ordinary passes.
    pub(crate) fn restore_token_art_baseline(&mut self) {
        if self.is_token {
            self.token_art = Some(self.intrinsic_token_art());
        } else {
            self.token_art = None;
        }
    }

    /// CR 400.7 + CR 120.2a / CR 120.2b: retire this object's damage-kind
    /// history; the old incarnation's damage belongs to it, and a new object
    /// has dealt no damage of either kind. The single definition of the latch
    /// reset: called by `reset_for_battlefield_exit` (live exit and the
    /// prepared-copy strip) and by `zones::retire_damage_history_on_zone_change`
    /// (live cleanup and zone-command replay). Returns true when the latch was
    /// non-empty, i.e. when this call changed anything.
    pub(crate) fn retire_dealt_damage_kinds(&mut self) -> bool {
        let had_history = !self.dealt_damage_kinds.is_empty();
        self.dealt_damage_kinds = DealtDamageKinds::default();
        had_history
    }

    /// CR 400.7: Clear battlefield-only designations when a permanent leaves the battlefield.
    /// Separate from entry reset because some state (counters, transform) is already handled
    /// by `apply_zone_exit_cleanup` in zones.rs.
    pub fn reset_for_battlefield_exit(&mut self) {
        self.base_controller = Some(self.owner);
        // CR 400.7: the new object has made no linked choice (CR 607.5a).
        self.linked_color = LinkedColor::Undefined;
        // CR 720.3b: keep the designation through copy changes, not through battlefield exit.
        if let Some(case) = &mut self.case_state {
            case.is_solved = false;
            if case.solve_condition.is_none() {
                self.case_state = None;
            }
        }
        // CR 400.7: Marked damage belongs to the departing battlefield object and
        // is not carried by the new object in its destination zone.
        self.damage_marked = 0;
        self.dealt_deathtouch_damage = false;
        // CR 701.37b: Monstrous designation clears when a permanent leaves the battlefield.
        self.monstrous = false;
        // CR 400.7: the damage-kind history belongs to the old object; a
        // re-entering permanent has dealt no damage of either kind
        // (CR 120.2a / CR 120.2b).
        self.retire_dealt_damage_kinds();
        // CR 701.64b: Harnessed designation clears when a permanent leaves the battlefield.
        self.harnessed = false;
        // CR 701.15a / CR 701.35a: Goad and detain are battlefield-only designations.
        self.goaded_by.clear();
        self.detained_by.clear();
        // CR 701.60a / CR 702.112b: Suspect and renowned are battlefield designations.
        self.is_suspected = false;
        self.is_renowned = false;
        // CR 702.171b: Saddled clears when the Mount leaves the battlefield.
        self.is_saddled = false;
        self.saddled_by.clear();
        // CR 702.xxx: Prepared (Strixhaven) is a battlefield-only designation —
        // clears on BF exit, paralleling monstrous/suspected. CR 400.7: a
        // re-entering permanent is a new object with no memory of its previous
        // prepared state. Assign when WotC publishes SOS CR update.
        self.prepared = None;
        self.prepared_copy_source = None;
        // CR 107.3m: The paid-X value is tied to the spell-resolution that brought
        // this permanent to the battlefield. When the permanent leaves, the value
        // is no longer meaningful; a re-cast will re-populate it via `finalize_cast`.
        self.cost_x_paid = None;
        // CR 400.7 + CR 603.4: `cast_from_zone` records how this permanent
        // arrived on the battlefield, kept alive so `WasCast` ETB intervening-if
        // re-checks resolve correctly. A permanent that leaves the battlefield
        // is a new object on any re-entry — clear the stale cast provenance.
        self.cast_from_zone = None;
        self.cast_controller = None;
        // CR 400.7 + CR 702.150a: a re-entering permanent is a new object with
        // no memory of the cast that paid for its previous existence — clear all
        // five cast-payment stamps, including Compleated's Phyrexian life-payment
        // count (fixes the Satoru-class blink leak: a reanimated or blinked
        // permanent must not read a stale "mana was spent" record).
        // Exit-time LKI / zone-change snapshots are captured before this reset
        // runs (zones.rs: exit seam → snapshot → reset), so latched trigger
        // contexts keep the payment record of the departing incarnation.
        self.clear_cast_payment_stamps();
        // CR 400.7 + CR 702.33d: kicker declarations belong to the cast that
        // produced this permanent; the object that leaves the battlefield is a
        // new object, so a later unkicked recast of the card must not inherit
        // the previous incarnation's kicked stamp.
        self.kickers_paid.clear();
        // CR 400.7 + CR 702.174a: Gift recipient is the same cast-link class as
        // kickers_paid / payment stamps — a blinked or reanimated permanent must
        // not deliver (or condition on) a prior incarnation's Gift promise.
        self.gift_recipient = None;
        // CR 611.2f: the cast-time keyword snapshot is bound to the same casting
        // event as `cast_from_zone`; clear it on the same zone-change boundary.
        self.cast_spell_keywords.clear();
        self.cast_casualty_grant_sources.clear();
        // CR 400.7 + CR 603.6a: Ability-placement provenance is battlefield-entry
        // scoped — a permanent that leaves the battlefield is a new object on any
        // re-entry. Clear conservatively on exit, mirroring `cast_from_zone`.
        self.entered_via_ability_source = None;
        self.entry_group = None;
        // CR 305.1 + CR 603.4: Land-play provenance is likewise battlefield-
        // entry scoped and must not survive a later zone change.
        self.played_from_zone = None;
        self.protection_start_snapshots.clear();
        self.legacy_protection_start_exempt_attachments.clear();
        self.convoked_creatures.clear();
        // CR 702.103f: `bestow_form` is intentionally NOT cleared here.
        // The zone-exit cleanup in `apply_zone_exit_cleanup` (zones.rs) reads
        // the flag to decide whether to revert the bestow type-changing effect
        // (re-add Creature core type, drop synthesized Aura subtype + enchant
        // creature keyword) — clearing it here would leave the GY/exile object
        // stuck in Aura form because the revert block would skip it. The
        // SBA path (CR 702.103f override) handles the in-place battlefield
        // revert explicitly.
        // CR 731.3: A merged permanent's components are split into their owners'
        // zones by `merge::split_merged_permanent_on_leave` at the battlefield-
        // exit seam, BEFORE this reset runs on the surviving object. The merge
        // identity is battlefield-scoped (CR 400.7), so clear it here so a
        // re-entering object is not stuck carrying stale component ids. `mutate_form`
        // (stack-only, paralleling `bestow_form`) is intentionally NOT cleared here.
        self.merged_components.clear();
        // CR 713.1c / CR 731.2 + CR 400.7: the merge-kind discriminator is
        // battlefield-scoped like the rest of the merge identity; clear it so a
        // re-entering object is not stuck as a phantom Meld/Mutate survivor.
        self.merge_kind = None;
        // CR 731.2d + CR 400.7: the topmost-derived token-ness override is
        // battlefield-scoped. `split_merged_permanent_on_leave` restores it before
        // this reset runs; clear it defensively so a re-entering object never
        // carries a stale override value.
        self.pre_merge_is_token = None;
        // CR 731.2e + CR 400.7: component status belongs to this battlefield object.
        self.component_face_down = None;
        self.forget_face_down_marks();
        // CR 731.3 + CR 400.7: merge copy effects are battlefield-scoped and are
        // pruned at the battlefield-exit seam before this reset. Clear the stored
        // id so a re-entering object cannot point at a stale transient effect.
        self.merge_layer_effect_id = None;
        self.room_unlocks = None;
    }

    /// CR 707.10 + CR 707.12: a spell copy is not cast (and a cast copy pays
    /// its own costs), so no payment record carries over — reset all five
    /// cast-payment stamps to their no-payment defaults. Also the CR 400.7
    /// battlefield-exit authority via [`Self::reset_for_battlefield_exit`],
    /// and the post-collection clear for objects outside the Battlefield/
    /// Stack provenance zones (`triggers::clear_post_collection_transients`:
    /// a countered/fizzled spell loses its payment record at the next
    /// trigger-collection pass, mirroring `cast_from_zone`).
    ///
    /// Call sites cover every stack-copy birth: the `allow-raw-zone:
    /// ...spell-copy birth` markers enumerate them (`copy_spell.rs`,
    /// `epic.rs`, `cast_copy_of_card.rs`, `paradigm.rs`). `prepare.rs`'s
    /// exile-copy is out of this class — a later cast of that copy re-stamps
    /// through the normal `casting.rs` payment blocks.
    pub fn clear_cast_payment_stamps(&mut self) {
        self.mana_spent_to_cast = false;
        self.colors_spent_to_cast = ColoredManaCount::default();
        self.mana_spent_to_cast_amount = 0;
        self.phyrexian_life_paid = 0;
        self.mana_spent_source_snapshots.clear();
    }

    /// True when at least one cast-payment stamp holds a non-default value,
    /// i.e. exactly when [`Self::clear_cast_payment_stamps`] would change this
    /// object. Sweeps use it to skip objects the clear would not touch; the
    /// two functions must name the same fields.
    pub fn has_cast_payment_stamps(&self) -> bool {
        self.mana_spent_to_cast
            || self.colors_spent_to_cast != ColoredManaCount::default()
            || self.mana_spent_to_cast_amount != 0
            || self.phyrexian_life_paid != 0
            || !self.mana_spent_source_snapshots.is_empty()
    }

    /// CR 601.2h: Whether `self` and `other` carry payment stamps no reader can
    /// tell apart — the same fields [`Self::clear_cast_payment_stamps`] resets,
    /// with the source snapshots compared as a multiset of last-known
    /// characteristics (two identical sources' mana reads the same).
    pub fn cast_payment_stamps_equivalent(&self, other: &Self) -> bool {
        if self.mana_spent_to_cast != other.mana_spent_to_cast
            || self.colors_spent_to_cast != other.colors_spent_to_cast
            || self.mana_spent_to_cast_amount != other.mana_spent_to_cast_amount
            || self.phyrexian_life_paid != other.phyrexian_life_paid
            || self.mana_spent_source_snapshots.len() != other.mana_spent_source_snapshots.len()
        {
            return false;
        }
        let mut unmatched: Vec<_> = other.mana_spent_source_snapshots.iter().collect();
        self.mana_spent_source_snapshots.iter().all(|snapshot| {
            unmatched
                .iter()
                .position(|candidate| candidate.lki == snapshot.lki)
                .map(|index| unmatched.swap_remove(index))
                .is_some()
        })
    }

    /// Check if this object has a specific keyword, using discriminant-based matching.
    pub fn has_keyword(&self, keyword: &Keyword) -> bool {
        super::keywords::has_keyword(self, keyword)
    }

    /// CR 702.26b: Whether this object is currently phased in (normal state).
    pub fn is_phased_in(&self) -> bool {
        self.phase_status.is_phased_in()
    }

    /// CR 712.6a + CR 708.2a: the mana value this permanent will show **once it
    /// leaves the battlefield** — the quantity a caller pricing a battlefield exit
    /// must use, and which `self.mana_cost` and `self.base_mana_cost` each get
    /// wrong in a different case.
    ///
    /// # Scope: BATTLEFIELD EXIT ONLY. Deliberately not zone-parameterized.
    ///
    /// `zones::apply_zone_exit_cleanup` restores the stashed face
    /// through **three independent gates**, not one disjunction, and only two of the
    /// three are unconditional:
    ///
    /// | flag | gate in `apply_zone_exit_cleanup` | at `from = Battlefield` |
    /// |---|---|---|
    /// | `transformed` (CR 712.6a + CR 400.7) | no zone gate at all | reverts |
    /// | `modal_back_face` (CR 712.6a + CR 400.7) | `to != Stack && to != Battlefield` | reverts for any non-stack, non-battlefield destination |
    /// | `face_down` (CR 708.9) | `from == Battlefield \|\| (from == Stack && to != Battlefield)` | reverts |
    ///
    /// **Each flag INDEPENDENTLY reverts for `Battlefield -> Graveyard`** (CR
    /// 701.21a's transition), which is what the read below relies on. The
    /// claim is deliberately per-flag: the read also admits flag COMBINATIONS,
    /// and two are real and handled in-tree — see the next section.
    /// None of the three is exact for a battlefield-to-STACK move, where the
    /// `modal_back_face` gate does not fire. A destination parameter is not added:
    /// only the battlefield-exit value is proven, and a parameter with one proven
    /// value is speculative generality. Add it when a second transition earns its
    /// own per-flag proof. The two orientation flags are read through
    /// `transform::face_up`, so a front-face-up permanent with both set reads its base.
    ///
    /// # The flag combinations that occur, and why each is correct
    ///
    /// A modal card cast back face up and then transformed (Valentin, Dean of the
    /// Vein cast as Lisette, Dean of the Root, then Moonmist: "Transform all
    /// Humans.") sets `transformed` AND `modal_back_face`. `transform::face_up`
    /// reads that pair as front face up, so the base is read: CR 712.6a + CR 712.6c,
    /// the card leaves as Valentin ({B}).
    ///
    /// The other combination:
    ///
    /// A **flipped permanent that is then turned face down** (Ixidron, Cyber
    /// Conversion — CR 712.13 does not cover flip cards, so this is legal) sets
    /// `flipped` AND `face_down` at once, and the two statuses **share the single
    /// `back_face` slot**. `effects::turn_face_down::turn_permanent_face_down`
    /// keeps the FLIP stash there rather than overwriting it with a base snapshot,
    /// and `zones::apply_zone_exit_cleanup` runs the CR 708.9 face-down restore
    /// BEFORE the CR 710.4 flip revert (the `flip::revert_flip_on_zone_exit` call
    /// in that same function) precisely so one slot
    /// serves both.
    ///
    /// So for that object `back_face` holds the flip card's NORMAL half, not the
    /// base face — and reading it is not merely harmless, it is REQUIRED. Turning
    /// the permanent face down set both `mana_cost` and `base_mana_cost` to
    /// `ManaCost::NoCost` (`morph::apply_face_down_creature_characteristics`, CR 708.2a), so the `None =>` arm would
    /// return 0 here. The `face_down` disjunct is what routes this object to the
    /// stash instead. CR 710.1c ("A flip card's color and mana cost don't change if
    /// the permanent is flipped") makes that stash mana-cost-identical to the
    /// printed cost, so the number returned is right. Pinned by F8-E arm (e).
    ///
    /// `flipped` is **not** a fourth conjunct, and this is settled — do not
    /// re-chase it. CR 710.1c again: `flip::apply_flipped_face_to_object`
    /// leaves `mana_cost` and `base_mana_cost` untouched by design (that
    /// function's doc comment lists them under "Deliberately NOT copied"), so
    /// for a flipped-but-face-UP permanent the `None =>` arm already returns
    /// the right number.
    ///
    /// # Why not `self.mana_cost`
    ///
    /// It is the live, layer-mutable characteristic (CR 613.1). `layers::
    /// seed_live_characteristics_from_base` re-seeds it from `base_mana_cost` at the
    /// top of every layer pass, and `printed_cards::apply_copiable_values`
    /// then overwrites **only** the live field — it writes
    /// no `base_*` field at all. CR 903.3's own example puts a copied commander in
    /// scope here ("A commander that's copying another card … is still a commander").
    ///
    /// # Why not `self.base_mana_cost` alone
    ///
    /// `printed_cards::apply_back_face_to_object` writes **both** the live
    /// (`obj.mana_cost`) and base (`obj.base_mana_cost`) fields from the installed face, and
    /// `morph::apply_face_down_creature_characteristics` sets both to
    /// `ManaCost::NoCost` (CR 708.2a). For those objects `base_mana_cost` describes
    /// the face currently shown, not the face the card will show off the battlefield.
    ///
    /// # Which snapshot the stash holds
    ///
    /// The `back_face` slot is **shared** by the transform, MDFC, face-down and flip
    /// stashes. Every face swap (the `transform.rs` stash and
    /// `printed_cards::swap_object_faces`), flip, and
    /// `effects::turn_face_down::turn_permanent_face_down` store
    /// `printed_cards::snapshot_object_base_face`: the face's copiable values
    /// (CR 707.2 + CR 613.1). A Layer-1 copy effect's `mana_cost`, which
    /// `apply_copiable_values` writes to the live field only, therefore never
    /// reaches the stash this method reads. The face-down entry profile
    /// (`zone_pipeline::apply_face_down_entry_profile`) still stores the live
    /// `printed_cards::snapshot_object_face`, except power and toughness, which come
    /// from the base.
    pub fn mana_value_on_battlefield_exit(&self) -> u32 {
        // CR 712.6a + CR 712.6c: a front-face-up permanent shows its front face, which is the
        // face it keeps off the battlefield, even with both flags set (Lisette Moonmisted into
        // Valentin).
        let shows_stashed_face = self.face_down
            || match crate::game::transform::face_up(self) {
                CopiedFaceUp::Front => false,
                CopiedFaceUp::TransformedBack | CopiedFaceUp::ModalBack => true,
            };
        match self.back_face.as_ref().filter(|_| shows_stashed_face) {
            Some(stashed) => stashed.mana_cost.mana_value(),
            // CR 613.1: "For a card, [the characteristics are] the values printed on
            // that card" — `base_mana_cost` is the engine's name for that baseline.
            None => self.base_mana_cost.mana_value(),
        }
    }

    /// CR 702.26b: Whether this object is currently phased out (treated as
    /// though it doesn't exist for almost all rules queries).
    pub fn is_phased_out(&self) -> bool {
        self.phase_status.is_phased_out()
    }

    /// CR 702.26b: Only phased-out permanents on the battlefield are treated
    /// as though they do not exist.
    pub fn is_phased_out_permanent(&self) -> bool {
        self.zone == Zone::Battlefield && self.is_phased_out()
    }

    /// CR 110.1 + CR 702.26b: Whether this object is a permanent that exists:
    /// on the battlefield and phased in. Phasing does not move a permanent
    /// (CR 702.26d), so on the battlefield this is exactly the negation of
    /// [`Self::is_phased_out_permanent`], and in any other zone neither holds.
    /// `pub` so `phase-ai` asks the engine which objects are phased-in
    /// permanents instead of re-deriving it.
    pub fn is_phased_in_permanent(&self) -> bool {
        self.zone == Zone::Battlefield && self.is_phased_in()
    }

    /// CR 731.2e + CR 708.2: the component's own status, before adopting its topmost's.
    pub fn is_face_down_component(&self) -> bool {
        self.component_face_down.unwrap_or(self.face_down)
    }

    /// Whether everyone saw the card itself, and with it a starting level, before it was
    /// turned face down. CR 708.5 + CR 708.6 distinguish looking at a card from tracking
    /// what happened to it in public.
    fn turned_down_in_public(&self) -> bool {
        self.face_down_marks_public.unwrap_or_else(|| {
            // A game saved before the record. Turning a pile face down stamped this cause on
            // a component that was already hidden too. So a pile proves nothing, unless it
            // was never turned down itself: it is face up, has had one merge, and still has
            // the Class as its stored face, which turning the pile up again used up.
            self.face_down_cause == Some(crate::types::ability::FaceDownCause::TurnedFaceDown)
                && (self.component_face_down != Some(true)
                    || !self.face_down
                        && self.merged_components.len() == 2
                        && self.back_face.as_ref().is_some_and(|face| {
                            face.card_types.subtypes.iter().any(|kind| kind == "Class")
                        }))
        })
    }

    /// Whether an observer may see the level of this face-down card. It can outlast the
    /// visible Class (CR 717.2b).
    pub(crate) fn public_class_level(&self) -> bool {
        self.class_level_public
            || self.turned_down_in_public()
            // A game saved before the record: in a pile, only an ability that everyone saw
            // can have raised the level.
            || self.face_down_marks_public.is_none()
                && self.component_face_down == Some(true)
                && self.level() >= 2
    }

    /// The same for a solved Case (CR 720.3b). An unsolved one has nothing public to show:
    /// that it has a solve condition at all would tell what the hidden card is.
    pub(crate) fn public_case_solved(&self) -> bool {
        self.case_state.as_ref().is_some_and(|case| case.is_solved)
            && (self.case_solved_public
                || self.turned_down_in_public()
                || self.face_down_marks_public.is_none() && self.component_face_down == Some(true))
    }

    /// Keeps the answer for the current marks. In an older save it depends on the stored
    /// face, which turning up and hiding the card from a viewer both remove.
    pub(crate) fn record_public_marks(&mut self) {
        self.class_level_public = self.class_level.is_some() && self.public_class_level();
        self.case_solved_public = self.public_case_solved();
    }

    /// Writes down what a game saved before the record still proves, as it is loaded. The proof
    /// is in the shape of the pile and in the stored face, and a merge, a copy or turning the
    /// pile over can take it away (CR 717.2b + CR 720.3b: the level and "solved" stay). What the
    /// save doesn't prove stays open: an ability on the stack can still give a public mark.
    pub(crate) fn settle_marks_of_an_older_save(&mut self) {
        let hidden = self.face_down || self.component_face_down == Some(true);
        if self.zone != Zone::Battlefield || !hidden || self.face_down_marks_public.is_some() {
            return;
        }
        self.record_public_marks();
        if self.turned_down_in_public() {
            self.face_down_marks_public = Some(true);
        }
    }

    /// Records, before this permanent is turned over, what everyone knows of its marks.
    pub(crate) fn record_what_everyone_saw(&mut self) {
        self.record_public_marks();
        self.face_down_marks_public =
            Some(!self.is_face_down_component() || self.turned_down_in_public());
    }

    pub(crate) fn forget_face_down_marks(&mut self) {
        self.face_down_marks_public = None;
        self.class_level_public = false;
        self.case_solved_public = false;
    }

    /// The permanent is about to be turned face up, so it has no hidden marks to record. A
    /// pile whose component was already hidden when it was turned down keeps the record: that
    /// card's face is not rebuilt when the pile turns up, so none of its marks are published.
    /// In an older save that is settled here, while the pile still shows that it was down.
    pub(crate) fn clear_face_down_marks_record(&mut self) {
        if self.component_face_down == Some(true) {
            self.record_what_everyone_saw();
        } else {
            self.forget_face_down_marks();
        }
    }

    pub fn has_keyword_kind(&self, kind: KeywordKind) -> bool {
        super::keywords::has_keyword_kind(self, kind)
    }

    /// Check if this object uses any mechanics the engine cannot handle.
    pub fn has_unimplemented_mechanics(&self) -> bool {
        !super::coverage::unimplemented_mechanics(self).is_empty()
    }

    /// CR 607.2d: the LINKED read — "the chosen color" as a linked
    /// anaphoric reader means "what did this object's own supplier choose".
    /// Oldest-since-entry (first match): `chosen_attributes` is cleared only
    /// on leave-battlefield, so this is the object's FIRST recorded colour.
    /// Sibling of `current_chosen_color` (newest) — see that doc for why the
    /// two accessors read different ends of the same list.
    pub fn chosen_color(&self) -> Option<ManaColor> {
        self.chosen_attributes.iter().find_map(|a| match a {
            ChosenAttribute::Color(c) => Some(*c),
            _ => None,
        })
    }

    /// CR 608.2d: "the current answer" — the most recently chosen
    /// colour. Newest (last match), the `.rev()` idiom `chosen_card_name`
    /// already uses. Called by ONE of `game/filter.rs`'s two
    /// `ChosenColorBy::Source` arms; the other inlines the same `.rev()` scan
    /// because its `source` is a `SourceContext` carrying its own
    /// `chosen_attributes`, not a `GameObject`, so it cannot reach this
    /// accessor. Also read by `game/effects/prevent_damage.rs`'s
    /// prevention-shield read. These want the current answer rather than the
    /// historical (CR 607.2d) one `chosen_color` returns.
    /// `ChosenColorBy::SourceLinked` reads neither: its color is
    /// [`GameObject::linked_color`]. Drift guard: if this object can hold more
    /// than one `ChosenAttribute::Color` (Wash Out / Prismatic Strands
    /// recast, or a re-activated persisting chooser), `chosen_color` and
    /// `current_chosen_color` can disagree — that disagreement is the whole
    /// point of the split, not a bug.
    pub fn current_chosen_color(&self) -> Option<ManaColor> {
        self.chosen_attributes.iter().rev().find_map(|a| match a {
            ChosenAttribute::Color(c) => Some(*c),
            _ => None,
        })
    }

    /// CR 106.1b: Look up the mana type(s) noted by a past `Effect::NoteManaSpent`
    /// resolution on this permanent's own ability ("this artifact's last noted
    /// type" — Jeweled Amulet). Read by `ManaProduction::NotedType`.
    pub fn noted_mana_spent(&self) -> Option<&[ManaType]> {
        self.chosen_attributes.iter().find_map(|a| match a {
            ChosenAttribute::NotedManaSpent(types) => Some(types.as_slice()),
            _ => None,
        })
    }

    /// CR 205.2: Look up a stored card-type choice (e.g. the card
    /// type chosen as this permanent entered the battlefield).
    ///
    /// CR 205.2a: A *restricted* card-type choice ("Choose creature or land",
    /// Winding Way) parses as a `Labeled` modal option list rather than the
    /// generic "choose a card type", so it persists as a capitalized `Label`
    /// rather than a `CardType`. The label still names a card type, so fall back
    /// to parsing it (e.g. "Creature" → `CoreType::Creature`) — this lets every
    /// "of the chosen type" reader (cost reduction, protection, the reveal-and-
    /// partition move) bind a restricted card-type choice uniformly.
    pub fn chosen_card_type(&self) -> Option<CoreType> {
        chosen_card_type_of(&self.chosen_attributes)
    }

    /// Look up a stored basic land type choice.
    pub fn chosen_basic_land_type(&self) -> Option<BasicLandType> {
        self.chosen_attributes.iter().find_map(|a| match a {
            ChosenAttribute::BasicLandType(t) => Some(*t),
            _ => None,
        })
    }

    /// Look up a stored creature type choice.
    ///
    /// CR 613.7: Reads the LAST `ChosenAttribute::CreatureType`, so that a
    /// re-choice (which appends to `chosen_attributes`, since the vector is only
    /// cleared on leave-battlefield) supersedes the prior choice — the most
    /// recent persisted choice wins. ETB-once cards have a single entry, so the
    /// last entry equals the first and behavior is unchanged. Kept consistent
    /// with `chosen_card_name` so a same-clause read of "the last chosen name and
    /// creature type" (Psychic Paper) reports both halves from the same choice.
    pub fn chosen_creature_type(&self) -> Option<&str> {
        self.chosen_attributes
            .iter()
            .rev()
            .find_map(ChosenAttribute::creature_type)
    }

    /// CR 612.8 + CR 613.7: The most recently chosen card name (Psychic Paper's
    /// "the last chosen name"). Reads the LAST `ChosenAttribute::CardName` so a
    /// re-attach that chooses again (which appends, since `chosen_attributes` only
    /// clears on leave-battlefield) supersedes the prior choice. Read by
    /// `ContinuousModification::SetChosenName` at Layer 3 evaluation.
    pub fn chosen_card_name(&self) -> Option<&str> {
        self.chosen_attributes.iter().rev().find_map(|a| match a {
            ChosenAttribute::CardName(s) => Some(s.as_str()),
            _ => None,
        })
    }

    /// Look up a stored chosen number (e.g., Talion's "choose a number").
    pub fn chosen_number(&self) -> Option<u32> {
        self.chosen_attributes.iter().find_map(|a| match a {
            ChosenAttribute::Number(n) => Some(*n),
            _ => None,
        })
    }

    /// CR 608.2d: Look up a stored chosen keyword (Urborg / Walking Sponge
    /// "choose an ability the target has, then remove it"). Read by
    /// `ContinuousModification::RemoveChosenKeyword` at Layer 6 evaluation
    /// to strip the chosen keyword from the recipient.
    pub fn chosen_keyword(&self) -> Option<&Keyword> {
        self.chosen_attributes.iter().find_map(|a| match a {
            ChosenAttribute::Keyword(k) => Some(k),
            _ => None,
        })
    }

    /// CR 608.2d: Look up ALL stored chosen keywords (Greymond, Avacyn's
    /// Stalwart "choose two abilities from among first strike, vigilance, and
    /// lifelink" persists two `ChosenAttribute::Keyword` entries). The plural
    /// companion to `chosen_keyword`; read by
    /// `ContinuousModification::AddChosenKeyword` at Layer 6 evaluation so a
    /// multi-keyword choice grants every chosen ability, not just the first.
    pub fn chosen_keywords(&self) -> Vec<&Keyword> {
        self.chosen_attributes
            .iter()
            .filter_map(|a| match a {
                ChosenAttribute::Keyword(k) => Some(k),
                _ => None,
            })
            .collect()
    }

    /// CR 717.2d: This permanent's level — the single authority every class-level
    /// gate reads. A permanent that doesn't have a level is treated as though its
    /// level is 1, so an object that carries Class abilities without a stored level
    /// (a copy effect grants the `Class` subtype and its level bars through the
    /// layer system, while CR 717.2b keeps the level itself off the copiable
    /// characteristics) still answers every level question, and answers it with 1
    /// rather than the original's level.
    ///
    /// Contract: this answers "what is this permanent's level", which is the only
    /// question CR 717.2d normalizes. It deliberately does NOT answer "does this
    /// object store a level of its own" — read `class_level` directly for that.
    /// CR 717.4: level counters on leveler cards are a separate designation and are
    /// never read here.
    pub fn level(&self) -> u8 {
        Self::level_from_stored(self.class_level)
    }

    /// CR 717.2d: [`Self::level`] for callers that hold a latched level snapshot
    /// instead of a live object (`TriggerSourceRead::Latched`). The default lives
    /// here alone so no read site restates it.
    pub fn level_from_stored(class_level: Option<u8>) -> u8 {
        class_level.unwrap_or(1)
    }

    /// CR 614.12c + CR 607.2d: Look up the persisted anchor-word label chosen
    /// as this permanent entered the battlefield (e.g. "Jeskai" / "Temur" on
    /// Frostcliff Siege, "Khans" / "Dragons" on a Khans of Tarkir Siege).
    /// Read by `StaticCondition::ChosenLabelIs` and
    /// `TriggerCondition::ChosenLabelIs` to gate the linked anchor-word
    /// abilities for the lifetime of the permanent.
    pub fn chosen_label(&self) -> Option<&str> {
        self.chosen_attributes.iter().find_map(|a| match a {
            ChosenAttribute::Label(s) => Some(s.as_str()),
            _ => None,
        })
    }

    /// CR 607.2d + CR 508.1c: Look up the persisted chosen seat direction
    /// (left/right) for a directional attack-restriction source (Pramikon,
    /// Sky Rampart; Mystic Barrier; a Teyo grant from an old save). Returns `None`
    /// until a direction has been chosen, in which case the restriction is
    /// inert. Read by the CR 508.1c attacker-declaration gate in `combat.rs`.
    pub fn chosen_direction(&self) -> Option<SeatDirection> {
        self.chosen_attributes.iter().find_map(|a| match a {
            ChosenAttribute::Direction(d) => Some(*d),
            _ => None,
        })
    }

    /// CR 310.9 + CR 310.9a: Return this battle's protector, if any. Derived
    /// from `ChosenAttribute::Player` stored when the Siege's "As ~ enters"
    /// replacement resolved. Non-battle permanents return `None`.
    pub fn protector(&self) -> Option<PlayerId> {
        if !self.card_types.core_types.contains(&CoreType::Battle) {
            return None;
        }
        self.chosen_player()
    }

    /// CR 613.1: The player persisted on this permanent via
    /// `ChosenAttribute::Player` — the player chosen by an "as ~ enters the
    /// battlefield, choose a player" replacement. Single authority for the
    /// durable chosen player: used by `protector` (Battles) and by the
    /// `SourceChosenPlayer` controller-ref / player-scope for CDAs such as
    /// Sewer Nemesis and Skyshroud War Beast.
    pub fn chosen_player(&self) -> Option<PlayerId> {
        self.chosen_attributes.iter().find_map(|a| match a {
            ChosenAttribute::Player(p) => Some(*p),
            _ => None,
        })
    }

    /// CR 108.2 + CR 707.10 + CR 707.12: a token or a copy of a card or
    /// spell is not represented by a card.
    pub fn is_represented_by_a_card(&self) -> bool {
        self.represented_by_card_with_token_status(self.is_token)
    }

    /// CR 731.2d: the topmost component can mask this component's token status.
    pub(crate) fn component_is_represented_by_a_card(&self) -> bool {
        self.represented_by_card_with_token_status(self.pre_merge_is_token.unwrap_or(self.is_token))
    }

    fn represented_by_card_with_token_status(&self, is_token: bool) -> bool {
        !is_token && !self.is_copy
    }

    /// CR 601.2a + CR 707.13: the ZONE this object was cast from, `None` when it
    /// was not cast OR was cast from outside the game (CR 400.11: not a zone).
    /// Every "cast from [zone]" predicate compares through this, never through
    /// the raw `cast_from_zone` stamp, which for an outside-the-game cast holds
    /// only the staging zone.
    pub fn cast_origin_zone(&self) -> Option<Zone> {
        self.cast_from_zone.filter(|_| !self.created_outside_game)
    }

    /// CR 707.13 + CR 400.11: whether this object was created outside the game (Garth
    /// One-Eye's copy). It is staged in a zone for the casting pipeline's bookkeeping,
    /// but outside the game is not a zone, so no zone's public listing may show it.
    pub fn is_outside_game(&self) -> bool {
        self.created_outside_game
    }

    /// CR 108.2 + CR 109.1: Whether this object belongs to the population of
    /// "cards" in its current zone — the population that queries such as "the
    /// number of cards in exile" or "instant cards you own in exile" range
    /// over. A copy of a card is a different kind of object from a card
    /// (CR 109.1), and a token is not a card (CR 108.2b).
    ///
    /// Zone-aware so mixed-zone enumerations stay correct with one call:
    /// - `Exile`: only objects represented by a card. CR 723.3c keeps a
    ///   prepared permanent's copy in exile as an explicit exception to
    ///   CR 704.5e; that copy is not a card and must not be counted, chosen or
    ///   moved as one.
    /// - `Library`, `Hand`, `Graveyard`: every object. CR 704.5d and CR 704.5e
    ///   make a token or a copy of a card in these zones cease to exist at the
    ///   next state-based-action check; only exile holds a non-card across SBA
    ///   checks (the CR 723.3c exception), so only exile is gated here, and a
    ///   transient non-card in another zone stays in the population.
    /// - `Battlefield`, `Stack`, `Command`: every object. These zones
    ///   legitimately hold non-card objects that their populations include —
    ///   tokens are permanents (CR 110.1, CR 111.1), copies of spells are
    ///   spells (CR 707.10), and emblems live in the command zone (CR 114.1).
    ///
    /// Object-level enumeration (casting the CR 723.3c copy, layers, the
    /// CR 800.4a leave-the-game sweep) reads every object in the zone and must
    /// not use this predicate. Exhaustive so a new `Zone` forces a decision.
    pub fn is_card_population_member(&self) -> bool {
        match self.zone {
            Zone::Exile => self.is_represented_by_a_card(),
            Zone::Library
            | Zone::Hand
            | Zone::Graveyard
            | Zone::Battlefield
            | Zone::Stack
            | Zone::Command => true,
        }
    }

    /// CR 702.66a: Delve may exile only a card from the graveyard the caster reads.
    pub fn is_delve_eligible(&self, state: &GameState, player: PlayerId) -> bool {
        state.object_in_players_zone(self, Zone::Graveyard, player)
            && self.is_represented_by_a_card()
    }

    /// CR 715.2: Every chapter number this Saga's chapter abilities are keyed
    /// to, read from the chapter-symbol provenance the Saga parser records
    /// (`TriggerDefinition::saga_chapter`).
    ///
    /// Deliberately NOT inferred from lore-counter thresholds. CR 715.2b gives a
    /// chapter symbol the shape of a lore threshold trigger, but the converse
    /// does not hold: a lore threshold trigger a Saga acquired some other way is
    /// not a chapter ability, and counting it would corrupt the final chapter
    /// number that CR 715.2d defines and CR 715.4's sacrifice depends on.
    ///
    /// Empty for a non-Saga. Structural scan of the Saga's own triggers —
    /// intrinsic to the card, not subject to functioning gates. `iter_all` is
    /// pub(crate).
    pub fn saga_chapter_numbers(&self) -> impl Iterator<Item = u32> + '_ {
        self.card_types
            .subtypes
            .iter()
            .any(|subtype| subtype == "Saga")
            .then(|| self.trigger_definitions.iter_all())
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.definition.saga_chapter)
    }

    /// CR 715.2d: "A Saga's final chapter number is the greatest value among
    /// chapter abilities it has." Returns `None` for a non-Saga.
    ///
    /// CR 715.2d also assigns a final chapter number of 0 to a Saga with no
    /// chapter abilities; this returns `None` there too, because every caller
    /// uses `None` to mean "not a Saga to begin with" and CR 715.3c / CR 715.4
    /// both exempt a Saga with no chapter abilities from the lore turn-based
    /// action and the sacrifice.
    #[expect(clippy::disallowed_methods, reason = "printed chapter number")]
    pub fn final_chapter_number(&self) -> Option<u32> {
        self.saga_chapter_numbers().max()
    }

    /// CR 715.2 + CR 715.2d: Identify one of this Saga's own chapter abilities
    /// by the exact trigger occurrence that produced it, returning
    /// `(chapter_number, final_chapter_number)`.
    ///
    /// Keyed on the occurrence, so CR 715.2c's two chapter abilities printed on
    /// one line stay distinguishable even though they share that line. The
    /// chapter number comes from the recorded chapter symbol, never re-derived
    /// from the lore count (wrong under Read Ahead, and wrong for a
    /// multi-counter addition, which per CR 715.2b crosses several thresholds at
    /// once) nor from the `"Chapter {n}"` description string.
    ///
    /// Returns `None` for a non-Saga, or for an occurrence that is not one of
    /// this permanent's chapter abilities.
    pub fn saga_chapter_for_occurrence(
        &self,
        occurrence: &TriggerDefinitionOccurrenceRef,
    ) -> Option<(u32, u32)> {
        let final_chapter = self.final_chapter_number()?;
        let chapter = self
            .trigger_definitions
            .iter_all()
            .find(|entry| &entry.occurrence == occurrence)
            .and_then(|entry| entry.definition.saga_chapter)?;
        Some((chapter, final_chapter))
    }

    /// CR 702.51a: Whether this object can be tapped for convoke mana.
    /// Requires: on battlefield, untapped, creature, controlled by `player`.
    pub fn is_convoke_eligible(&self, player: PlayerId) -> bool {
        self.controller == player
            && self.zone == Zone::Battlefield
            && !self.tapped
            && self.card_types.core_types.contains(&CoreType::Creature)
    }

    /// Whether this object can be tapped for waterbend mana.
    /// Requires: on battlefield, untapped, creature or artifact, controlled by `player`.
    pub fn is_waterbend_eligible(&self, player: PlayerId) -> bool {
        self.controller == player
            && self.zone == Zone::Battlefield
            && !self.tapped
            && (self.card_types.core_types.contains(&CoreType::Creature)
                || self.card_types.core_types.contains(&CoreType::Artifact))
    }

    /// CR 702.126a: Whether this object can be tapped for improvise mana.
    /// Requires: on battlefield, untapped, artifact, controlled by `player`.
    pub fn is_improvise_eligible(&self, player: PlayerId) -> bool {
        self.controller == player
            && self.zone == Zone::Battlefield
            && !self.tapped
            && self.card_types.core_types.contains(&CoreType::Artifact)
    }

    /// Get the chosen subtype as a string, unified across creature types and basic land types.
    /// Used by the layer system's `AddChosenSubtype` modification.
    pub fn chosen_subtype_str(&self, kind: &ChosenSubtypeKind) -> Option<String> {
        match kind {
            ChosenSubtypeKind::CreatureType => self.chosen_creature_type().map(|s| s.to_string()),
            ChosenSubtypeKind::BasicLandType => self
                .chosen_basic_land_type()
                .map(|t| t.as_subtype_str().to_string()),
        }
    }
}

/// Serde helper: skip serialization when a `u32` field is zero.
fn is_zero_u8_field(n: &u8) -> bool {
    *n == 0
}

fn is_zero_u32_field(n: &u32) -> bool {
    *n == 0
}

/// A field's `skip_serializing_if` predicate and its `#[serde(default)]` must name the
/// same authority: an absent key means "the value `#[serde(default)]` will rebuild", so a
/// predicate that answers `true` for any other value silently rewrites game state on
/// restore.
fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

fn is_initial_trigger_base_set_instance(value: &TriggerBaseSetInstanceRef) -> bool {
    *value == GameObject::initial_trigger_base_set_instance()
}

fn is_initial_next_trigger_base_set_instance(value: &u64) -> bool {
    *value == GameObject::initial_next_trigger_base_set_instance()
}

pub(crate) const LEGACY_SADDLER_ERROR: &str = "RESTORE_INCOMPATIBLE_SADDLED_BY: this saved game is from an older version that recorded which creatures saddled a Mount in a format this version cannot resume";

/// CR 400.7: a bare payer id cannot name the incarnation that saddled, so a save holding one
/// is refused.
pub(crate) fn deserialize_saddle_riders<'de, D>(
    deserializer: D,
) -> Result<Vec<ObjectIncarnationRef>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let riders = Vec::<ObjectIncarnationRef>::deserialize(deserializer)?;
    if riders
        .iter()
        .any(|rider| rider.incarnation == crate::types::identifiers::LEGACY_INCARNATION)
    {
        return Err(serde::de::Error::custom(LEGACY_SADDLER_ERROR));
    }
    Ok(riders)
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// CR 607.2d + CR 608.2c: Resolve "the chosen player" from the source's
/// linked persisted choice. Triggered abilities may resolve after the source
/// left the battlefield; in that case the LKI cache carries the source choices
/// as they last existed in the public zone.
pub(crate) fn source_chosen_player(state: &GameState, source_id: ObjectId) -> Option<PlayerId> {
    state
        .objects
        .get(&source_id)
        .and_then(GameObject::chosen_player)
        .or_else(|| {
            state.lki_cache.get(&source_id).and_then(|lki| {
                lki.chosen_attributes.iter().find_map(|attr| match attr {
                    ChosenAttribute::Player(player) => Some(*player),
                    _ => None,
                })
            })
        })
}

/// CR 613.1: rebuild a live replacement store from a characteristic baseline
/// while carrying forward every still-live resolution-installed effect.
///
/// Replacement and prevention effects have their own lifetime: CR 614.3 and
/// CR 615.3 keep them active until used or their duration expires. A layer
/// baseline write therefore must preserve their live state without copying them
/// into the characteristic baseline.
///
/// Carried entries keep their runtime state — CR 615.3 consumption, CR 615.7
/// depletion, CR 701.19a regeneration — because the carried VALUE is copied
/// forward verbatim, `is_consumed` and depleted amount included. (The entries are
/// `.cloned()` into the rebuilt vector below, so this is value preservation, not
/// object identity; nothing holds a borrow across the rebuild. The single-copy
/// property that matters is the STORE-level one: a resolution def lives in the
/// live store only, never also in base, so no pristine twin can be re-seeded over
/// a mutated one.)
///
/// TWO baselines, ONE authority. Within a single layer pass an object's live
/// store can be wholesale-rewritten up to three times:
///   1. the Step-1 top-of-pass reset (`layers::reset_recipient_to_base` ->
///      `seed_live_characteristics_from_base`), baseline `base_replacement_definitions`;
///   2. the CR 613.1a Layer-1a copy application (`layers.rs` `CopyValues` arm ->
///      `printed_cards::apply_copiable_values`), baseline `CopiableValues::replacement_definitions`;
///   3. the CR 613.2b Layer-1b face-down reseed (`layers.rs`, which calls
///      `seed_live_characteristics_from_base` DIRECTLY, not via
///      `reset_recipient_to_base`), baseline `base_replacement_definitions` again.
///
/// A copy effect has no authority to remove a resolution-created shield: CR 613.1a
/// applies effects that modify COPIABLE VALUES, and CR 707.2 defines those as the
/// values derived from the object's printed text, closing "Other effects ...,
/// status, counters, and stickers are not copied."
///
/// IDEMPOTENT under that re-entry: `reseed(reseed(live, X), Y) == reseed(live, Y)`
/// for any baselines X, Y, because the carried set is exactly the
/// `Resolution`-origin members of `live` in order, and NO baseline ever contains
/// a `Resolution`-origin member. THREE legs make that unconditional:
///   1. `GameObject::install_resolution_replacement`'s `debug_assert!` pins that a
///      `Resolution` def is never also in `base_replacement_definitions` at
///      install time.
///   2. `GameObject::sync_missing_base_characteristics` is the ONLY production path
///      anywhere in the tree that can copy the LIVE store INTO base, and it filters
///      `Resolution` defs out.
///   3. `printed_cards::apply_back_face_to_object` writes a `BackFaceData` snapshot
///      to base, then reseeds the same object's still-live `Resolution` entries
///      into the live store. Face swaps (`transform.rs`,
///      `printed_cards::swap_object_faces`), flip and `turn_face_down` take the
///      snapshot from `snapshot_object_base_face`, whose replacement store is base
///      and so holds no `Resolution` def by legs 1, 2 and 4. The remaining live
///      writers (`zone_pipeline::apply_face_down_entry_profile`, `specialize.rs`,
///      `conspiracy.rs`, the reload fallback) take it from
///      `printed_cards::snapshot_object_face`, which copies the LIVE store and
///      filters those entries out, so base remains free of runtime effects.
///   4. EVERY other production write to `base_replacement_definitions` sources its
///      content from a parsed / printed source, or is a RETAIN over what is already
///      there, or is one of the base-resident riders of
///      `printed_cards::is_runtime_base_resident_replacement` (never stamped
///      `Resolution`; `add_target_replacement` installs them and the load refresh
///      puts them back), or is a `#[cfg(test)]` fixture. Regenerate that audit with:
///      `grep -rn "base_replacement_definitions" crates/engine/src | grep -E "=|make_mut"`
///      and check each hit against the live store, NOT just against the parser.
///      (The `printed_cards.rs` copy write takes `CopiableValues::replacement_definitions`,
///      which `copiable_replacement_definitions` derives from base — so it inherits
///      the invariant rather than threatening it.)
///
/// REMOVAL PATHS: expiry prunes (`turns.rs`: cleanup, end-of-combat teardown,
/// untap step) and a battlefield exit (`revert_layered_characteristics_to_base`,
/// CR 400.7) remove carried entries. Same-object face, flip, and copy rebaselines
/// preserve the current live entries while replacing only the characteristic
/// baseline.
///
/// The carried set is therefore invariant across all three IN-PASS rewrites, for
/// every baseline the two callers can supply. That is why this function takes the
/// baseline as a PARAMETER rather than reading `obj.base_replacement_definitions`
/// itself.
///
/// Carried entries are appended right after the baseline so the in-pass
/// consumers (the CR 613.1f / CR 305.7 retains, and the derived-grant dedups)
/// see them; `layers::settle_resolution_replacements_to_tail` moves them behind
/// the per-pass derived grants at the end of the pass.
///
/// Zero-alloc fast path: with no carried entry this is the pre-existing refcount
/// bump. Mirrors `printed_cards::copiable_replacement_definitions`.
pub(crate) fn reseed_replacements_carrying_resolution_effects(
    live: &Definitions<ReplacementDefinition>,
    baseline: &Arc<Vec<ReplacementDefinition>>,
) -> Definitions<ReplacementDefinition> {
    if !live
        .iter_all()
        .any(ReplacementDefinition::is_resolution_installed)
    {
        return Arc::clone(baseline).into();
    }
    let mut rebuilt: Vec<ReplacementDefinition> = baseline.as_ref().clone();
    rebuilt.extend(
        live.iter_all()
            .filter(|d| d.is_resolution_installed())
            .cloned(),
    );
    rebuilt.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::{
        TriggerDefinition, TriggerDefinitionOccurrenceRef, TriggerEntry, TriggerGrantInstanceRef,
    };
    use crate::types::counter::parse_counter_type;
    use crate::types::triggers::TriggerMode;

    /// Stamp all five cast-payment fields non-default, including a synthetic
    /// Phyrexian life payment, to verify the shared reset authority.
    fn stamp_cast_payment(obj: &mut GameObject) {
        obj.mana_spent_to_cast = true;
        obj.colors_spent_to_cast
            .add(crate::types::mana::ManaColor::White, 2);
        obj.mana_spent_to_cast_amount = 2;
        obj.phyrexian_life_paid = 1;
        let lki = obj.snapshot_for_mana_spent();
        obj.mana_spent_source_snapshots
            .push(crate::types::game_state::ManaSpentSourceSnapshot {
                source_id: obj.id,
                lki,
            });
    }

    /// `has_cast_payment_stamps` is the exact "would change something"
    /// predicate of `clear_cast_payment_stamps`: true for each stamp field set
    /// alone, false on a fresh object and after the clear.
    #[test]
    fn has_cast_payment_stamps_tracks_every_field_the_clear_resets() {
        let fresh = || {
            GameObject::new(
                ObjectId(1),
                CardId(1),
                PlayerId(0),
                "Stamped".to_string(),
                Zone::Stack,
            )
        };
        assert!(!fresh().has_cast_payment_stamps());

        /// Sets one payment stamp on an object.
        type Stamper = fn(&mut GameObject);
        let stampers: Vec<(&str, Stamper)> = vec![
            ("mana_spent_to_cast", |obj| obj.mana_spent_to_cast = true),
            ("colors_spent_to_cast", |obj| {
                obj.colors_spent_to_cast
                    .add(crate::types::mana::ManaColor::Green, 1)
            }),
            ("mana_spent_to_cast_amount", |obj| {
                obj.mana_spent_to_cast_amount = 3
            }),
            ("phyrexian_life_paid", |obj| obj.phyrexian_life_paid = 2),
            ("mana_spent_source_snapshots", |obj| {
                let lki = obj.snapshot_for_mana_spent();
                obj.mana_spent_source_snapshots.push(
                    crate::types::game_state::ManaSpentSourceSnapshot {
                        source_id: obj.id,
                        lki,
                    },
                );
            }),
        ];
        assert_eq!(stampers.len(), 5);
        for (field, stamp) in stampers {
            let mut obj = fresh();
            stamp(&mut obj);
            assert!(obj.has_cast_payment_stamps(), "{field} alone must count");
            obj.clear_cast_payment_stamps();
            assert!(
                !obj.has_cast_payment_stamps(),
                "{field} must be reset by the clear"
            );
            assert_cast_payment_stamps_default(&obj, field);
        }

        let mut all = fresh();
        stamp_cast_payment(&mut all);
        assert!(all.has_cast_payment_stamps());
        all.clear_cast_payment_stamps();
        assert!(!all.has_cast_payment_stamps());
    }

    /// Asserts every cast-payment stamp of `obj` holds its default value.
    fn assert_cast_payment_stamps_default(obj: &GameObject, context: &str) {
        assert!(!obj.mana_spent_to_cast, "{context}: bool must be default");
        assert!(
            obj.colors_spent_to_cast.is_empty(),
            "{context}: per-color tally must be default"
        );
        assert_eq!(
            obj.mana_spent_to_cast_amount, 0,
            "{context}: amount must be default"
        );
        assert_eq!(
            obj.phyrexian_life_paid, 0,
            "{context}: Phyrexian life-payment count must be default"
        );
        assert!(
            obj.mana_spent_source_snapshots.is_empty(),
            "{context}: payment-source snapshots must be default"
        );
    }

    /// R-helper pin: `clear_cast_payment_stamps` resets all five fields.
    #[test]
    fn clear_cast_payment_stamps_resets_all_five_fields() {
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Emptiness".to_string(),
            Zone::Stack,
        );
        stamp_cast_payment(&mut obj);
        obj.clear_cast_payment_stamps();
        assert_cast_payment_stamps_default(&obj, "after clear_cast_payment_stamps");
    }

    /// CR 601.2h: `cast_payment_stamps_equivalent` compares every field the
    /// clear resets — each one flipped alone breaks equivalence — and reads the
    /// source snapshots as a multiset of characteristics, so two identical
    /// sources (different ids) and a reordering compare equal.
    #[test]
    fn cast_payment_stamps_equivalent_compares_every_stamp() {
        let spell = || {
            GameObject::new(
                ObjectId(1),
                CardId(1),
                PlayerId(0),
                "Stamped".to_string(),
                Zone::Stack,
            )
        };
        let source = |id: u64, name: &str| {
            let object = GameObject::new(
                ObjectId(id),
                CardId(id),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            );
            crate::types::game_state::ManaSpentSourceSnapshot {
                source_id: object.id,
                lki: object.snapshot_for_mana_spent(),
            }
        };
        let mut stamped = spell();
        stamp_cast_payment(&mut stamped);
        assert!(stamped.cast_payment_stamps_equivalent(&stamped.clone()));
        assert!(!stamped.cast_payment_stamps_equivalent(&spell()));

        /// Changes one payment stamp of an already stamped object.
        type Flip = fn(&mut GameObject);
        let flips: Vec<(&str, Flip)> = vec![
            ("mana_spent_to_cast", |obj| obj.mana_spent_to_cast = false),
            ("colors_spent_to_cast", |obj| {
                obj.colors_spent_to_cast
                    .add(crate::types::mana::ManaColor::Green, 1)
            }),
            ("mana_spent_to_cast_amount", |obj| {
                obj.mana_spent_to_cast_amount += 1
            }),
            ("phyrexian_life_paid", |obj| obj.phyrexian_life_paid += 1),
            ("mana_spent_source_snapshots", |obj| {
                obj.mana_spent_source_snapshots[0].lki.name = "Other Source".to_string()
            }),
        ];
        assert_eq!(flips.len(), 5);
        for (field, flip) in flips {
            let mut changed = stamped.clone();
            flip(&mut changed);
            assert!(
                !stamped.cast_payment_stamps_equivalent(&changed),
                "{field} alone must break equivalence"
            );
        }

        let mut by_two_ogres = spell();
        by_two_ogres.mana_spent_source_snapshots =
            vec![source(2, "Treasonous Ogre"), source(3, "Island")];
        let mut by_one_ogre = spell();
        by_one_ogre.mana_spent_source_snapshots =
            vec![source(4, "Island"), source(5, "Treasonous Ogre")];
        assert!(
            by_two_ogres.cast_payment_stamps_equivalent(&by_one_ogre),
            "identical sources compare by characteristics, as a multiset"
        );
        by_one_ogre.mana_spent_source_snapshots[0] = source(4, "Treasonous Ogre");
        assert!(!by_two_ogres.cast_payment_stamps_equivalent(&by_one_ogre));
    }

    /// CR 108.2 + CR 109.1 + CR 723.3c: `is_card_population_member` excludes
    /// non-card objects (tokens, copies of cards) from the exile card
    /// population only; every other zone keeps its full population (library,
    /// hand and graveyard non-cards cease under CR 704.5d/704.5e; battlefield,
    /// stack and command legitimately hold tokens, spell copies and emblems).
    #[test]
    fn exile_card_population_member_truth_table() {
        let kinds: [(&str, bool, bool); 4] = [
            ("card", false, false),
            ("token", true, false),
            ("copy", false, true),
            ("token+copy", true, true),
        ];
        let zones = [
            Zone::Library,
            Zone::Hand,
            Zone::Battlefield,
            Zone::Graveyard,
            Zone::Stack,
            Zone::Exile,
            Zone::Command,
        ];
        for zone in zones {
            for (label, is_token, is_copy) in kinds {
                let mut obj = GameObject::new(
                    ObjectId(1),
                    CardId(1),
                    PlayerId(0),
                    format!("Population {label}"),
                    zone,
                );
                obj.is_token = is_token;
                obj.is_copy = is_copy;
                let is_card = label == "card";
                // Reach guard: the fixture realizes the intended object kind
                // through the existing card authority.
                assert_eq!(
                    obj.is_represented_by_a_card(),
                    is_card,
                    "{label}: fixture must be the intended object kind"
                );
                let expected = match zone {
                    Zone::Exile => is_card,
                    Zone::Library
                    | Zone::Hand
                    | Zone::Graveyard
                    | Zone::Battlefield
                    | Zone::Stack
                    | Zone::Command => true,
                };
                assert_eq!(
                    obj.is_card_population_member(),
                    expected,
                    "{label} in {zone:?}"
                );
            }
        }
    }

    /// CR 400.7 (issue #5943): `reset_for_battlefield_exit` clears the five
    /// cast-payment stamps alongside `cast_from_zone` — a re-entering
    /// permanent has no memory of the cast that paid for its previous
    /// existence (Satoru-class blink leak).
    #[test]
    fn reset_for_battlefield_exit_clears_cast_payment_stamps() {
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Emptiness".to_string(),
            Zone::Battlefield,
        );
        stamp_cast_payment(&mut obj);
        obj.cast_from_zone = Some(Zone::Hand);

        obj.reset_for_battlefield_exit();

        assert_cast_payment_stamps_default(&obj, "after reset_for_battlefield_exit");
        // Pin the pre-existing exit-clear neighbor so the stamps clear cannot
        // drift away from the CR 400.7 cast-provenance authority.
        assert!(
            obj.cast_from_zone.is_none(),
            "cast_from_zone exit-clear pin (CR 400.7 + CR 603.4)"
        );
    }

    /// CR 400.7 + CR 702.174a: Gift recipient is cast-link provenance and must
    /// clear on battlefield exit — a blinked/reanimated permanent cannot keep a
    /// prior incarnation's Gift promise.
    #[test]
    fn reset_for_battlefield_exit_clears_gift_recipient() {
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Scrapshooter".to_string(),
            Zone::Battlefield,
        );
        obj.gift_recipient = Some(PlayerId(1));

        obj.reset_for_battlefield_exit();

        assert!(
            obj.gift_recipient.is_none(),
            "gift_recipient must clear on battlefield exit (CR 400.7)"
        );
    }

    /// W6 - CR 400.7 + CR 120.2a / CR 120.2b: the damage-kind history belongs to
    /// the old object; a battlefield exit clears both latches.
    #[test]
    fn reset_for_battlefield_exit_clears_dealt_damage_kinds() {
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Ruric Thar, Magecrusher".to_string(),
            Zone::Battlefield,
        );
        assert!(obj.dealt_damage_kinds.record(true));
        assert!(obj.dealt_damage_kinds.record(false));
        // Reach-guard: both latches really set; a repeat records no change.
        assert!(!obj.dealt_damage_kinds.record(true));
        assert!(obj.dealt_damage_kinds.has(DamageKindFilter::CombatOnly));
        assert!(obj.dealt_damage_kinds.has(DamageKindFilter::NoncombatOnly));

        obj.reset_for_battlefield_exit();

        assert!(obj.dealt_damage_kinds.is_empty());
        assert!(!obj.dealt_damage_kinds.has(DamageKindFilter::Any));
    }

    /// W6 serde: an empty history emits no `dealt_damage_kinds` key (stubs and
    /// untouched objects keep their wire shape), a populated one round-trips,
    /// and JSON written before the field existed deserializes to empty.
    #[test]
    fn dealt_damage_kinds_wire_shape() {
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Ruric Thar, Magecrusher".to_string(),
            Zone::Battlefield,
        );
        let empty = serde_json::to_value(&obj).unwrap();
        assert!(
            empty.get("dealt_damage_kinds").is_none(),
            "default history must not be serialized: {empty}"
        );
        let legacy: GameObject = serde_json::from_value(empty).unwrap();
        assert!(legacy.dealt_damage_kinds.is_empty());

        obj.dealt_damage_kinds.record(true);
        let populated = serde_json::to_value(&obj).unwrap();
        assert_eq!(
            populated.get("dealt_damage_kinds"),
            Some(&serde_json::json!({"combat": true}))
        );
        let back: GameObject = serde_json::from_value(populated).unwrap();
        assert_eq!(back.dealt_damage_kinds, obj.dealt_damage_kinds);
        assert!(back.dealt_damage_kinds.has(DamageKindFilter::CombatOnly));
        assert!(!back.dealt_damage_kinds.has(DamageKindFilter::NoncombatOnly));
    }

    /// CR 400.7d: Entry reset also clears Gift recipient so effect-driven puts
    /// (Reanimate) cannot resurrect a stamp that somehow survived exile/GY.
    #[test]
    fn reset_for_battlefield_entry_clears_gift_recipient() {
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Scrapshooter".to_string(),
            Zone::Graveyard,
        );
        obj.gift_recipient = Some(PlayerId(1));

        obj.reset_for_battlefield_entry(1, 1);

        assert!(
            obj.gift_recipient.is_none(),
            "gift_recipient must clear on battlefield entry (CR 400.7d)"
        );
    }

    /// CR 400.7 + CR 606.3: a permanent re-entering the battlefield is a new
    /// object, so a per-permanent extra loyalty-activation grant (and the
    /// activation count it extends) made to the previous incarnation is gone.
    /// The incarnation bump is the reach-guard: it proves the entry reset ran
    /// over an object that held a non-zero grant.
    #[test]
    fn reset_for_battlefield_entry_clears_extra_loyalty_activations() {
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Probe Walker".to_string(),
            Zone::Exile,
        );
        obj.loyalty_activations_this_turn = 1;
        obj.extra_loyalty_activations_this_turn = 2;
        let incarnation = obj.incarnation;

        obj.reset_for_battlefield_entry(1, 1);

        assert_eq!(obj.incarnation, incarnation + 1, "the entry reset ran");
        assert_eq!(obj.extra_loyalty_activations_this_turn, 0);
        assert_eq!(obj.loyalty_activations_this_turn, 0);
    }

    /// CR 400.7d + CR 603.4 (issue #5943 review round): the zone-change
    /// snapshot latches all four trigger-relevant mana-payment stamps — including the
    /// per-mana-unit source-snapshot vector — into the owned trigger source
    /// context, so a source-qualified rider ("mana from a Treasure spent to
    /// cast it") can still resolve after the exit-boundary clear wipes the
    /// live object.
    #[test]
    fn snapshot_for_zone_change_latches_cast_payment_stamps() {
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Marut".to_string(),
            Zone::Battlefield,
        );
        stamp_cast_payment(&mut obj);

        let record = obj.snapshot_for_zone_change(obj.id, Some(Zone::Battlefield), Zone::Graveyard);
        let context = record
            .trigger_source_context()
            .expect("zone-change snapshot always owns a trigger source context");

        assert!(context.mana_spent_to_cast, "latched bool");
        assert_eq!(context.mana_spent_to_cast_amount, 2, "latched amount");
        assert!(!context.colors_spent_to_cast.is_empty(), "latched colors");
        assert_eq!(
            context.mana_spent_source_snapshots.len(),
            1,
            "latched payment-source snapshot vector"
        );
        assert_eq!(
            context.mana_spent_source_snapshots[0].source_id, obj.id,
            "latched snapshot must keep its payment-time source identity"
        );
    }

    #[test]
    fn game_object_has_all_rules_relevant_fields() {
        let obj = GameObject::new(
            ObjectId(1),
            CardId(100),
            PlayerId(0),
            "Lightning Bolt".to_string(),
            Zone::Hand,
        );

        assert_eq!(obj.id, ObjectId(1));
        assert_eq!(obj.card_id, CardId(100));
        assert_eq!(obj.owner, PlayerId(0));
        assert_eq!(obj.controller, PlayerId(0));
        assert_eq!(obj.zone, Zone::Hand);
        assert!(!obj.tapped);
        assert!(!obj.face_down);
        assert!(!obj.flipped);
        assert!(!obj.transformed);
        assert_eq!(obj.damage_marked, 0);
        assert!(!obj.dealt_deathtouch_damage);
        assert!(obj.attached_to.is_none());
        assert!(obj.attachments.is_empty());
        assert!(obj.counters.is_empty());
        assert_eq!(obj.name, "Lightning Bolt");
        assert!(obj.power.is_none());
        assert!(obj.toughness.is_none());
        assert!(obj.loyalty.is_none());
        assert!(obj.keywords.is_empty());
        assert!(obj.abilities.is_empty());
        assert!(obj.color.is_empty());
        assert!(obj.entered_battlefield_turn.is_none());
    }

    #[test]
    fn zone_change_snapshot_keeps_exact_trigger_source_context_in_sync() {
        let mut object = GameObject::new(
            ObjectId(1),
            CardId(100),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        let entry = TriggerEntry::new(
            TriggerDefinitionOccurrenceRef::Granted {
                grant_instance: TriggerGrantInstanceRef(7),
            },
            TriggerDefinition::new(TriggerMode::ChangesZone),
        );
        object.trigger_definitions = vec![entry.clone()].into();

        let mut record =
            object.snapshot_for_zone_change(object.id, Some(Zone::Battlefield), Zone::Graveyard);
        let source = record
            .trigger_source_context()
            .expect("live zone-change snapshots own a source context");
        assert_eq!(
            source.identity.reference,
            ObjectIncarnationRef::from_object(&object)
        );
        assert_eq!(source.card_id, CardId(100));
        assert_eq!(source.trigger_entries, vec![entry]);

        // Meld refreshes a record after snapshot construction. The source context
        // must follow those final record projections rather than retaining stale
        // pre-refresh controller/combat facts.
        record.controller = PlayerId(1);
        record.combat_status.attacking = true;
        record.sync_trigger_source_context();
        let source = record
            .trigger_source_context()
            .expect("synchronization preserves the source context");
        assert_eq!(source.lki.controller, PlayerId(1));
        assert!(source.combat_status.attacking);
    }

    #[test]
    fn counter_type_covers_required_variants() {
        let counters = [
            CounterType::Plus1Plus1,
            CounterType::Minus1Minus1,
            CounterType::Loyalty,
            CounterType::Generic("charge".to_string()),
        ];
        assert_eq!(counters.len(), 4);
    }

    #[test]
    fn game_object_serializes_and_roundtrips() {
        let obj = GameObject::new(
            ObjectId(1),
            CardId(100),
            PlayerId(0),
            "Test Card".to_string(),
            Zone::Battlefield,
        );
        let json = serde_json::to_string(&obj).unwrap();
        let deserialized: GameObject = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.name, "Test Card");
        assert_eq!(deserialized.id, ObjectId(1));
    }

    #[test]
    fn room_door_install_keeps_both_faces_trigger_origins_aligned() {
        let live_ref = PrintedCardRef {
            oracle_id: "room-oracle".to_string(),
            face_name: "Left Door".to_string(),
        };
        let back_ref = PrintedCardRef {
            oracle_id: "room-oracle".to_string(),
            face_name: "Right Door".to_string(),
        };
        let mut object = trigger_test_object();
        object.base_printed_ref = Some(live_ref.clone());
        object.base_trigger_definitions =
            Arc::new(vec![TriggerDefinition::new(TriggerMode::Phase)]);
        object.back_face = Some(BackFaceData {
            printed_ref: Some(back_ref.clone()),
            trigger_definitions: vec![TriggerDefinition::new(TriggerMode::Attacks)].into(),
            ..Default::default()
        });

        object.install_room_door_text();

        assert_eq!(object.base_trigger_definitions.len(), 2);
        assert_eq!(
            object.base_trigger_printed_origins,
            vec![
                Some(TriggerPrintedOrigin {
                    printed_ref: live_ref,
                    printed_occurrence: 0,
                }),
                Some(TriggerPrintedOrigin {
                    printed_ref: back_ref,
                    printed_occurrence: 0,
                }),
            ]
        );
        object
            .validate_trigger_definitions()
            .expect("Room trigger definitions and origins remain aligned");
    }

    /// CR 709.5b + CR 707.8a: a double-faced copy token of a Room keeps the
    /// Room's other half beside its other face, as identity only. Its copied
    /// values already carry both halves' door-stamped text, and so does its other
    /// face, so battlefield entry installs nothing more: each door keeps exactly
    /// one copy of its text. The control is a Room whose other half is in
    /// `back_face`, whose text is installed under the other door.
    #[test]
    fn room_door_install_reads_a_double_faced_tokens_room_half_beside_its_other_face() {
        let left_trigger = TriggerDefinition {
            room_door: Some(RoomDoor::Left),
            ..TriggerDefinition::new(TriggerMode::Attacks)
        };
        let right_static = StaticDefinition {
            room_door: Some(RoomDoor::Right),
            ..StaticDefinition::new(crate::types::statics::StaticMode::Continuous)
        };
        let copied_face = BackFaceData {
            name: "Left Door".to_string(),
            trigger_definitions: vec![left_trigger.clone()].into(),
            static_definitions: vec![right_static.clone()].into(),
            layout_kind: Some(LayoutKind::Transform),
            ..Default::default()
        };
        let door_count = |object: &GameObject| {
            let triggers = |door| {
                object
                    .base_trigger_definitions
                    .iter()
                    .filter(|definition| definition.room_door == Some(door))
                    .count()
            };
            let statics = |door| {
                object
                    .base_static_definitions
                    .iter()
                    .filter(|definition| definition.room_door == Some(door))
                    .count()
            };
            (
                triggers(RoomDoor::Left),
                triggers(RoomDoor::Right),
                statics(RoomDoor::Left),
                statics(RoomDoor::Right),
            )
        };
        let token = |alternative: Option<BackFaceData>| {
            let mut object = trigger_test_object();
            object.is_token = true;
            object.card_types.subtypes.push("Room".to_string());
            object.base_trigger_definitions = Arc::new(vec![left_trigger.clone()]);
            object.base_static_definitions = Arc::new(vec![right_static.clone()]);
            object.back_face = Some(copied_face.clone());
            object.double_faced_token_alternative = alternative;
            object
        };

        let mut slotted = token(Some(BackFaceData {
            name: "Right Door".to_string(),
            ..Default::default()
        }));
        slotted.install_room_door_text();
        assert_eq!(
            door_count(&slotted),
            (1, 0, 0, 1),
            "CR 709.5: each door keeps exactly its own copied text"
        );
        // CR 707.8a + CR 712.6e: a back-face-up token reads the same doors.
        let mut back_up = token(Some(BackFaceData {
            name: "Right Door".to_string(),
            ..Default::default()
        }));
        back_up.modal_back_face = true;
        back_up.install_room_door_text();
        assert_eq!(door_count(&back_up), (1, 0, 0, 1));

        // Control: a stored face in `back_face` is read as the other half.
        let mut unslotted = token(None);
        unslotted.install_room_door_text();
        assert_eq!(door_count(&unslotted), (1, 1, 0, 1));
    }

    #[test]
    fn legacy_game_object_payload_defaults_printed_loyalty_provenance() {
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(100),
            PlayerId(0),
            "Test Card".to_string(),
            Zone::Battlefield,
        );
        obj.printed_loyalty = Some(PrintedLoyalty::X);
        obj.base_printed_loyalty = Some(PrintedLoyalty::X);

        let mut json = serde_json::to_value(&obj).unwrap();
        let fields = json.as_object_mut().unwrap();
        fields.remove("printed_loyalty");
        fields.remove("base_printed_loyalty");

        let legacy: GameObject = serde_json::from_value(json).unwrap();
        assert_eq!(legacy.printed_loyalty, None);
        assert_eq!(legacy.base_printed_loyalty, None);
    }

    #[test]
    fn legacy_printed_trigger_payload_with_matching_base_slots_is_materialized() {
        let mut object = GameObject::new(
            ObjectId(1),
            CardId(100),
            PlayerId(0),
            "Test Card".to_string(),
            Zone::Battlefield,
        );
        let definitions = vec![
            TriggerDefinition::new(TriggerMode::Phase),
            TriggerDefinition::new(TriggerMode::Attacks),
        ];
        object.base_trigger_definitions = Arc::new(definitions.clone());
        object.trigger_definitions = definitions.into();

        object
            .migrate_legacy_trigger_definitions()
            .expect("matching persisted base slots prove the legacy printed mapping");

        assert!(object
            .trigger_definitions
            .iter_all()
            .enumerate()
            .all(|(printed_index, entry)| {
                entry.occurrence
                    == TriggerDefinitionOccurrenceRef::Printed {
                        base_set: TriggerBaseSetInstanceRef::INITIAL,
                        printed_index,
                    }
            }));
    }

    #[test]
    fn legacy_runtime_trigger_payload_without_a_printed_slot_is_rejected() {
        let mut object = GameObject::new(
            ObjectId(1),
            CardId(100),
            PlayerId(0),
            "Test Card".to_string(),
            Zone::Battlefield,
        );
        object.base_trigger_definitions =
            Arc::new(vec![TriggerDefinition::new(TriggerMode::Phase)]);
        object
            .trigger_definitions
            .push(TriggerDefinition::new(TriggerMode::Attacks));

        assert_eq!(
            object.migrate_legacy_trigger_definitions(),
            Err("legacy runtime trigger payload has no provable producer or base slot"),
            "a payload-only runtime copied/granted trigger must not be guessed as printed"
        );
    }

    fn trigger_test_object() -> GameObject {
        GameObject::new(
            ObjectId(1),
            CardId(100),
            PlayerId(0),
            "Trigger Test".to_string(),
            Zone::Battlefield,
        )
    }

    #[test]
    fn linked_exile_reader_binds_only_one_characteristic_printed_origin() {
        use crate::types::ability::{CopyEffectInstanceRef, PrintedTriggerLocator};

        // Synthetic mixed-origin set: both component faces have a zero ordinal.
        let mut object = trigger_test_object();
        let creator = ObjectIncarnationRef::from_object(&object);
        let locator = PrintedTriggerLocator {
            face_name: "Supplier face".into(),
            printed_index: 0,
        };
        let origin = |name: &str| TriggerPrintedOrigin {
            printed_ref: PrintedCardRef {
                oracle_id: "component".into(),
                face_name: name.into(),
            },
            printed_occurrence: 0,
        };
        let origins = vec![Some(origin("Other face")), Some(origin("Supplier face"))];
        for _ in &origins {
            object.push_printed_trigger(TriggerDefinition::new(TriggerMode::ChangesZone));
        }
        object.base_trigger_printed_origins = origins.clone();
        object.trigger_definitions.clear();
        let bind = |object: &GameObject, provenance| {
            object.bind_linked_exile_reader(creator, provenance, &locator)
        };
        let own = Some(AbilityProvenance::Characteristic(CharacteristicSetRef::Own));
        assert_eq!(
            bind(&object, own).unwrap().slot,
            Some(CharacteristicTriggerSlot::Printed {
                base_set: object.trigger_base_set_instance,
                printed_index: 1,
            })
        );
        assert_eq!(bind(&object, None), None);
        assert_eq!(bind(&object, Some(AbilityProvenance::Granted)), None);
        object.base_trigger_printed_origins[0] = origins[1].clone();
        assert_eq!(bind(&object, own), None, "ambiguous printed origin");

        let effect = CopyEffectInstanceRef {
            continuous_effect_id: 4,
            modification_index: 0,
        };
        object.layer1_copy_effect = Some(effect);
        let copied = Some(AbilityProvenance::Characteristic(
            CharacteristicSetRef::Copied(effect),
        ));
        let slot = |copied_slot, printed_origin| {
            TriggerEntry::new(
                TriggerDefinitionOccurrenceRef::CopiedValue {
                    copy_effect: effect,
                    copied_slot,
                    printed_origin,
                },
                TriggerDefinition::new(TriggerMode::ChangesZone),
            )
        };
        object.trigger_definitions.push(slot(0, None));
        assert_eq!(bind(&object, copied), None, "synthesized copied slot");
        object.trigger_definitions.push(slot(1, origins[1].clone()));
        assert_eq!(
            bind(&object, copied).unwrap().slot,
            Some(CharacteristicTriggerSlot::CopiedValue { copied_slot: 1 })
        );
        assert_eq!(bind(&object, own), None);
        object.trigger_definitions.push(slot(2, origins[1].clone()));
        assert_eq!(bind(&object, copied), None, "ambiguous copied origin");
    }

    #[test]
    fn printed_explicit_and_keyword_companion_map_to_stable_distinct_base_slots() {
        let mut object = trigger_test_object();
        let explicit = TriggerDefinition::new(TriggerMode::Phase);
        let keyword_companion = TriggerDefinition::new(TriggerMode::Attacks);
        object.base_trigger_definitions = Arc::new(vec![explicit.clone(), keyword_companion]);

        object.materialize_base_trigger_definitions();

        let occurrences = object
            .trigger_definitions
            .iter_all()
            .map(|entry| entry.occurrence.clone())
            .collect::<Vec<_>>();
        assert_eq!(
            occurrences,
            vec![
                TriggerDefinitionOccurrenceRef::Printed {
                    base_set: TriggerBaseSetInstanceRef::INITIAL,
                    printed_index: 0,
                },
                TriggerDefinitionOccurrenceRef::Printed {
                    base_set: TriggerBaseSetInstanceRef::INITIAL,
                    printed_index: 1,
                },
            ]
        );
        assert_eq!(
            object.trigger_definitions[0].definition, explicit,
            "the first final slot preserves the explicit printed trigger payload"
        );
    }

    #[test]
    fn repeated_printed_companion_slots_stay_distinct() {
        let mut object = trigger_test_object();
        let companion = TriggerDefinition::new(TriggerMode::Attacks);
        object.base_trigger_definitions = Arc::new(vec![companion.clone(), companion]);

        object.materialize_base_trigger_definitions();

        assert_ne!(
            object.trigger_definitions[0].occurrence, object.trigger_definitions[1].occurrence,
            "repeated final slots must not collapse because their payloads match"
        );
    }

    #[test]
    fn reliving_a_materialized_printed_slot_does_not_duplicate_it() {
        let mut object = trigger_test_object();
        let trigger = TriggerDefinition::new(TriggerMode::Phase);
        object.push_printed_trigger(trigger.clone());

        assert!(object.relive_printed_trigger(|definition| definition == &trigger));
        assert_eq!(
            object.trigger_definitions.len(),
            1,
            "re-materializing an already-live printed slot must not duplicate its trigger"
        );
        assert_eq!(
            object.trigger_definitions[0].occurrence,
            TriggerDefinitionOccurrenceRef::Printed {
                base_set: TriggerBaseSetInstanceRef::INITIAL,
                printed_index: 0,
            }
        );
    }

    fn card_origin(printed_occurrence: usize) -> TriggerPrintedOrigin {
        TriggerPrintedOrigin {
            printed_ref: PrintedCardRef {
                oracle_id: "card".to_string(),
                face_name: "Card".to_string(),
            },
            printed_occurrence,
        }
    }

    /// Three base triggers (Phase, Attacks, ChangesZone), live, with `origins`.
    fn object_with_three_triggers(origins: Vec<Option<TriggerPrintedOrigin>>) -> GameObject {
        let mut object = trigger_test_object();
        object
            .install_copiable_trigger_base_definitions(
                Arc::new(vec![
                    TriggerDefinition::new(TriggerMode::Phase),
                    TriggerDefinition::new(TriggerMode::Attacks),
                    TriggerDefinition::new(TriggerMode::ChangesZone),
                ]),
                Arc::new(origins),
            )
            .expect("the origins align");
        object
    }

    fn granted_entry() -> TriggerEntry {
        TriggerEntry::new(
            TriggerDefinitionOccurrenceRef::Granted {
                grant_instance: TriggerGrantInstanceRef(7),
            },
            TriggerDefinition::new(TriggerMode::Phase),
        )
    }

    #[test]
    fn clearing_base_triggers_empties_all_three_lists_in_the_same_base_set() {
        let mut object = object_with_three_triggers(vec![Some(card_origin(0)), None, None]);
        let base_set = object.trigger_base_set_instance;
        let next = object.next_trigger_base_set_instance;

        object.clear_trigger_base_definitions();

        assert!(object.base_trigger_definitions.is_empty());
        assert!(object.base_trigger_printed_origins.is_empty());
        assert!(object.trigger_definitions.is_empty());
        assert_eq!(object.trigger_base_set_instance, base_set);
        assert_eq!(object.next_trigger_base_set_instance, next);
    }

    #[test]
    fn retained_base_triggers_keep_their_own_origins() {
        let mut object =
            object_with_three_triggers(vec![Some(card_origin(0)), Some(card_origin(1)), None]);

        object.retain_trigger_base_definitions(|trigger| trigger.mode != TriggerMode::Phase);

        assert_eq!(
            object.base_trigger_printed_origins,
            [Some(card_origin(1)), None]
        );
        assert_eq!(object.validate_trigger_definitions(), Ok(()));
    }

    #[test]
    fn retaining_base_triggers_does_not_start_an_origin_list() {
        let mut object = object_with_three_triggers(Vec::new());

        object.retain_trigger_base_definitions(|trigger| trigger.mode != TriggerMode::Attacks);

        assert_eq!(object.base_trigger_definitions.len(), 2);
        assert!(object.base_trigger_printed_origins.is_empty());
        assert_eq!(object.validate_trigger_definitions(), Ok(()));
    }

    #[test]
    fn retained_base_triggers_renumber_only_their_own_live_slots() {
        let mut object = object_with_three_triggers(vec![None, None, None]);
        let base_set = object.trigger_base_set_instance;
        let next = object.next_trigger_base_set_instance;
        // A granted trigger with the same definition as the dropped one, between
        // the printed slots, and a slot of another base set.
        let other_set = TriggerEntry::new(
            TriggerDefinitionOccurrenceRef::Printed {
                base_set: TriggerBaseSetInstanceRef(next),
                printed_index: 1,
            },
            TriggerDefinition::new(TriggerMode::Attacks),
        );
        let mut live: Vec<_> = object.trigger_definitions.iter_all().cloned().collect();
        live.insert(1, granted_entry());
        live.push(other_set.clone());
        object.trigger_definitions = live.into();

        object.retain_trigger_base_definitions(|trigger| trigger.mode != TriggerMode::Phase);

        let printed = |printed_index, mode| {
            TriggerEntry::new(
                TriggerDefinitionOccurrenceRef::Printed {
                    base_set,
                    printed_index,
                },
                TriggerDefinition::new(mode),
            )
        };
        assert_eq!(
            object.trigger_definitions.as_slice(),
            [
                granted_entry(),
                printed(0, TriggerMode::Attacks),
                printed(1, TriggerMode::ChangesZone),
                other_set,
            ]
        );
        assert_eq!(object.trigger_base_set_instance, base_set);
        assert_eq!(object.next_trigger_base_set_instance, next);
        assert_eq!(
            object.validate_trigger_definitions(),
            Err("printed trigger refers to a noncurrent base set"),
            "the filter does not make a foreign slot look current"
        );
    }

    /// The leftover origins of a permanent that was turned face down are
    /// cleared at load, and only then: the object is built by hand so that each
    /// condition can fail alone, which no single real board shows.
    #[test]
    fn leftover_face_down_origins_are_cleared_only_when_every_condition_holds() {
        let stuck = || {
            let mut object = trigger_test_object();
            object.face_down = true;
            let origins = vec![Some(card_origin(0)), Some(card_origin(1))];
            object.base_trigger_printed_origins = origins.clone();
            object.back_face = Some(BackFaceData {
                trigger_definitions: vec![
                    TriggerDefinition::new(TriggerMode::Phase),
                    TriggerDefinition::new(TriggerMode::Attacks),
                ]
                .into(),
                trigger_printed_origins: origins,
                ..Default::default()
            });
            object
        };

        let mut cleared = stuck();
        assert_eq!(cleared.migrate_legacy_trigger_definitions(), Ok(()));
        assert!(cleared.base_trigger_printed_origins.is_empty());
        assert_eq!(cleared.back_face, stuck().back_face);
        assert_eq!(
            cleared.trigger_base_set_instance,
            TriggerBaseSetInstanceRef::INITIAL
        );

        /// Breaks one condition of the repair.
        type Breaker = fn(&mut GameObject);
        let breakers: [(&str, Breaker); 8] = [
            ("not on the battlefield", |object| object.zone = Zone::Exile),
            ("face up", |object| object.face_down = false),
            ("merged", |object| {
                object.merged_components = vec![ObjectId(2)];
            }),
            ("its own component is face down in a pile", |object| {
                object.component_face_down = Some(true);
            }),
            ("has a base trigger", |object| {
                object.base_trigger_definitions =
                    Arc::new(vec![TriggerDefinition::new(TriggerMode::Phase)]);
            }),
            ("no stored face", |object| object.back_face = None),
            ("stored face with uneven lists", |object| {
                let face = object.back_face.as_mut().unwrap();
                face.trigger_definitions = vec![TriggerDefinition::new(TriggerMode::Phase)].into();
            }),
            ("stored face with other origins", |object| {
                let face = object.back_face.as_mut().unwrap();
                face.trigger_printed_origins.reverse();
            }),
        ];
        for (what, break_condition) in breakers {
            let mut object = stuck();
            break_condition(&mut object);
            assert_eq!(
                object.migrate_legacy_trigger_definitions(),
                Err("copiable trigger origins do not align with the active base set"),
                "{what}"
            );
        }
    }

    #[test]
    fn unchanged_base_reset_and_rehydrate_keep_trigger_refs() {
        let mut object = trigger_test_object();
        object.base_trigger_definitions =
            Arc::new(vec![TriggerDefinition::new(TriggerMode::Phase)]);
        object.materialize_base_trigger_definitions();
        let before = object.trigger_definition_ref(&object.trigger_definitions[0]);

        object.materialize_base_trigger_definitions();
        let after = object.trigger_definition_ref(&object.trigger_definitions[0]);

        assert_eq!(before, after);
        assert_eq!(
            object.next_trigger_base_set_instance, 2,
            "rehydrating unchanged base slots must not allocate a new generation"
        );
    }

    #[test]
    fn reincarnation_changes_the_full_trigger_ref_without_reusing_a_base_slot() {
        let mut object = trigger_test_object();
        object.base_trigger_definitions =
            Arc::new(vec![TriggerDefinition::new(TriggerMode::Phase)]);
        object.materialize_base_trigger_definitions();
        let before = object.trigger_definition_ref(&object.trigger_definitions[0]);

        object.bump_incarnation();
        object.materialize_base_trigger_definitions();
        let after = object.trigger_definition_ref(&object.trigger_definitions[0]);

        assert_ne!(
            before, after,
            "a new object incarnation is a new trigger source"
        );
        assert_eq!(
            before.occurrence, after.occurrence,
            "ordinary base rehydration does not fabricate a new base set"
        );
    }

    #[test]
    fn intentional_base_replacement_gets_fresh_base_set_ref() {
        let mut object = trigger_test_object();
        object.base_trigger_definitions =
            Arc::new(vec![TriggerDefinition::new(TriggerMode::Phase)]);
        object.materialize_base_trigger_definitions();
        let before = object.trigger_definition_ref(&object.trigger_definitions[0]);

        object
            .install_trigger_base_definitions(Arc::new(vec![TriggerDefinition::new(
                TriggerMode::Attacks,
            )]))
            .expect("base-set allocator has capacity");
        let after = object.trigger_definition_ref(&object.trigger_definitions[0]);

        assert_ne!(before, after);
        assert_eq!(
            object.trigger_base_set_instance,
            TriggerBaseSetInstanceRef(2)
        );
        assert_eq!(object.next_trigger_base_set_instance, 3);
    }

    #[test]
    fn serialized_base_slots_preserve_exact_refs() {
        let mut object = trigger_test_object();
        object.base_trigger_definitions = Arc::new(vec![
            TriggerDefinition::new(TriggerMode::Phase),
            TriggerDefinition::new(TriggerMode::Attacks),
        ]);
        object.materialize_base_trigger_definitions();
        let refs = object
            .trigger_definitions
            .iter_all()
            .map(|entry| object.trigger_definition_ref(entry))
            .collect::<Vec<_>>();

        let roundtrip: GameObject = serde_json::from_str(&serde_json::to_string(&object).unwrap())
            .expect("identity-bearing trigger entries roundtrip");
        let roundtrip_refs = roundtrip
            .trigger_definitions
            .iter_all()
            .map(|entry| roundtrip.trigger_definition_ref(entry))
            .collect::<Vec<_>>();

        assert_eq!(refs, roundtrip_refs);
        assert_eq!(
            object.trigger_base_set_instance,
            roundtrip.trigger_base_set_instance
        );
        assert_eq!(
            object.next_trigger_base_set_instance,
            roundtrip.next_trigger_base_set_instance
        );
        assert_eq!(
            object.trigger_occurrence_state,
            roundtrip.trigger_occurrence_state
        );
    }

    /// CR 702.26: `phase_status` must be exposed on the wire so the FE can
    /// render a phased-out tint on individual permanents. The serde shape is
    /// the tagged enum `{ "status": "PhasedOut", "cause": "Directly" }` which
    /// the TS `PhaseStatus` type mirrors in `client/src/adapter/types.ts`.
    #[test]
    fn phase_status_roundtrips_via_wire_format() {
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(100),
            PlayerId(0),
            "Test Card".to_string(),
            Zone::Battlefield,
        );
        obj.phase_status = PhaseStatus::PhasedOut {
            cause: PhaseOutCause::Directly,
        };

        let json = serde_json::to_value(&obj).unwrap();
        assert_eq!(json["phase_status"]["status"], "PhasedOut");
        assert_eq!(json["phase_status"]["cause"], "Directly");

        let deserialized: GameObject = serde_json::from_value(json).unwrap();
        assert!(deserialized.is_phased_out());
    }

    /// CR 110.1 + CR 702.26b + CR 702.26d: an object is a phased-in permanent
    /// exactly when it is on the battlefield and phased in. On the battlefield
    /// that is the negation of `is_phased_out_permanent`; in every other zone
    /// neither holds.
    #[test]
    fn is_phased_in_permanent_is_a_phased_in_object_on_the_battlefield() {
        let statuses = [
            PhaseStatus::PhasedIn,
            PhaseStatus::PhasedOut {
                cause: PhaseOutCause::Directly,
            },
            PhaseStatus::PhasedOut {
                cause: PhaseOutCause::Indirectly,
            },
        ];
        let mut permanents = 0;
        for zone in Zone::ALL {
            for status in statuses {
                let mut obj = GameObject::new(
                    ObjectId(1),
                    CardId(1),
                    PlayerId(0),
                    "Phaser".to_string(),
                    zone,
                );
                obj.phase_status = status;
                let answer = obj.is_phased_in_permanent();
                if zone == Zone::Battlefield {
                    assert_eq!(answer, status == PhaseStatus::PhasedIn, "{status:?}");
                    assert_eq!(answer, !obj.is_phased_out_permanent(), "{status:?}");
                } else {
                    assert!(
                        !answer && !obj.is_phased_out_permanent(),
                        "{zone:?} {status:?}"
                    );
                }
                permanents += usize::from(answer);
            }
        }
        assert_eq!(
            permanents, 1,
            "reach guard: the phased-in battlefield object is one"
        );
    }

    #[test]
    fn chosen_color_returns_stored_color() {
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(100),
            PlayerId(0),
            "Test Land".to_string(),
            Zone::Battlefield,
        );
        assert!(obj.chosen_color().is_none());
        obj.chosen_attributes
            .push(ChosenAttribute::Color(ManaColor::Red));
        assert_eq!(obj.chosen_color(), Some(ManaColor::Red));
    }

    #[test]
    fn chosen_card_name_returns_last_choice() {
        // CR 613.7: re-attach appends a second CardName; the most recent wins.
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(100),
            PlayerId(0),
            "Psychic Paper".to_string(),
            Zone::Battlefield,
        );
        assert!(obj.chosen_card_name().is_none());
        obj.chosen_attributes
            .push(ChosenAttribute::CardName("Llanowar Elves".to_string()));
        assert_eq!(obj.chosen_card_name(), Some("Llanowar Elves"));
        obj.chosen_attributes
            .push(ChosenAttribute::CardName("Grizzly Bears".to_string()));
        assert_eq!(obj.chosen_card_name(), Some("Grizzly Bears"));
    }

    #[test]
    fn chosen_creature_type_returns_last_choice() {
        // CR 613.7: re-attach appends a second CreatureType; the most recent wins.
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(100),
            PlayerId(0),
            "Psychic Paper".to_string(),
            Zone::Battlefield,
        );
        assert!(obj.chosen_creature_type().is_none());
        obj.chosen_attributes
            .push(ChosenAttribute::CreatureType("Elf".to_string()));
        assert_eq!(obj.chosen_creature_type(), Some("Elf"));
        obj.chosen_attributes
            .push(ChosenAttribute::CreatureType("Bear".to_string()));
        assert_eq!(obj.chosen_creature_type(), Some("Bear"));
    }

    #[test]
    fn chosen_basic_land_type_returns_stored_type() {
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(100),
            PlayerId(0),
            "Test Land".to_string(),
            Zone::Battlefield,
        );
        obj.chosen_attributes
            .push(ChosenAttribute::BasicLandType(BasicLandType::Forest));
        assert_eq!(obj.chosen_basic_land_type(), Some(BasicLandType::Forest));
    }

    #[test]
    fn controller_defaults_to_owner() {
        let obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(1),
            "Card".to_string(),
            Zone::Hand,
        );
        assert_eq!(obj.controller, obj.owner);
    }

    #[test]
    fn parse_counter_type_lore() {
        assert_eq!(parse_counter_type("lore"), CounterType::Lore);
        assert_eq!(parse_counter_type("LORE"), CounterType::Lore);
        assert_eq!(parse_counter_type("lore counter"), CounterType::Lore);
    }

    #[test]
    fn final_chapter_number_returns_max() {
        use crate::types::ability::{CounterTriggerFilter, TriggerDefinition};
        use crate::types::triggers::TriggerMode;

        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "The Eldest Reborn".to_string(),
            Zone::Battlefield,
        );
        obj.card_types.subtypes.push("Saga".to_string());
        obj.trigger_definitions = vec![
            TriggerDefinition::new(TriggerMode::CounterAdded)
                .counter_filter(CounterTriggerFilter {
                    counter_type: CounterType::Lore,
                    threshold: Some(1),
                })
                .saga_chapter(1),
            TriggerDefinition::new(TriggerMode::CounterAdded)
                .counter_filter(CounterTriggerFilter {
                    counter_type: CounterType::Lore,
                    threshold: Some(2),
                })
                .saga_chapter(2),
            TriggerDefinition::new(TriggerMode::CounterAdded)
                .counter_filter(CounterTriggerFilter {
                    counter_type: CounterType::Lore,
                    threshold: Some(3),
                })
                .saga_chapter(3),
        ]
        .into();
        assert_eq!(obj.final_chapter_number(), Some(3));
    }

    #[test]
    fn final_chapter_number_non_saga() {
        let obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Lightning Bolt".to_string(),
            Zone::Hand,
        );
        assert_eq!(obj.final_chapter_number(), None);
    }

    // ---------------------------------------------------------------------
    // CR 202.3d + CR 709.4/709.4b split-card off-stack mana value & colors.
    //
    // Assault // Battery (fixture): Assault {R} = MV 1 (Red), Battery {3}{G} =
    // MV 4 (Green). Off the stack the combined characteristics are MV 5 and
    // colors {Red, Green}. Each test drives `add_real_card` (which populates
    // `back_face` via `populate_back_face_if_dfc`) so it exercises the real
    // parsed card, then reads the fix's helpers / production seams. Every
    // assertion FAILS on the pre-fix front-only read.
    // ---------------------------------------------------------------------

    use crate::game::scenario::{GameScenario, P0};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::test_support::shared_card_db;
    use crate::types::ability::{Comparator, FilterProp, QuantityExpr, TargetFilter, TypedFilter};

    /// (a) A split card in library/graveyard/hand reports the COMBINED mana value
    /// of both halves (5), not the front half alone (1). Reverting the fix makes
    /// `effective_mana_value()` return 1 and every assertion fails.
    #[test]
    fn split_card_effective_mana_value_is_combined_off_stack() {
        let db = shared_card_db();
        for zone in [Zone::Library, Zone::Graveyard, Zone::Hand, Zone::Exile] {
            let mut sc = GameScenario::new();
            let id = sc.add_real_card(P0, "Assault", zone, db);
            let obj = sc.state.objects.get(&id).unwrap();
            assert_eq!(
                obj.back_face.as_ref().map(|b| b.name.as_str()),
                Some("Battery"),
                "back_face must hydrate the other split half off the stack in {zone:?}"
            );
            assert_eq!(
                obj.effective_mana_value(),
                5,
                "Assault // Battery combined MV must be 5 in {zone:?} (front-only = 1)"
            );
        }
    }

    /// (b) A split card off the stack has the COMBINED colors of both halves.
    /// Assault // Battery is {R} + {3}{G} → {Red, Green}. Front-only reports only
    /// {Red}, so the Green assertion fails on revert.
    #[test]
    fn split_card_effective_colors_are_combined_off_stack() {
        let db = shared_card_db();
        let mut sc = GameScenario::new();
        let id = sc.add_real_card(P0, "Assault", Zone::Hand, db);
        let colors = sc.state.objects.get(&id).unwrap().effective_colors();
        assert!(
            colors.contains(&ManaColor::Red) && colors.contains(&ManaColor::Green),
            "combined colors must include both Red and Green, got {colors:?}"
        );
        assert_eq!(
            colors.len(),
            2,
            "exactly the two half colors, WUBRG-ordered"
        );
        // Canonical WUBRG order (ManaColor::ALL): Red precedes Green.
        assert_eq!(colors, vec![ManaColor::Red, ManaColor::Green]);
    }

    /// (c) A production `FilterProp::Cmc { GE, 5 }` MATCHES a split card off the
    /// stack (combined MV 5) and a `HasColor { Green }` filter matches its
    /// combined colors; a plain {2}{R} MV-3 single-face card does NOT match
    /// either. Reverting the fix drops the Cmc/color match on the split card.
    #[test]
    fn cmc_and_color_filters_see_combined_split_characteristics() {
        let db = shared_card_db();
        let mut sc = GameScenario::new();
        let split = sc.add_real_card(P0, "Assault", Zone::Graveyard, db);
        let ogre = sc.add_real_card(P0, "Gray Ogre", Zone::Graveyard, db);
        let state = sc.state;

        let cmc_ge_5 = TargetFilter::Typed(TypedFilter {
            properties: vec![FilterProp::Cmc {
                comparator: Comparator::GE,
                value: QuantityExpr::Fixed { value: 5 },
            }],
            ..TypedFilter::card()
        });
        let has_green = TargetFilter::Typed(TypedFilter {
            properties: vec![FilterProp::HasColor {
                color: ManaColor::Green,
            }],
            ..TypedFilter::card()
        });

        let ctx = crate::game::filter::FilterContext::from_source(&state, split);
        assert!(
            crate::game::filter::matches_target_filter(&state, split, &cmc_ge_5, &ctx),
            "split card off the stack must match Cmc >= 5 (combined MV)"
        );
        assert!(
            crate::game::filter::matches_target_filter(&state, split, &has_green, &ctx),
            "split card off the stack must match HasColor(Green) (combined colors)"
        );
        // Negative: a plain {2}{R} MV-3 Red card matches neither.
        assert!(
            !crate::game::filter::matches_target_filter(&state, ogre, &cmc_ge_5, &ctx),
            "a plain {{2}}{{R}} MV-3 card must NOT match Cmc >= 5"
        );
        assert!(
            !crate::game::filter::matches_target_filter(&state, ogre, &has_green, &ctx),
            "a mono-red card must NOT match HasColor(Green)"
        );
    }

    /// (d) The zone-change LKI snapshot (`snapshot_for_zone_change`) captures the
    /// COMBINED mana value for a dying split card, so an MV-gated look-back
    /// trigger ("a card with MV 5 leaves") reads 5, not 1. A plain MV-3
    /// single-face card snapshots 3. Reverting the fix snapshots 1.
    #[test]
    fn zone_change_snapshot_records_combined_split_mana_value() {
        let db = shared_card_db();
        let mut sc = GameScenario::new();
        let split = sc.add_real_card(P0, "Assault", Zone::Battlefield, db);
        let ogre = sc.add_real_card(P0, "Gray Ogre", Zone::Battlefield, db);
        let state = &sc.state;

        let split_record = state.objects.get(&split).unwrap().snapshot_for_zone_change(
            split,
            Some(Zone::Battlefield),
            Zone::Graveyard,
        );
        assert_eq!(
            split_record.mana_value, 5,
            "dying split card's zone-change record must snapshot combined MV 5"
        );

        let ogre_record = state.objects.get(&ogre).unwrap().snapshot_for_zone_change(
            ogre,
            Some(Zone::Battlefield),
            Zone::Graveyard,
        );
        assert_eq!(
            ogre_record.mana_value, 3,
            "a plain {{2}}{{R}} single-face card snapshots MV 3, unaffected by the fix"
        );
    }

    /// (g) A non-split {2}{R} card reports MV 3 in every zone — the fix must not
    /// perturb single-face cards (no `back_face`, so the gate returns None).
    #[test]
    fn single_face_card_mana_value_unchanged_in_all_zones() {
        let db = shared_card_db();
        for zone in [
            Zone::Hand,
            Zone::Graveyard,
            Zone::Library,
            Zone::Battlefield,
        ] {
            let mut sc = GameScenario::new();
            let id = sc.add_real_card(P0, "Gray Ogre", zone, db);
            let obj = sc.state.objects.get(&id).unwrap();
            assert_eq!(
                obj.effective_mana_value(),
                3,
                "Gray Ogre {{2}}{{R}} must report MV 3 in {zone:?}"
            );
            assert_eq!(
                obj.effective_colors(),
                vec![ManaColor::Red],
                "Gray Ogre is mono-red in {zone:?}"
            );
        }
    }

    /// OR-gate anchor for the pre-payment fuse projection (PR #5093). The
    /// `spell_mana_value_for(fused)` / `spell_colors_for(fused)` helpers let a
    /// pre-payment caller (option enumeration / cast preparation on an immutable
    /// `&GameState`, before the `fused_split_spell` marker is set) request the
    /// COMBINED characteristics a fused split spell would present to spell filters
    /// (CR 202.3d + CR 702.102b). `fused = false` reports the front half; `true`
    /// reports both halves combined — WITHOUT ever touching the marker. Reverting
    /// the `_for` split (making the projection key only on the marker) makes the
    /// `true` case still report the front half and fails these assertions.
    #[test]
    fn spell_mana_value_and_colors_for_fused_hint_combine_without_marker() {
        let db = shared_card_db();
        let mut sc = GameScenario::new();
        // Breaking // Entering: Breaking {U}{B} (MV 2, {U,B}) front + Entering
        // {4}{B}{R} (MV 6, {B,R}) back Split half. Combined MV 8, colors {U,B,R}.
        let breaking = sc.add_real_card(P0, "Breaking", Zone::Hand, db);
        let obj = sc.state.objects.get(&breaking).unwrap();

        // Marker is NOT set — the object is a raw hand card mid-enumeration.
        assert!(
            !obj.fused_split_spell,
            "fixture must exercise the marker-independent `_for` path"
        );

        // fused = false: front half only (MV 2, no red).
        assert_eq!(
            obj.spell_mana_value_for(false),
            2,
            "spell_mana_value_for(false) reports the front half MV (2)"
        );
        assert!(
            !obj.spell_colors_for(false).contains(&ManaColor::Red),
            "spell_colors_for(false) is the front half (no red)"
        );

        // fused = true: combined halves (MV 8, includes red) — no marker set.
        assert_eq!(
            obj.spell_mana_value_for(true),
            8,
            "spell_mana_value_for(true) reports the COMBINED MV (8) with no marker set"
        );
        assert!(
            obj.spell_colors_for(true).contains(&ManaColor::Red),
            "spell_colors_for(true) includes Entering's red with no marker set"
        );

        // The public marker-keyed accessors still report the front half (marker unset).
        assert_eq!(
            obj.spell_mana_value(),
            2,
            "public spell_mana_value() stays marker-keyed (front half while marker unset)"
        );
    }

    /// (h) The Room gate (CR 709.5 / CR 709.5c): a Room card ON the battlefield is
    /// characterized by its unlocked-half static abilities, so it is NOT
    /// over-combined — `effective_mana_value` returns the single (front) half. The
    /// SAME Room card in hand combines both halves per CR 709.4. This proves the
    /// zone-aware battlefield-Room gate. Bottomless Pool // Locker Room:
    /// {U} + {4}{U} → combined MV 6, front-only MV 1.
    ///
    /// Note: `room_unlocks` is populated on any Room card regardless of zone (by
    /// `apply_card_face_to_object`), so the gate must key on the actual zone —
    /// `room_unlocks.is_some()` alone would wrongly exclude off-battlefield Rooms.
    #[test]
    fn room_permanent_on_battlefield_is_not_over_combined() {
        let db = shared_card_db();

        // On the battlefield: gated out → single (front) half MV 1.
        let mut sc_bf = GameScenario::new();
        let bf_id = sc_bf.add_real_card(P0, "Bottomless Pool", Zone::Battlefield, db);
        let bf_obj = sc_bf.state.objects.get(&bf_id).unwrap();
        assert_eq!(
            bf_obj.zone,
            Zone::Battlefield,
            "the Room entered the battlefield"
        );
        assert!(
            bf_obj.room_unlocks.is_some(),
            "a Room on the battlefield carries room_unlocks (CR 709.5c)"
        );
        assert_eq!(
            bf_obj.effective_mana_value(),
            1,
            "a battlefield Room is gated out of the naive combine (front half MV 1)"
        );

        // In hand: off the battlefield → combines to MV 6 (CR 709.4), even though
        // `room_unlocks` is populated at card creation.
        let mut sc_hand = GameScenario::new();
        let hand_id = sc_hand.add_real_card(P0, "Bottomless Pool", Zone::Hand, db);
        let hand_obj = sc_hand.state.objects.get(&hand_id).unwrap();
        assert_eq!(hand_obj.zone, Zone::Hand, "the Room card is in hand");
        assert_eq!(
            hand_obj.effective_mana_value(),
            6,
            "a Room card in hand combines both halves (CR 709.4b): {{U}} + {{4}}{{U}} = 6"
        );
    }

    fn exit_value_fixture(id: u64, mana_value: u32) -> GameObject {
        let mut obj = GameObject::new(
            ObjectId(id),
            CardId(id),
            PlayerId(0),
            "Exit Value Fixture".to_string(),
            Zone::Battlefield,
        );
        obj.mana_cost = ManaCost::generic(mana_value);
        obj.base_mana_cost = ManaCost::generic(mana_value);
        obj
    }

    fn install_stashed_face(obj: &mut GameObject, mana_value: u32) {
        let mut stashed = exit_value_fixture(obj.id.0 + 1000, mana_value);
        stashed.name = "Stashed Face".to_string();
        obj.back_face = Some(crate::game::printed_cards::snapshot_object_face(&stashed));
    }

    /// CR 712.6a + CR 708.2a: the exit accessor reads the restored face, not a
    /// currently displayed transformed or face-down shell. The paired
    /// flipped-only and flipped-plus-face-down arms pin CR 710.1c's distinction.
    #[test]
    fn mana_value_on_battlefield_exit_uses_the_face_that_will_be_restored() {
        let mut transformed = exit_value_fixture(1, 0);
        transformed.transformed = true;
        install_stashed_face(&mut transformed, 5);
        assert_eq!(
            transformed.mana_value_on_battlefield_exit(),
            5,
            "transformed DFC restores its stashed face"
        );

        let mut face_down = exit_value_fixture(2, 0);
        face_down.face_down = true;
        face_down.mana_cost = ManaCost::NoCost;
        face_down.base_mana_cost = ManaCost::NoCost;
        install_stashed_face(&mut face_down, 4);
        assert_eq!(
            face_down.mana_value_on_battlefield_exit(),
            4,
            "face-down permanent restores its stashed identity"
        );

        let mut copied_cost_strip = exit_value_fixture(3, 4);
        copied_cost_strip.mana_cost = ManaCost::NoCost;
        assert_eq!(
            copied_cost_strip.mana_value_on_battlefield_exit(),
            4,
            "a live cost change does not alter the printed exit cost"
        );

        let untouched = exit_value_fixture(4, 3);
        assert_eq!(
            untouched.mana_value_on_battlefield_exit(),
            3,
            "an untouched permanent uses its printed baseline"
        );

        let mut flipped_then_face_down = exit_value_fixture(5, 0);
        flipped_then_face_down.flipped = true;
        flipped_then_face_down.face_down = true;
        flipped_then_face_down.mana_cost = ManaCost::NoCost;
        flipped_then_face_down.base_mana_cost = ManaCost::NoCost;
        install_stashed_face(&mut flipped_then_face_down, 2);
        assert_eq!(
            flipped_then_face_down.mana_value_on_battlefield_exit(),
            2,
            "the face-down gate must preserve a flipped card's normal-half stash"
        );

        let mut flipped_only = exit_value_fixture(6, 2);
        flipped_only.flipped = true;
        install_stashed_face(&mut flipped_only, 9);
        assert_eq!(
            flipped_only.mana_value_on_battlefield_exit(),
            2,
            "CR 710.1c: flipped-only does not route through the stash"
        );

        let mut missing_stash = exit_value_fixture(7, 4);
        missing_stash.face_down = true;
        assert_eq!(
            missing_stash.mana_value_on_battlefield_exit(),
            4,
            "a missing stash falls back to the baseline rather than panicking"
        );

        // CR 712.6a + CR 712.8b: a modal card cast back face up (Valentin, Dean of the Vein
        // cast as Lisette, Dean of the Root) keeps its front face, stashed, off the battlefield.
        let mut modal_back = exit_value_fixture(8, 4);
        modal_back.modal_back_face = true;
        install_stashed_face(&mut modal_back, 5);
        assert_eq!(
            modal_back.mana_value_on_battlefield_exit(),
            5,
            "a modal back face up restores its stashed front face"
        );

        // CR 712.6a + CR 712.6c: the same card transformed back to its front face (Moonmist)
        // shows its front face, which is the base, even with both flags set.
        let mut both_flags = exit_value_fixture(9, 1);
        both_flags.transformed = true;
        both_flags.modal_back_face = true;
        install_stashed_face(&mut both_flags, 5);
        assert_eq!(
            both_flags.mana_value_on_battlefield_exit(),
            1,
            "a front-face-up permanent with both flags uses its base"
        );
    }

    #[test]
    fn prepared_copy_source_serde_defaults_omits_and_round_trips() {
        let mut object = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Prepare copy".to_string(),
            Zone::Exile,
        );
        let absent = serde_json::to_value(&object).unwrap();
        assert!(absent.get("prepared_copy_source").is_none());

        let legacy: GameObject = serde_json::from_value(absent).unwrap();
        assert_eq!(legacy.prepared_copy_source, None);

        object.prepared_copy_source = Some(ObjectId(77));
        let canonical = serde_json::to_value(&object).unwrap();
        assert_eq!(canonical["prepared_copy_source"], serde_json::json!(77));
        let restored: GameObject = serde_json::from_value(canonical).unwrap();
        assert_eq!(restored.prepared_copy_source, Some(ObjectId(77)));
    }

    // ---- Issue #8485: the resolution-install and carry-over authorities ----

    fn eot_shield() -> ReplacementDefinition {
        ReplacementDefinition::new(crate::types::replacements::ReplacementEvent::DamageDone)
            .prevention_shield(crate::types::ability::PreventionAmount::All)
            .expiry(crate::types::ability::RestrictionExpiry::EndOfTurn)
    }

    /// CR 611.2a + CR 614.3: the install authority stamps `Resolution` and leaves
    /// the base store untouched. The base half is the invariant that makes the
    /// carry-over idempotent — a def in base AND in the carried set applies twice.
    #[test]
    fn install_resolution_replacement_stamps_origin_and_leaves_base_untouched() {
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Host".to_string(),
            Zone::Battlefield,
        );
        obj.install_resolution_replacement(eot_shield());
        assert_eq!(obj.replacement_definitions.len(), 1);
        assert!(obj.replacement_definitions[0].is_resolution_installed());
        assert!(
            obj.base_replacement_definitions.is_empty(),
            "a resolution-installed shield stays out of the characteristic baseline"
        );
    }

    /// CR 611.2a (issue #8485, round-1 BLOCKER 4): a def with NO expiry is refused
    /// the `Resolution` stamp and installed live-only — exactly today's behavior,
    /// layer-fragile but never immortal. All three `turns.rs` prunes key on `expiry`
    /// alone, so carrying an unbounded def across every reset would make it
    /// permanent.
    ///
    /// The reachable caller is `add_target_replacement`'s unstated-duration NON-shield
    /// rider: `with_resolution_shield_expiry` is gated on `shield_kind.is_shield()`
    /// precisely so those keep `None`.
    #[test]
    fn resolution_install_refuses_an_unbounded_def() {
        let unbounded =
            ReplacementDefinition::new(crate::types::replacements::ReplacementEvent::GainLife);
        assert!(unbounded.expiry.is_none());
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Host".to_string(),
            Zone::Battlefield,
        );
        obj.install_resolution_replacement(unbounded);
        assert!(
            !obj.replacement_definitions[0].is_resolution_installed(),
            "an unbounded def must NOT be carried across layer passes"
        );

        // PAIRED POSITIVE REACH-GUARD: the same def WITH an expiry is stamped.
        let bounded =
            ReplacementDefinition::new(crate::types::replacements::ReplacementEvent::GainLife)
                .expiry(crate::types::ability::RestrictionExpiry::EndOfTurn);
        let mut obj2 = GameObject::new(
            ObjectId(2),
            CardId(1),
            PlayerId(0),
            "Host".to_string(),
            Zone::Battlefield,
        );
        obj2.install_resolution_replacement(bounded);
        assert!(obj2.replacement_definitions[0].is_resolution_installed());
    }

    /// The MG2 idempotence contract as an executable assertion, not prose:
    /// `reseed(reseed(live, X), Y) == reseed(live, Y)` for any baselines X, Y.
    /// This is what makes the carry-over safe under the up-to-three wholesale live
    /// rewrites a single layer pass performs (Step-1 reset, Layer-1a copy
    /// application, Layer-1b face-down reseed).
    #[test]
    fn reseed_carrying_resolution_effects_is_idempotent_across_baselines() {
        let mut carried = eot_shield();
        carried.origin = crate::types::ability::DefinitionOrigin::Resolution;
        carried.is_consumed = true;

        let base_x: Arc<Vec<ReplacementDefinition>> = Arc::new(vec![ReplacementDefinition::new(
            crate::types::replacements::ReplacementEvent::GainLife,
        )]);
        let base_y: Arc<Vec<ReplacementDefinition>> = Arc::new(vec![
            ReplacementDefinition::new(crate::types::replacements::ReplacementEvent::Draw),
            ReplacementDefinition::new(crate::types::replacements::ReplacementEvent::DamageDone),
        ]);

        let live: Definitions<ReplacementDefinition> = vec![
            ReplacementDefinition::new(crate::types::replacements::ReplacementEvent::GainLife),
            carried.clone(),
        ]
        .into();

        let once = reseed_replacements_carrying_resolution_effects(&live, &base_y);
        let twice = reseed_replacements_carrying_resolution_effects(
            &reseed_replacements_carrying_resolution_effects(&live, &base_x),
            &base_y,
        );
        assert_eq!(
            once.as_slice(),
            twice.as_slice(),
            "reseed(reseed(live, X), Y) must equal reseed(live, Y)"
        );
        assert!(once
            .iter_all()
            .any(|d| d.is_resolution_installed() && d.is_consumed));

        // Zero-alloc fast path: no carried entry means the baseline `Arc` itself.
        let plain: Definitions<ReplacementDefinition> = vec![ReplacementDefinition::new(
            crate::types::replacements::ReplacementEvent::GainLife,
        )]
        .into();
        let reseeded = reseed_replacements_carrying_resolution_effects(&plain, &base_y);
        assert_eq!(reseeded.as_slice(), base_y.as_slice());
    }

    /// CR 613.1: the base back-fill on an uninitialized fixture must never capture
    /// a resolution shield — that is what keeps the idempotence invariant ("no
    /// baseline ever contains a `Resolution` member") unconditional.
    #[test]
    fn base_backfill_never_captures_a_resolution_shield() {
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Host".to_string(),
            Zone::Battlefield,
        );
        obj.base_characteristics_initialized = false;
        obj.install_resolution_replacement(eot_shield());
        obj.sync_missing_base_characteristics();
        assert!(
            obj.base_replacement_definitions.is_empty(),
            "a Resolution def must not be back-filled into base"
        );

        // PAIRED POSITIVE REACH-GUARD: a Characteristic def IS still back-filled.
        let mut obj2 = GameObject::new(
            ObjectId(2),
            CardId(1),
            PlayerId(0),
            "Host".to_string(),
            Zone::Battlefield,
        );
        obj2.base_characteristics_initialized = false;
        obj2.replacement_definitions.push(eot_shield());
        obj2.sync_missing_base_characteristics();
        assert_eq!(obj2.base_replacement_definitions.len(), 1);
    }

    #[test]
    fn prepared_copy_source_is_non_copiable_zone_bookkeeping() {
        let mut entering = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Copied permanent".to_string(),
            Zone::Battlefield,
        );
        entering.prepared_copy_source = Some(ObjectId(77));
        entering.reset_for_battlefield_entry(1, 1);
        assert_eq!(entering.prepared_copy_source, None);

        entering.prepared_copy_source = Some(ObjectId(77));
        entering.reset_for_battlefield_exit();
        assert_eq!(entering.prepared_copy_source, None);
    }

    /// U1 — CR 603.10 + CR 400.7: `overlay_source_projection` is the inverse of the
    /// latch projection for every field an enter observer's filter can read, on both a
    /// live-entrant base and a `GameObject::new` skeleton.
    #[test]
    fn overlay_source_projection_inverts_snapshot() {
        use crate::types::counter::CounterType;
        use crate::types::game_state::GameState;
        use crate::types::keywords::Keyword;

        let mut state = GameState::new_two_player(7);
        let id = crate::game::zones::create_object(
            &mut state,
            CardId(42),
            PlayerId(0),
            "Observed Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&id).expect("created");
            obj.card_types.core_types = vec![CoreType::Creature];
            obj.card_types.subtypes = vec!["Bear".to_string()];
            obj.power = Some(2);
            obj.toughness = Some(2);
            obj.layer_base_power = Some(2);
            obj.layer_base_toughness = Some(2);
            obj.keywords = vec![Keyword::Flying];
            obj.counters.insert(CounterType::Plus1Plus1, 1);
            obj.tapped = true;
            obj.controller = PlayerId(0);
            obj.incarnation = 3;
        }
        let original = state.objects[&id].clone();
        let ctx = crate::game::triggers::trigger_source_context_for_latch(&state, &original);

        let assert_inverse = |view: &GameObject| {
            assert_eq!(view.incarnation, original.incarnation);
            assert_eq!(view.zone, original.zone);
            assert_eq!(view.card_id, original.card_id);
            assert_eq!(view.name, original.name);
            assert_eq!(view.power, original.power);
            assert_eq!(view.toughness, original.toughness);
            assert_eq!(view.layer_base_power, original.layer_base_power);
            assert_eq!(view.layer_base_toughness, original.layer_base_toughness);
            assert_eq!(view.controller, original.controller);
            assert_eq!(view.owner, original.owner);
            assert_eq!(view.card_types.core_types, original.card_types.core_types);
            assert_eq!(view.card_types.subtypes, original.card_types.subtypes);
            assert_eq!(view.card_types.supertypes, original.card_types.supertypes);
            assert_eq!(view.keywords, original.keywords);
            assert_eq!(view.color, original.effective_colors());
            assert_eq!(view.counters, original.counters);
            assert_eq!(view.tapped, original.tapped);
            assert_eq!(view.is_token, original.is_token);
            assert_eq!(view.attachments, original.attachments);
            assert_eq!(view.phase_status, original.phase_status);
            assert_eq!(view.timestamp, original.timestamp);
        };

        // Live base: later changes on the object are overwritten by the projection.
        let mut live = original.clone();
        live.counters.insert(CounterType::Plus1Plus1, 3);
        live.power = Some(4);
        live.keywords.push(Keyword::Haste);
        live.controller = PlayerId(1);
        live.tapped = false;
        live.incarnation = 4;
        assert_ne!(
            live.counters, original.counters,
            "precondition: the live base differs"
        );
        live.overlay_source_projection(&ctx);
        assert_inverse(&live);

        // Skeleton base.
        let mut skeleton =
            GameObject::new(id, CardId(0), PlayerId(1), String::new(), Zone::Graveyard);
        skeleton.overlay_source_projection(&ctx);
        assert_inverse(&skeleton);
    }

    /// CR 606.3: every `GameObject` field the object decoder skips is either a
    /// derived read-out computed again after a reconstruction, or rule state
    /// carried by `UndecodedObjectRules`. A new skipped field fails here until it
    /// is classified, so a serde reconstruction cannot drop it silently.
    #[test]
    fn decoder_skipped_object_fields_are_carried_or_derived() {
        const DERIVED: [&str; 12] = [
            "unimplemented_mechanics",
            "has_summoning_sickness",
            "devotion",
            "has_mana_ability",
            "mana_ability_index",
            "available_mana_pips",
            "blocked_abilities",
            "commander_tax",
            // CR 702.16 + CR 613.1f: rebuilt by every layer flush.
            "protection_provenance",
            "keyword_origins",
            // CR 702.16p: rebuilt by every layer flush.
            "protection_start_grants",
            // CR 613.7a: rebuilt from live granting effects by every layer flush.
            "static_grant_timestamps",
        ];
        let source = crate::source_census::code_lines(include_str!("game_object.rs"));
        let body = source
            .split_once("pub struct GameObject {")
            .and_then(|(_, rest)| rest.split_once("\n}"))
            .map(|(body, _)| body)
            .expect("GameObject definition");
        let mut skipped = std::collections::BTreeSet::new();
        let mut walked = std::collections::BTreeSet::new();
        let mut attributes = String::new();
        for line in body.lines().map(str::trim) {
            // A field line is `[pub ]name: Type`; private fields count too.
            let Some((field, _)) = line
                .strip_prefix("pub ")
                .unwrap_or(line)
                .split_once(':')
                .filter(|(name, rest)| {
                    !rest.starts_with(':')
                        && !name.is_empty()
                        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
                })
            else {
                attributes.push_str(line);
                continue;
            };
            walked.insert(field.to_string());
            if attributes
                .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .any(|token| token == "skip" || token == "skip_deserializing")
            {
                skipped.insert(field.to_string());
            }
            attributes.clear();
        }
        assert!(
            walked.contains("damage_marked"),
            "reach guard: private fields must be walked"
        );
        let carried = serde_json::to_value(UndecodedObjectRules::default()).unwrap();
        let expected: std::collections::BTreeSet<String> = DERIVED
            .iter()
            .map(|field| field.to_string())
            .chain(carried.as_object().unwrap().keys().cloned())
            .collect();
        assert_eq!(skipped, expected);
    }
}

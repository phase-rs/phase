use std::convert::Infallible;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::types::ability::AbilityTag;
use crate::types::card_type::CoreType;
use crate::types::phase::Phase;
use crate::types::player::PlayerId;

/// CR 603.2: Event-keyed bucket discriminator for the battlefield
/// `TriggerIndex`. Indexes the small set of structural axes that statically
/// constrain which event a battlefield trigger could match. A given event maps
/// to one or more keys; a given trigger definition maps to one or more keys
/// (or to the `unclassified` bucket via empty derivation).
///
/// CR 603.2 over-approximation invariant: it is correctness-preserving to emit
/// MORE keys for an event or for a trigger definition than are strictly
/// necessary; it is a silent trigger-drop bug to emit FEWER. The index's
/// `unclassified` bucket is the safety net for any `TriggerMode` whose match
/// shape is dynamic (filter depends on game state) or not yet classified here.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TriggerEventKey {
    /// CR 603.6a: A permanent entered the battlefield. `Some(core_type)` is
    /// emitted for triggers whose `valid_card` filter narrows to exactly one
    /// `CoreType`; `None` covers the unrestricted "whenever a permanent enters"
    /// shape. The event-side deriver emits BOTH the broad `None` key AND one
    /// `Some(ct)` per element of `ZoneChangeRecord.core_types` so narrow and
    /// broad listeners both fire.
    EnterBattlefield(Option<CoreType>),
    /// CR 603.6c: A permanent moved from battlefield to any other zone
    /// (death, exile, return-to-hand, library shuffle, library bottom).
    LeaveBattlefield(Option<CoreType>),
    /// CR 603.6c + CR 701.8 (Destroy) + CR 404 (graveyard zone): Subset of
    /// `LeaveBattlefield` where the destination is the graveyard. Emitted on
    /// the event side as BOTH `LeaveBattlefield` AND `Dies` so dies-triggers
    /// (Blood Artist) and leaves-triggers (Skyclave Apparition) can coexist.
    Dies(Option<CoreType>),
    /// CR 601.2i: A spell was cast OR copied (CR 707.10). `Some(core_type)` is
    /// emitted for triggers whose `valid_card` filter narrows to exactly one
    /// `CoreType` (e.g. "whenever a player casts a creature spell").
    SpellCast(Option<CoreType>),
    /// CR 603.2 + CR 115.1: An object or player became the target of a spell
    /// or ability.
    BecomesTarget,
    /// CR 508.1: One or more creatures were declared as attackers.
    Attacks,
    /// CR 509.1: A creature was declared as a blocker (or a creature became
    /// blocked).
    Blocks,
    /// CR 119.1 + CR 120.1 (damage): Damage was dealt. Coarsely keyed — the
    /// per-trigger matcher resolves source/target/amount/combat-vs-noncombat at
    /// match time.
    DealsDamage,
    /// CR 615 (prevention): Damage was prevented.
    DamagePrevented,
    /// CR 121.1: One or more cards were drawn.
    CardsDrawn,
    /// CR 119.3 (life gain/loss): A player's life total changed.
    LifeChanged,
    /// CR 106 (mana) + CR 605 (mana abilities): Mana was added to a player's
    /// mana pool, OR a permanent emitted a `TappedForMana` event. Coarse key —
    /// the matcher distinguishes the two TriggerModes.
    ManaProduced,
    /// CR 700.14 (cost-paid context): cumulative mana spent on a spell.
    ManaSpent,
    /// CR 122.1 (counter rules): One or more counters were added to a permanent
    /// or player. The bucket covers all `CounterAdded*` variants (the matcher
    /// distinguishes per-counter-type at match time).
    CounterAdded,
    /// CR 122.1: One or more counters were removed.
    CounterRemoved,
    /// CR 603.2b: A phase or step began. Keyed by the specific `Phase` so
    /// at-the-beginning-of-Upkeep triggers do not consult on every step.
    BeginningOfPhase(Phase),
    /// CR 701.26: A permanent became tapped.
    Taps,
    /// CR 605 (mana abilities): A permanent became tapped specifically for
    /// mana.
    TapsForMana,
    /// CR 701.26: A permanent became untapped.
    Untaps,
    /// CR 701.21: A permanent was sacrificed.
    Sacrificed,
    /// CR 701.8: A permanent was destroyed.
    Destroyed,
    /// CR 613.1b: a permanent's controller changed — the `ControllerChanged`
    /// event published by the control-changing instruction handlers
    /// (`GainControl`, `ExchangeControl`, the cleanup reversion of an "until end
    /// of turn" control effect) and by a full layer evaluation's controller diff
    /// for control it derives without an instruction (static / Aura control, a
    /// lapsed `ForAsLongAs` duration).
    /// NOTE: this publishes every control change actually derived by a full
    /// layer evaluation, without duplicating existing instruction publication.
    /// It does not guarantee that every rules-required control transition is
    /// derived; phase-rs/phase#10947 remains.
    ChangesController,
    /// CR 701.9: A player discarded a card.
    Discarded,
    /// CR 701.17: A player put cards into their graveyard from their library.
    Milled,
    /// CR 111.1: A token was created (or a card was conjured).
    TokenCreated,
    /// CR 701.3 (Attach) + CR 702.6 (Equip): An Aura/Equipment/Fortification
    /// became attached (or unattached).
    AttachmentChanged,
    /// CR 701.40 (Manifest) + CR 712 (face-down spells/permanents): A permanent
    /// transformed or turned face up.
    FaceOrTransform,
    /// CR 122 (counters) + CR 704 / poison: A player counter (poison,
    /// experience, energy, rad) changed.
    PlayerCounterChanged,
    /// CR 705 (flipping a coin) + CR 706 (rolling a die): A die was rolled or
    /// a coin was flipped.
    DieOrCoin,
    /// CR 725 (Monarch) + CR 726 (Initiative): Designation changed hands.
    MonarchOrInitiative,
    /// CR 701.52a + CR 702.159a: An Attraction was visited after rolling to visit.
    VisitAttraction,
    /// Digital-only Specialize: a permanent specialized into a color-specific face.
    Specializes,
    /// CR 104.3: A player lost the game.
    PlayerLost,
    /// CR 701.30: A clash occurred.
    Clashed,
    /// CR 701.38: A vote was cast or resolved.
    Voted,
    /// CR 731: Day/Night designation flipped.
    DayNightChanged,
    /// CR 309 (Dungeon) + CR 716 (Class) + CR 719 (Case): Dungeon/Class/Case
    /// state change (room entered, class level gained, case solved, dungeon
    /// completed).
    DungeonOrClassOrCase,
    /// CR 701.22 (Scry) / CR 701.25 (Surveil) / CR 701.23 (Search) /
    /// CR 701.59 (Collect Evidence) / CR 701.34 (Proliferate): generic
    /// player-action events routed through `PlayerPerformedAction`.
    PlayerActionPerformed,
    /// Avatar crossover (no CR — set-specific mechanic): Bending events
    /// (Firebend, Airbend, Earthbend, Waterbend, ElementalBend).
    Bending,
    /// CR 500 (turn structure) + CR 603.2b: `TurnStarted` event. Distinct from
    /// `BeginningOfPhase` because `TurnBegin` triggers fire on the per-turn
    /// boundary, not on any specific in-turn phase.
    TurnStarted,
    /// CR 701.13: An exile resolution event.
    Exiled,
    /// CR 701.20: A card was revealed.
    Revealed,
    /// CR 602.1 (activated abilities) + CR 603.1 (triggered abilities):
    /// keyword-activated, ability-copy, and ninjutsu activation events.
    AbilityOrCopyActivated,
    /// CR 603.2 + CR 603.3b: a triggered ability triggered (another ability's
    /// trigger condition is that triggering).
    AbilityTriggered,
    /// CR 702.112: A creature became renowned.
    Renowned,
    /// CR 701.37: A creature became monstrous.
    BecomesMonstrous,
    /// CR 701.62: A manifest-dread resolution.
    ManifestDreadResolved,
    /// CR 701.44b: a permanent explored (`GameEvent::Explored`).
    Explored,
    /// CR 701.57a: A discover resolution.
    DiscoverResolved,
    /// CR 701.46a: An adapt resolution.
    AdaptResolved,
    /// CR 701.50f: A permanent connived (the connive process — draw, discard,
    /// maybe +1/+1 — completed).
    ConniveResolved,
    /// CR 701.43d: A creature was exerted.
    Exerted,
    /// CR 702.154c: A creature enlisted another creature.
    Enlisted,
    /// CR 702.143a: A card was foretold.
    Foretold,
    /// CR 701.14: A fight resolution (separate from generic deals-damage
    /// because the matcher dispatches on `EffectResolved { kind: Fight }`).
    Fight,
    /// CR 702.26c: A permanent phased in.
    PhaseIn,
    /// CR 702.26b: A permanent phased out.
    PhaseOut,
}

impl TriggerEventKey {
    /// CR 603.10: whether an ability that triggers on an event with this key
    /// "looks back in time", so a permanent that left the battlefield in the
    /// same event (or the same instruction) as the event still sees it.
    /// Every other trigger checks the objects that exist immediately after the
    /// event.
    pub fn is_look_back(&self) -> bool {
        match self {
            // CR 603.10a: leaves-the-battlefield abilities (dying included) and
            // abilities that trigger when a player sacrifices a permanent.
            // CR 701.8a + CR 603.6c: destroying a permanent moves it from the
            // battlefield to its owner's graveyard, so a destroy trigger is a
            // leaves-the-battlefield ability too.
            Self::LeaveBattlefield(_) | Self::Dies(_) | Self::Sacrificed | Self::Destroyed => {
                true
            }
            // CR 603.10b: abilities that trigger when a permanent phases out.
            Self::PhaseOut => true,
            // CR 603.10c: abilities that trigger when an object becomes
            // unattached. The key is coarse (attach and unattach share it), so
            // this over-approximates toward observation.
            Self::AttachmentChanged => true,
            // CR 603.10d: abilities that trigger when a player loses control of
            // an object.
            Self::ChangesController => true,
            // CR 603.10f: abilities that trigger when a player loses the game.
            Self::PlayerLost => true,
            Self::EnterBattlefield(_)
            | Self::SpellCast(_)
            | Self::BecomesTarget
            | Self::Attacks
            | Self::Blocks
            | Self::DealsDamage
            | Self::DamagePrevented
            | Self::CardsDrawn
            | Self::LifeChanged
            | Self::ManaProduced
            | Self::ManaSpent
            | Self::CounterAdded
            | Self::CounterRemoved
            | Self::BeginningOfPhase(_)
            | Self::Taps
            | Self::TapsForMana
            | Self::Untaps
            | Self::Discarded
            | Self::Milled
            | Self::TokenCreated
            | Self::FaceOrTransform
            | Self::PlayerCounterChanged
            | Self::DieOrCoin
            | Self::MonarchOrInitiative
            | Self::VisitAttraction
            | Self::Specializes
            | Self::Clashed
            | Self::Voted
            | Self::DayNightChanged
            | Self::DungeonOrClassOrCase
            | Self::PlayerActionPerformed
            | Self::Bending
            | Self::TurnStarted
            | Self::Exiled
            | Self::Revealed
            | Self::AbilityOrCopyActivated
            | Self::Renowned
            | Self::BecomesMonstrous
            | Self::ManifestDreadResolved
            | Self::Explored
            | Self::DiscoverResolved
            | Self::AdaptResolved
            | Self::ConniveResolved
            | Self::Exerted
            | Self::Enlisted
            | Self::Foretold
            | Self::Fight
            // CR 603.10: not among the CR 603.10a-g look-back events, so it sees the
            // objects that exist immediately after the event.
            | Self::AbilityTriggered
            | Self::PhaseIn => false,
        }
    }
}

/// CR 508.3a: Filter for attack target type in "attacks [a target]" triggers.
///
/// Decoded through a normalizing `Deserialize` (`remote = "Self"`): the legacy
/// unit form `"Planeswalker"` (written before the variant carried a `subtype`;
/// it always meant every planeswalker the protected player controls) still
/// loads as `Planeswalker { subtype: None }`. This is a deliberate, narrow
/// departure from the strict card-data / transport decode policy in
/// `game_state.rs` (obsolete tags stay rejected): the tag only ever had one
/// meaning, so accepting it loses nothing. Precedent: the `TriggerMode` shim
/// below and the `WardCost` shim in `keywords.rs`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub enum AttackTargetFilter {
    Player,
    /// CR 508.1c: "can't attack planeswalkers you control" — attacks against
    /// planeswalkers the protected player controls. Controller-anchored (the
    /// matcher compares against `source_controller`, never `source_owner`).
    /// CR 205.3j: `subtype: Some(_)` narrows to planeswalkers bearing the
    /// named subtype (a planeswalker subtype, canonicalized by
    /// `parse_subtype`), e.g. "can't attack Jaces you control"; `None`
    /// defends all of them.
    Planeswalker {
        subtype: Option<String>,
    },
    PlayerOrPlaneswalker,
    Battle,
    /// CR 506.2 + CR 508.1a: "can't attack its owner" — the permanent may not
    /// declare an attack against the player who owns it (distinct from controller).
    Owner,
    /// CR 506.2 + CR 508.1c: "can't attack its owner or planeswalkers its owner
    /// controls" restricts attacks against the owning player and planeswalkers
    /// that player controls.
    OwnerOrPlaneswalker,
    /// CR 508.1c + CR 508.5 + CR 109.4: "you or permanents you control" defends
    /// you plus every attackable permanent you control — planeswalkers AND
    /// battles (CR 310.5: battles can be attacked). Distinct from
    /// `PlayerOrPlaneswalker`, which excludes battles. Control of the defended
    /// planeswalker/battle is compared per CR 109.4.
    PlayerOrPermanents,
    /// CR 508.1a + CR 725.1: "attacks the monarch" — a Player-type attack whose
    /// defending player must currently hold the monarch designation
    /// (`state.monarch`). The monarch is a single dynamic player identity, so
    /// unlike the other scope variants this cannot be evaluated by the pure type
    /// matcher — it is resolved in the stateful `attack_target_matches` against
    /// `state.monarch` (The Spear of Bashenga). If there is no monarch
    /// (CR 725.1 — no monarch until an effect creates one), it never matches.
    Monarch,
    /// CR 508.1c + CR 508.6: "a player it has already attacked this turn" — the
    /// self-referential attack restriction that lets a creature untap into an
    /// additional combat phase without re-attacking the same opponent
    /// (Bloodthirster, Port Razer: "This creature can't attack a player it has
    /// already attacked this turn."). CR 508.6 defines when a player has
    /// "attacked [a player]"; CR 508.7a ties a creature's attack to the player
    /// chosen as it was declared, which is what the per-creature
    /// `creature_attacked_defenders_this_turn` ledger records (direct player
    /// attacks only).
    ///
    /// KIND-GATED on the declared target: attacking a planeswalker or a battle is
    /// not attacking a player (CR 506.3), and the printed restriction names only
    /// planeswalkers/battles, so those pairings never match — the restriction
    /// stops a repeat attack on a PLAYER, never an attack on a planeswalker or
    /// battle (official Port Razer ruling, 2024-04-12).
    ///
    /// Source-OBJECT relative (like [`Self::Owner`]) rather than
    /// source-CONTROLLER relative: "it" is the permanent carrying the
    /// restriction, so the runtime matcher needs that object's id, not the
    /// controller the `you`-scoped variants resolve.
    PlayerAttackedBySourceThisTurn,
}

impl Serialize for AttackTargetFilter {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        AttackTargetFilter::serialize(self, serializer)
    }
}

/// Non-buffering visitor behind `AttackTargetFilter`'s normalizing
/// `Deserialize`. Routes every current-shape payload to the derived
/// implementation and maps the one legacy unit tag (`"Planeswalker"`) onto
/// its only historical meaning. Uses `deserialize_any`, so it needs a
/// self-describing format (serde_json, serde-wasm-bindgen — the only ones in
/// use); bincode / postcard cannot decode an `AttackTargetFilter`.
struct AttackTargetFilterVisitor;

impl<'de> serde::de::Visitor<'de> for AttackTargetFilterVisitor {
    type Value = AttackTargetFilter;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an AttackTargetFilter (variant name string or externally tagged map)")
    }

    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<AttackTargetFilter, E> {
        use serde::de::IntoDeserializer;
        match v {
            // CR 508.1c: before the `subtype` axis existed, the unit
            // `Planeswalker` filter was only ever every planeswalker the
            // protected player controls.
            "Planeswalker" => Ok(AttackTargetFilter::Planeswalker { subtype: None }),
            other => {
                AttackTargetFilter::deserialize(IntoDeserializer::<E>::into_deserializer(other))
            }
        }
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(
        self,
        map: A,
    ) -> Result<AttackTargetFilter, A::Error> {
        AttackTargetFilter::deserialize(serde::de::value::MapAccessDeserializer::new(map))
    }
}

impl<'de> Deserialize<'de> for AttackTargetFilter {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(AttackTargetFilterVisitor)
    }
}

/// CR 701.31 + CR 701.31d: which role the trigger's source must occupy in the
/// planeswalk event. `From` binds the source to the plane/phenomenon walked away
/// from, `To` binds it to the plane/phenomenon walked to (the encounter/arrival
/// endpoint), and `Any` is source-independent — it fires for any planeswalk
/// (CR 901.11), used by delayed "when a player planeswalks" triggers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlaneswalkRole {
    From,
    To,
    Any,
}

/// CR 701.44a: the branch an explore's revealed card took — a land card goes to
/// hand; any other card gives the explorer a +1/+1 counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExploredCard {
    Land,
    Nonland,
}

/// CR 603.2 + CR 603.3a + CR 109.5: which endpoint of a control change a
/// `ChangesController` trigger's "you" names. `Loses` — "When you lose control
/// of ~" — is a CR 603.10d look-back trigger; `Gains` — "When you gain control
/// of ~ [from another player]" — is an ordinary trigger (CR 603.10). The axis is
/// also the CR 603.10 / CR 603.10d distinction any future look-back collection
/// for this mode keys on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ControlChangeSide {
    Loses,
    Gains,
}

impl ControlChangeSide {
    /// The player on this side of a change from `old_controller` to
    /// `new_controller`. Single authority for the matcher's direction test and
    /// the CR 603.3a trigger-controller attribution.
    pub fn participant(self, old_controller: PlayerId, new_controller: PlayerId) -> PlayerId {
        match self {
            // CR 603.10d: the player who lost control is the pre-change controller.
            ControlChangeSide::Loses => old_controller,
            // CR 603.10 + CR 603.3a: the player who gained control controls the
            // trigger, and is the controller immediately after the event.
            ControlChangeSide::Gains => new_controller,
        }
    }
}

/// CR 603.2 + CR 608.2: the point in another ability's lifecycle that a
/// meta-trigger observes. The two points are distinct events with distinct
/// timing consequences: an ability that triggers may still be countered
/// (CR 701.5) or have its intervening-if fail (CR 603.4) and therefore never
/// resolve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AbilityLifecyclePoint {
    /// CR 603.2: the observed ability's trigger condition was met.
    Triggered,
    /// CR 608.2: the observed ability finished resolving.
    Resolved,
}

/// CR 603.2 + CR 603.3b: whose triggered ability an
/// `AbilityTriggered { cause, source }` observer watches, relative to the
/// cause subjects its `valid_card` admits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CausedAbilitySource {
    /// "causes a triggered ability **of that creature** to trigger": the
    /// observed ability's source is one of the admitted cause subjects.
    CausingObject,
    /// "causes a triggered ability to trigger": any triggered ability whose
    /// cause has an admitted subject.
    Any,
}

/// All trigger modes from Forge's TriggerType enum (CR 603).
///
/// Triggered abilities have a trigger condition and an effect, written as
/// "[When/Whenever/At] [trigger condition], [effect]" (CR 603.1). When a game event
/// matches a trigger condition, the ability automatically triggers (CR 603.2) and is
/// placed on the stack the next time a player would receive priority (CR 603.3).
///
/// Matched case-sensitively against Forge trigger mode strings.
///
/// Decoded through a normalizing `Deserialize` (`remote = "Self"`): the legacy
/// unit form `"ChangesController"` (written before the variant carried a
/// `ControlChangeSide`; it always meant "when you lose control") still loads
/// as `ChangesController { side: Loses }`, and the unit form `"Explored"`
/// (written before the `revealed` qualifier) loads as
/// `Explored { revealed: None }`. This is a deliberate, narrow
/// departure from the strict card-data / transport decode policy in
/// `game_state.rs` (obsolete tags stay rejected): each tag only ever had one
/// meaning, so accepting it loses nothing. Precedent: the `WardCost` shim in
/// `keywords.rs`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub enum TriggerMode {
    // Zone changes — CR 603.6: zone-change triggers look for objects in their new zone.
    /// CR 603.6a: Enters-the-battlefield and other zone-change triggers.
    ChangesZone,
    /// CR 603.6: Zone change affecting all objects matching a filter.
    ChangesZoneAll,
    /// CR 603.2 + CR 603.10 / CR 603.10d (side-dependent): fires on a
    /// `ControllerChanged` event for the endpoint `side` names — `Loses` is the
    /// player who lost control (look-back, CR 603.10d), `Gains` the player who
    /// gained it (ordinary, CR 603.10).
    ChangesController {
        side: ControlChangeSide,
    },
    /// CR 603.6c: Leaves-the-battlefield trigger — fires when a permanent moves from battlefield.
    LeavesBattlefield,

    // Damage — CR 120 (Damage)
    /// CR 120.2: Trigger when a source deals damage.
    DamageDone,
    DamageDoneOnce,
    DamageAll,
    DamageDealtOnce,
    DamageDoneOnceByController,
    /// CR 120.2: Trigger when an object or player is dealt damage.
    DamageReceived,
    DamagePreventedOnce,
    ExcessDamage,
    ExcessDamageAll,

    // Spells and abilities — CR 601.2i: triggers when a spell is cast or put on the stack.
    /// CR 601.2i: Triggers when a spell becomes cast.
    SpellCast,
    SpellCopy,
    SpellCastOrCopy,
    AbilityCast,
    AbilityResolves,
    /// CR 603.2 + CR 603.3b: "Whenever [cause] causes a triggered ability
    /// [of that creature] to trigger". `cause` reuses the CR 603.2d doubler
    /// axis; the ordinary `valid_card` filters the cause subject, not the
    /// ability's source.
    AbilityTriggered {
        cause: crate::types::statics::TriggerCause,
        source: CausedAbilitySource,
    },
    SpellAbilityCast,
    SpellAbilityCopy,
    /// CR 603.2g: Triggers when a spell or ability is countered (event must actually occur).
    Countered,

    // Combat -- attackers (CR 508.3: trigger conditions for attackers being declared)
    /// CR 508.3a: "Whenever [a creature] attacks" — triggers when declared as attacker.
    Attacks,
    /// CR 508.3d: "Whenever [a player] attacks" — triggers when one or more creatures attack.
    AttackersDeclared,
    /// CR 508.3d: "Whenever you attack" — triggers for the attacking player.
    YouAttack,
    /// CR 508.3d + CR 509.1h: "Whenever one or more [creatures] attack [you] and
    /// aren't blocked" — fires after blockers are declared when at least one
    /// matching attacker was not assigned blockers.
    YouAttackUnblocked,
    AttackersDeclaredOneTarget,
    /// CR 509.1h: Triggers when an attacking creature becomes blocked.
    AttackerBlocked,
    AttackerBlockedOnce,
    /// CR 509.1h: Triggers when a specific creature blocks the attacker.
    AttackerBlockedByCreature,
    AttackerUnblocked,
    AttackerUnblockedOnce,

    // Combat -- blockers (CR 509)
    /// CR 509.1h: "Whenever [a creature] blocks" — triggers when declared as blocker.
    Blocks,
    /// CR 509.4: Triggers after all blockers are declared.
    BlockersDeclared,
    /// CR 509.1h + CR 603.2e: "Becomes blocked" trigger.
    BecomesBlocked,

    // Counters — CR 122 (Counters)
    /// CR 122.6: Triggers when one or more counters are placed on a permanent or player.
    CounterAdded,
    CounterAddedOnce,
    CounterAddedAll,
    CounterPlayerAddedAll,
    CounterTypeAddedAll,
    CounterRemoved,
    CounterRemovedOnce,

    // Permanents
    /// CR 701.21: Triggers when a permanent is sacrificed.
    Sacrificed,
    SacrificedOnce,
    /// CR 701.8: Triggers when a permanent is destroyed.
    Destroyed,
    /// CR 701.26: Triggers when a permanent becomes tapped.
    Taps,
    /// CR 106.12a: Triggers when a permanent is tapped for mana.
    TapsForMana,
    TapAll,
    /// CR 701.26: Triggers when a permanent becomes untapped.
    Untaps,
    UntapAll,

    // Targeting — CR 115 (Targets)
    /// CR 603.2e: "Becomes the target" trigger — fires when a spell/ability targets an object.
    BecomesTarget,
    BecomesTargetOnce,

    // Cards
    /// CR 121.1: Triggers when a player draws a card.
    Drawn,
    /// CR 701.9: Triggers when a player discards a card.
    Discarded,
    DiscardedAll,
    /// CR 701.17: Triggers when cards are milled (put from library into graveyard).
    Milled,
    MilledOnce,
    MilledAll,
    Exiled,
    Revealed,
    /// CR 701.24: Triggers when a library is shuffled.
    Shuffled,

    // Life — CR 119 (Life)
    /// CR 119.3: Triggers when a player gains life.
    LifeGained,
    /// CR 119.3: Triggers when a player loses life.
    LifeLost,
    LifeLostAll,
    /// CR 119.3: Triggers when a player gains or loses life.
    LifeChanged,
    PayLife,
    /// CR 702.24: Cumulative upkeep trigger.
    PayCumulativeUpkeep,
    /// CR 702.30: Echo trigger.
    PayEcho,

    // Tokens — CR 111 (Tokens)
    /// CR 111.1: Triggers when a token is created.
    TokenCreated,
    TokenCreatedOnce,

    // Face / transform
    /// CR 702.37e: Triggers when a face-down permanent is turned face up (morph/manifest/cloak).
    TurnFaceUp,
    /// CR 701.27: Triggers when a permanent transforms.
    Transformed,

    // Phase / turn — CR 603.2b: "at the beginning of" phase/step triggers.
    /// CR 603.2b: "At the beginning of [phase/step]" — triggers at phase start.
    Phase,
    /// CR 702.26: Triggers when a phased-out permanent phases in.
    PhaseIn,
    /// CR 702.26: Triggers when a permanent phases out.
    PhaseOut,
    PhaseOutAll,
    /// CR 603.2b: "At the beginning of [a player's] turn" trigger.
    TurnBegin,
    NewGame,

    // Monarch / initiative
    /// CR 725: Triggers when a player becomes the monarch.
    BecomeMonarch,
    /// CR 726.2: Triggers when a player takes the initiative.
    TakesInitiative,

    // Game state
    /// CR 104.3a: Triggers when a player loses the game.
    LosesGame,

    // Triggered mechanics
    /// CR 702.72: Champion trigger.
    Championed,
    /// CR 701.43: Triggers when a creature is exerted.
    Exerted,
    /// CR 702.122: Triggers when a Vehicle becomes crewed.
    Crewed,
    /// CR 702.122: Actor-side crew trigger — fires when this permanent crews a Vehicle.
    Crews,
    /// CR 702.171b: Triggers when a creature becomes saddled.
    Saddled,
    /// CR 702.171c: Actor-side saddle trigger — fires when this permanent saddles a Mount.
    /// Reserved — no cards today print this without the compound form.
    Saddles,
    /// CR 702.122 + CR 702.171c: Compound actor-side trigger — fires on either
    /// saddling a Mount OR crewing a Vehicle.
    SaddlesOrCrews,
    /// CR 702.29: Triggers when a card is cycled.
    Cycled,
    /// CR 702.29d: Triggers when a card is cycled or discarded.
    /// Fires on either event but only once per cycling action.
    CycledOrDiscarded,
    /// CR 702.49a: Triggers when a player activates a ninjutsu-family ability.
    NinjutsuActivated,
    /// CR 702.107a + CR 702.142b + CR 702.177a: Triggers when a player activates a keyword
    /// ability tagged by `AbilityTag`. Parameterized to avoid per-keyword sibling proliferation:
    /// `AbilityTag::Boast`, `AbilityTag::Exhaust`, `AbilityTag::Outlast` are the current values.
    KeywordAbilityActivated(AbilityTag),
    /// CR 602.2b + CR 605.3: Triggers when any activated ability is activated —
    /// stack-using and mana abilities alike (activating a mana ability follows
    /// CR 602.2; Elrond, Moon-Reader's ruling). Listens to
    /// `GameEvent::AbilityActivated`; the "that isn't a mana ability" qualifier
    /// (Burning-Tree Shaman, Flamescroll Celebrant) is
    /// `TriggerCondition::ActivatedAbilityIsNonMana`, checked against the
    /// event's `kind`. Player scope (`a player` / `an opponent` / `you`) lives on
    /// `valid_target` (`TargetFilter`); the activated source's filter ("an
    /// ability of an artifact they control") lives on `valid_card`.
    AbilityActivated,
    /// CR 606.2 + CR 603.2: Triggers when a player activates a loyalty ability
    /// (a planeswalker activated ability paid with loyalty counters). Listens to
    /// `GameEvent::AbilityActivated` with `kind == ActivatedAbilityKind::Loyalty`.
    /// The activated planeswalker is filtered via `valid_card` ("a Chandra
    /// planeswalker", "enchanted planeswalker"); player scope via `valid_target`.
    LoyaltyAbilityActivated,
    /// CR 702.100a: Evolve keyword trigger — when a creature enters with greater power/toughness.
    Evolve,
    /// CR 702.100b: Triggers when a creature evolves.
    Evolved,
    /// Un-card Gotcha (no CR entry): fires on the source when its controller calls
    /// "Gotcha!" — the "When you do" reflexive trigger. The watched condition lives
    /// in `TriggerDefinition::gotcha_condition`.
    GotchaSaid,
    /// Un-card touch (no CR entry): fires when a player touches an object —
    /// "Whenever a player's skin or fingernail touches this creature" (Vile Bile).
    /// The touched object is matched by `valid_card`, the touching player by
    /// `valid_target`; the player is the event's triggering player ("that player").
    Touched,
    /// CR 701.44b: Triggers when a permanent explores. `revealed` narrows the
    /// trigger to the CR 701.44a branch the revealed card took ("explores a land
    /// card" / "explores a nonland card"); `None` is any explore, including one
    /// that revealed nothing.
    Explored {
        #[serde(default)]
        revealed: Option<ExploredCard>,
    },
    /// CR 702.110: Exploit trigger — when a creature exploits another creature.
    Exploited,
    /// CR 702.154: Triggers when a creature becomes enlisted.
    Enlisted,

    // Mana
    /// CR 106.4: Triggers when mana is added to a player's mana pool.
    ManaAdded,
    /// CR 605.1b: Triggers once when a qualifying activated mana ability
    /// resolves and produces mana, including non-tap mana abilities.
    ManaAbilityProduced,
    ManaExpend,

    // Land
    /// CR 305.1 + CR 505.6b: Triggers when a land is played.
    LandPlayed,
    /// CR 601.1a + CR 701.18b: "Whenever you play a card" — playing a card means
    /// playing it as a land OR casting it as a spell, so this fires on both events.
    PlayCard,

    // Equipment / aura — CR 701.3 (Attach)
    /// CR 701.3: Triggers when an Aura, Equipment, or Fortification becomes attached.
    Attached,
    /// CR 701.3: Triggers when an Equipment or Aura becomes unattached.
    Unattach,

    // Adapt / amass / learn / venture
    /// CR 701.46: Triggers when a creature adapts.
    Adapt,
    /// CR 701.50f: Triggers when a permanent connives (after the connive process
    /// completes).
    Connives,
    /// CR 702.143: Triggers when a card is foretold.
    Foretell,
    /// CR 701.16: Triggers when a player investigates.
    Investigated,

    // Dungeon
    DungeonCompleted,
    RoomEntered,

    // Planar
    PlanarDice,
    /// CR 701.31 + CR 701.31d + CR 901.11: planeswalk trigger, parameterized by
    /// which endpoint of the `GameEvent::Planeswalked` event the trigger's source
    /// must bind to. `role: From` = walked away from the source plane, `role: To`
    /// = walked to (encounter) the source plane, `role: Any` = source-independent
    /// "whenever a player planeswalks" (e.g. The Doctor's Childhood Barn's delayed
    /// phase-in). All three share the same event and player-validity check; only
    /// the endpoint binding differs.
    Planeswalked {
        role: PlaneswalkRole,
    },
    ChaosEnsues,

    // Dice / coin
    RolledDie,
    RolledDieOnce,
    FlippedCoin,
    Clashed,

    // Day/night — CR 731 (Day and Night)
    /// CR 731.1 + CR 731.1a: Triggers when it becomes day or night.
    DayTimeChanges,

    // Class
    ClassLevelGained,

    // Copy
    Copied,
    ConjureAll,

    // Vote
    Vote,

    // Renown / monstrous
    /// CR 702.112: Triggers when a creature becomes renowned.
    BecomeRenowned,
    /// CR 702.99: Triggers when a creature becomes monstrous.
    BecomeMonstrous,

    // Prowl / misc mechanics
    /// CR 701.34: Triggers when a player proliferates.
    Proliferate,
    RingTemptsYou,

    // Surveil / scry
    /// CR 701.25: Triggers when a player surveils.
    Surveil,
    /// CR 701.22: Triggers when a player scries.
    Scry,
    /// General typed player-action trigger for joined action lists.
    PlayerPerformedAction,

    // Combat events
    /// CR 701.14: Triggers when creatures fight.
    Fight,
    FightOnce,

    // New mechanics (recent sets)
    Abandoned,
    CaseSolved,
    ClaimPrize,
    CollectEvidence,
    CommitCrime,
    CrankContraption,
    Devoured,
    Discover,
    Forage,
    FullyUnlock,
    GiveGift,
    ManifestDread,
    Mentored,
    Mutates,
    SearchedLibrary,
    SeekAll,
    SetInMotion,
    /// CR 904.9: "As you set this scheme in motion" (Bow to My Command) — a
    /// choice made inside the turn-based action, not a triggered ability
    /// (CR 603.1). The matcher dispatch returns `None` and the index skips
    /// it; the post-action scan resolves it via
    /// `archenemy::resolve_pending_as_set_in_motion_choices` before its
    /// "when" triggers collect, so no player receives priority first and
    /// nothing can counter it.
    AsSetInMotion,
    Specializes,
    Stationed,
    Trains,
    UnlockDoor,
    VisitAttraction,
    BecomesCrewed,
    BecomesPlotted,
    BecomesSaddled,
    Immediate,
    /// CR 603.1: "Always" — a special trigger mode representing a continuous trigger condition.
    Always,

    // Compound triggers
    /// "Whenever ~ enters or attacks" — fires on both ETB (CR 603.6a) and attack (CR 508.3a) events.
    EntersOrAttacks,
    /// "Whenever ~ attacks or blocks" — fires on both attack (CR 508.3a) and block (CR 509.1h) events.
    AttacksOrBlocks,
    /// CR 509.1h + CR 509.3d: "~ blocks or becomes blocked" — fires on either the
    /// blocker-declaration event or the becomes-blocked event, with per-firing
    /// blocker/attacker disambiguation available to the effect body.
    BlocksOrBecomesBlocked,
    /// CR 702.55c: "~ enters or the creature it haunts dies" — parsed as one compound
    /// trigger; the ETB half fires on the battlefield and synthesis clones the effect into
    /// a `HauntedCreatureDies` trigger in exile for the haunted-dies half.
    EntersOrHauntedCreatureDies,

    /// CR 603.8: State trigger — fires when a game-state condition becomes true, rather than
    /// in response to an event. Checked whenever a player would receive priority.
    /// The engine tracks whether the trigger is already on the stack to prevent re-triggering
    /// until the ability has resolved, been countered, or otherwise left the stack.
    StateCondition,

    // Elemental bending
    Airbend,
    Earthbend,
    Firebend,
    Waterbend,
    ElementalBend,

    /// CR 702.55c: Haunt payoff — "When the creature this card haunts dies, …".
    /// A dynamic, per-card trigger that fires while the card is in the exile zone
    /// (`trigger_zones = [Exile]`): it matches a creature's death only when that
    /// creature is the one the source card haunts, resolved through the
    /// `ExileLinkKind::Haunt` link. Matched by
    /// `game::haunt::match_haunted_creature_dies`.
    HauntedCreatureDies,

    /// CR 714.2e: a meta-trigger on another permanent's FINAL chapter ability —
    /// "whenever the final chapter ability of a Saga you control resolves"
    /// (Narci, Fable Singer; Tom Bombadil) / "… triggers" (Historian's Boon).
    /// CR 714.2e defines a Saga's final chapter ability as the chapter ability
    /// whose chapter symbol carries its final chapter number (CR 714.2d).
    ///
    /// `lifecycle` is the one axis the printed class actually varies over. It is
    /// deliberately NOT parameterized on *which* chapter ability is observed:
    /// all three printed cards say "the final chapter ability", and an
    /// unqualified "a chapter ability" observer could not be modeled correctly
    /// here anyway. CR 714.2b makes each chapter symbol its own triggered
    /// ability, so one lore-counter addition that crosses several chapter
    /// numbers triggers that many chapter abilities — an observer of all of them
    /// must fire once per crossed ability, which an event-keyed matcher reading
    /// a single `CounterAdded` cannot express. Adding that scope needs an
    /// occurrence-level chapter event first, not a wider enum.
    ///
    /// The Saga itself is constrained by the trigger's ordinary `valid_card`
    /// filter ("a Saga you control"), so no Saga-specific filter axis is needed
    /// here.
    FinalSagaChapterAbility {
        lifecycle: AbilityLifecyclePoint,
    },

    /// Fallback for unrecognized trigger mode strings.
    Unknown(String),
}

/// CR 603.3b: the part of the two-part placement process a triggered ability
/// is put on the stack in. Declaration order is placement order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TriggerPlacementPart {
    /// CR 603.3b: a trigger condition that isn't another ability triggering.
    Ordinary,
    /// CR 603.3b: a trigger condition that is another ability triggering.
    ObservesAbilityTriggering,
}

impl TriggerMode {
    /// CR 603.3b: which part of the placement process an ability with this
    /// trigger condition is put on the stack in.
    pub fn placement_part(&self) -> TriggerPlacementPart {
        match self {
            // CR 603.3b: another ability triggering (Historian's Boon's final chapter ability "triggers", CR 714.2e).
            TriggerMode::AbilityTriggered { .. }
            | TriggerMode::FinalSagaChapterAbility {
                lifecycle: AbilityLifecyclePoint::Triggered,
            } => TriggerPlacementPart::ObservesAbilityTriggering,
            // CR 603.3b: an ability resolving is not an ability triggering.
            TriggerMode::FinalSagaChapterAbility {
                lifecycle: AbilityLifecyclePoint::Resolved,
            }
            | TriggerMode::ChangesZone
            | TriggerMode::ChangesZoneAll
            | TriggerMode::ChangesController { .. }
            | TriggerMode::LeavesBattlefield
            | TriggerMode::DamageDone
            | TriggerMode::DamageDoneOnce
            | TriggerMode::DamageAll
            | TriggerMode::DamageDealtOnce
            | TriggerMode::DamageDoneOnceByController
            | TriggerMode::DamageReceived
            | TriggerMode::DamagePreventedOnce
            | TriggerMode::ExcessDamage
            | TriggerMode::ExcessDamageAll
            | TriggerMode::SpellCast
            | TriggerMode::SpellCopy
            | TriggerMode::SpellCastOrCopy
            | TriggerMode::AbilityCast
            | TriggerMode::AbilityResolves
            | TriggerMode::SpellAbilityCast
            | TriggerMode::SpellAbilityCopy
            | TriggerMode::Countered
            | TriggerMode::Attacks
            | TriggerMode::AttackersDeclared
            | TriggerMode::YouAttack
            | TriggerMode::YouAttackUnblocked
            | TriggerMode::AttackersDeclaredOneTarget
            | TriggerMode::AttackerBlocked
            | TriggerMode::AttackerBlockedOnce
            | TriggerMode::AttackerBlockedByCreature
            | TriggerMode::AttackerUnblocked
            | TriggerMode::AttackerUnblockedOnce
            | TriggerMode::Blocks
            | TriggerMode::BlockersDeclared
            | TriggerMode::BecomesBlocked
            | TriggerMode::CounterAdded
            | TriggerMode::CounterAddedOnce
            | TriggerMode::CounterAddedAll
            | TriggerMode::CounterPlayerAddedAll
            | TriggerMode::CounterTypeAddedAll
            | TriggerMode::CounterRemoved
            | TriggerMode::CounterRemovedOnce
            | TriggerMode::Sacrificed
            | TriggerMode::SacrificedOnce
            | TriggerMode::Destroyed
            | TriggerMode::Taps
            | TriggerMode::TapsForMana
            | TriggerMode::TapAll
            | TriggerMode::Untaps
            | TriggerMode::UntapAll
            | TriggerMode::BecomesTarget
            | TriggerMode::BecomesTargetOnce
            | TriggerMode::Drawn
            | TriggerMode::Discarded
            | TriggerMode::DiscardedAll
            | TriggerMode::Milled
            | TriggerMode::MilledOnce
            | TriggerMode::MilledAll
            | TriggerMode::Exiled
            | TriggerMode::Revealed
            | TriggerMode::Shuffled
            | TriggerMode::LifeGained
            | TriggerMode::LifeLost
            | TriggerMode::LifeLostAll
            | TriggerMode::LifeChanged
            | TriggerMode::PayLife
            | TriggerMode::PayCumulativeUpkeep
            | TriggerMode::PayEcho
            | TriggerMode::TokenCreated
            | TriggerMode::TokenCreatedOnce
            | TriggerMode::TurnFaceUp
            | TriggerMode::Transformed
            | TriggerMode::Phase
            | TriggerMode::PhaseIn
            | TriggerMode::PhaseOut
            | TriggerMode::PhaseOutAll
            | TriggerMode::TurnBegin
            | TriggerMode::NewGame
            | TriggerMode::BecomeMonarch
            | TriggerMode::TakesInitiative
            | TriggerMode::LosesGame
            | TriggerMode::Championed
            | TriggerMode::Exerted
            | TriggerMode::Crewed
            | TriggerMode::Crews
            | TriggerMode::Saddled
            | TriggerMode::Saddles
            | TriggerMode::SaddlesOrCrews
            | TriggerMode::Cycled
            | TriggerMode::CycledOrDiscarded
            | TriggerMode::NinjutsuActivated
            | TriggerMode::KeywordAbilityActivated(..)
            | TriggerMode::AbilityActivated
            | TriggerMode::LoyaltyAbilityActivated
            | TriggerMode::Evolve
            | TriggerMode::Evolved
            | TriggerMode::GotchaSaid
            | TriggerMode::Touched
            | TriggerMode::Explored { .. }
            | TriggerMode::Exploited
            | TriggerMode::Enlisted
            | TriggerMode::ManaAdded
            | TriggerMode::ManaAbilityProduced
            | TriggerMode::ManaExpend
            | TriggerMode::LandPlayed
            | TriggerMode::PlayCard
            | TriggerMode::Attached
            | TriggerMode::Unattach
            | TriggerMode::Adapt
            | TriggerMode::Connives
            | TriggerMode::Foretell
            | TriggerMode::Investigated
            | TriggerMode::DungeonCompleted
            | TriggerMode::RoomEntered
            | TriggerMode::PlanarDice
            | TriggerMode::Planeswalked { .. }
            | TriggerMode::ChaosEnsues
            | TriggerMode::RolledDie
            | TriggerMode::RolledDieOnce
            | TriggerMode::FlippedCoin
            | TriggerMode::Clashed
            | TriggerMode::DayTimeChanges
            | TriggerMode::ClassLevelGained
            | TriggerMode::Copied
            | TriggerMode::ConjureAll
            | TriggerMode::Vote
            | TriggerMode::BecomeRenowned
            | TriggerMode::BecomeMonstrous
            | TriggerMode::Proliferate
            | TriggerMode::RingTemptsYou
            | TriggerMode::Surveil
            | TriggerMode::Scry
            | TriggerMode::PlayerPerformedAction
            | TriggerMode::Fight
            | TriggerMode::FightOnce
            | TriggerMode::Abandoned
            | TriggerMode::CaseSolved
            | TriggerMode::ClaimPrize
            | TriggerMode::CollectEvidence
            | TriggerMode::CommitCrime
            | TriggerMode::CrankContraption
            | TriggerMode::Devoured
            | TriggerMode::Discover
            | TriggerMode::Forage
            | TriggerMode::FullyUnlock
            | TriggerMode::GiveGift
            | TriggerMode::ManifestDread
            | TriggerMode::Mentored
            | TriggerMode::Mutates
            | TriggerMode::SearchedLibrary
            | TriggerMode::SeekAll
            | TriggerMode::SetInMotion
            | TriggerMode::AsSetInMotion
            | TriggerMode::Specializes
            | TriggerMode::Stationed
            | TriggerMode::Trains
            | TriggerMode::UnlockDoor
            | TriggerMode::VisitAttraction
            | TriggerMode::BecomesCrewed
            | TriggerMode::BecomesPlotted
            | TriggerMode::BecomesSaddled
            | TriggerMode::Immediate
            | TriggerMode::Always
            | TriggerMode::EntersOrAttacks
            | TriggerMode::AttacksOrBlocks
            | TriggerMode::BlocksOrBecomesBlocked
            | TriggerMode::EntersOrHauntedCreatureDies
            | TriggerMode::StateCondition
            | TriggerMode::Airbend
            | TriggerMode::Earthbend
            | TriggerMode::Firebend
            | TriggerMode::Waterbend
            | TriggerMode::ElementalBend
            | TriggerMode::HauntedCreatureDies
            | TriggerMode::Unknown(..) => TriggerPlacementPart::Ordinary,
        }
    }
}

impl Serialize for TriggerMode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        TriggerMode::serialize(self, serializer)
    }
}

/// Non-buffering visitor behind `TriggerMode`'s normalizing `Deserialize`.
/// Routes every current-shape payload to the derived implementation and maps the
/// legacy unit tags (`"ChangesController"`, `"Explored"`) onto their only
/// historical meanings.
/// Uses `deserialize_any`, so it needs a self-describing format (serde_json,
/// serde-wasm-bindgen — the only ones in use); bincode / postcard cannot decode
/// a `TriggerMode`.
struct TriggerModeVisitor;

impl<'de> serde::de::Visitor<'de> for TriggerModeVisitor {
    type Value = TriggerMode;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a TriggerMode (variant name string or externally tagged map)")
    }

    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<TriggerMode, E> {
        use serde::de::IntoDeserializer;
        match v {
            // CR 603.10d: before the `side` axis existed, the unit
            // `ChangesController` mode was only ever "When you lose control of ~".
            "ChangesController" => Ok(TriggerMode::ChangesController {
                side: ControlChangeSide::Loses,
            }),
            // CR 701.44b: before the `revealed` axis existed, the unit `Explored`
            // mode was only ever an unqualified "whenever ~ explores".
            "Explored" => Ok(TriggerMode::Explored { revealed: None }),
            other => TriggerMode::deserialize(IntoDeserializer::<E>::into_deserializer(other)),
        }
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<TriggerMode, A::Error> {
        TriggerMode::deserialize(serde::de::value::MapAccessDeserializer::new(map))
    }
}

impl<'de> Deserialize<'de> for TriggerMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(TriggerModeVisitor)
    }
}

impl FromStr for TriggerMode {
    type Err = Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // Case-sensitive match on Forge trigger mode strings
        let mode = match s {
            "Abandoned" => TriggerMode::Abandoned,
            "AbilityActivated" => TriggerMode::AbilityActivated,
            "AbilityCast" => TriggerMode::AbilityCast,
            "AbilityResolves" => TriggerMode::AbilityResolves,
            "Adapt" => TriggerMode::Adapt,
            "Airbend" => TriggerMode::Airbend,
            "Always" => TriggerMode::Always,
            "Attached" => TriggerMode::Attached,
            "AttackerBlocked" => TriggerMode::AttackerBlocked,
            "AttackerBlockedOnce" => TriggerMode::AttackerBlockedOnce,
            "AttackerBlockedByCreature" => TriggerMode::AttackerBlockedByCreature,
            "AttackersDeclared" => TriggerMode::AttackersDeclared,
            "AttackersDeclaredOneTarget" => TriggerMode::AttackersDeclaredOneTarget,
            "AttackerUnblocked" => TriggerMode::AttackerUnblocked,
            "AttackerUnblockedOnce" => TriggerMode::AttackerUnblockedOnce,
            "Attacks" => TriggerMode::Attacks,
            "BecomeMonarch" => TriggerMode::BecomeMonarch,
            "BecomeMonstrous" => TriggerMode::BecomeMonstrous,
            "BecomeRenowned" => TriggerMode::BecomeRenowned,
            "BecomesCrewed" => TriggerMode::BecomesCrewed,
            "BecomesPlotted" => TriggerMode::BecomesPlotted,
            "BecomesSaddled" => TriggerMode::BecomesSaddled,
            "BecomesBlocked" => TriggerMode::BecomesBlocked,
            "BecomesTarget" => TriggerMode::BecomesTarget,
            "BecomesTargetOnce" => TriggerMode::BecomesTargetOnce,
            "BlockersDeclared" => TriggerMode::BlockersDeclared,
            "Blocks" => TriggerMode::Blocks,
            "BlocksOrBecomesBlocked" => TriggerMode::BlocksOrBecomesBlocked,
            "CaseSolved" => TriggerMode::CaseSolved,
            "Championed" => TriggerMode::Championed,
            // Decodes the legacy source-level variant name (it always meant "when
            // you lose control", see the `Deserialize` shim) so the enum stays
            // enumerable. NOT a Forge direction mapping: Forge imports go through
            // `translate_trigger_mode`, which fails closed on this string.
            "ChangesController" => TriggerMode::ChangesController {
                side: ControlChangeSide::Loses,
            },
            "ChangesZone" => TriggerMode::ChangesZone,
            "ChangesZoneAll" => TriggerMode::ChangesZoneAll,
            "ChaosEnsues" => TriggerMode::ChaosEnsues,
            "ClaimPrize" => TriggerMode::ClaimPrize,
            "Clashed" => TriggerMode::Clashed,
            "ClassLevelGained" => TriggerMode::ClassLevelGained,
            "CommitCrime" => TriggerMode::CommitCrime,
            "ConjureAll" => TriggerMode::ConjureAll,
            "Connives" => TriggerMode::Connives,
            "CollectEvidence" => TriggerMode::CollectEvidence,
            "CounterAdded" => TriggerMode::CounterAdded,
            "CounterAddedOnce" => TriggerMode::CounterAddedOnce,
            "CounterPlayerAddedAll" => TriggerMode::CounterPlayerAddedAll,
            "CounterTypeAddedAll" => TriggerMode::CounterTypeAddedAll,
            "CounterAddedAll" => TriggerMode::CounterAddedAll,
            "Countered" => TriggerMode::Countered,
            "CounterRemoved" => TriggerMode::CounterRemoved,
            "CounterRemovedOnce" => TriggerMode::CounterRemovedOnce,
            "CrankContraption" => TriggerMode::CrankContraption,
            "Crewed" => TriggerMode::Crewed,
            "Crews" => TriggerMode::Crews,
            "Cycled" => TriggerMode::Cycled,
            "CycledOrDiscarded" => TriggerMode::CycledOrDiscarded,
            "DamageAll" => TriggerMode::DamageAll,
            "DamageDealtOnce" => TriggerMode::DamageDealtOnce,
            "DamageDone" => TriggerMode::DamageDone,
            "DamageDoneOnce" => TriggerMode::DamageDoneOnce,
            "DamageDoneOnceByController" => TriggerMode::DamageDoneOnceByController,
            "DamageReceived" => TriggerMode::DamageReceived,
            "DamagePreventedOnce" => TriggerMode::DamagePreventedOnce,
            "DayTimeChanges" => TriggerMode::DayTimeChanges,
            "Destroyed" => TriggerMode::Destroyed,
            "Devoured" => TriggerMode::Devoured,
            "Discarded" => TriggerMode::Discarded,
            "DiscardedAll" => TriggerMode::DiscardedAll,
            "Discover" => TriggerMode::Discover,
            "Drawn" => TriggerMode::Drawn,
            "DungeonCompleted" => TriggerMode::DungeonCompleted,
            "Earthbend" => TriggerMode::Earthbend,
            "ElementalBend" => TriggerMode::ElementalBend,
            "Enlisted" => TriggerMode::Enlisted,
            "AttacksOrBlocks" => TriggerMode::AttacksOrBlocks,
            "EntersOrAttacks" => TriggerMode::EntersOrAttacks,
            "EntersOrHauntedCreatureDies" => TriggerMode::EntersOrHauntedCreatureDies,
            "Evolve" => TriggerMode::Evolve,
            "Evolved" => TriggerMode::Evolved,
            "GotchaSaid" => TriggerMode::GotchaSaid,
            "Touched" => TriggerMode::Touched,
            "ExcessDamage" => TriggerMode::ExcessDamage,
            "ExcessDamageAll" => TriggerMode::ExcessDamageAll,
            "Exerted" => TriggerMode::Exerted,
            "Exiled" => TriggerMode::Exiled,
            "Exploited" => TriggerMode::Exploited,
            "Explores" => TriggerMode::Explored { revealed: None },
            "Fight" => TriggerMode::Fight,
            "FightOnce" => TriggerMode::FightOnce,
            "Firebend" => TriggerMode::Firebend,
            "FlippedCoin" => TriggerMode::FlippedCoin,
            "Forage" => TriggerMode::Forage,
            "Foretell" => TriggerMode::Foretell,
            "FullyUnlock" => TriggerMode::FullyUnlock,
            "GiveGift" => TriggerMode::GiveGift,
            "Immediate" => TriggerMode::Immediate,
            "Investigated" => TriggerMode::Investigated,
            "LandPlayed" => TriggerMode::LandPlayed,
            "PlayCard" => TriggerMode::PlayCard,
            "LeavesBattlefield" => TriggerMode::LeavesBattlefield,
            "LoyaltyAbilityActivated" => TriggerMode::LoyaltyAbilityActivated,
            "LifeChanged" => TriggerMode::LifeChanged,
            "LifeGained" => TriggerMode::LifeGained,
            "LifeLost" => TriggerMode::LifeLost,
            "LifeLostAll" => TriggerMode::LifeLostAll,
            "LosesGame" => TriggerMode::LosesGame,
            "ManaAdded" => TriggerMode::ManaAdded,
            "ManaAbilityProduced" => TriggerMode::ManaAbilityProduced,
            "ManaExpend" => TriggerMode::ManaExpend,
            "ManifestDread" => TriggerMode::ManifestDread,
            "Mentored" => TriggerMode::Mentored,
            "Milled" => TriggerMode::Milled,
            "MilledOnce" => TriggerMode::MilledOnce,
            "MilledAll" => TriggerMode::MilledAll,
            "Mutates" => TriggerMode::Mutates,
            "NewGame" => TriggerMode::NewGame,
            "NinjutsuActivated" => TriggerMode::NinjutsuActivated,
            "BoastAbilityActivated" => TriggerMode::KeywordAbilityActivated(AbilityTag::Boast),
            "ExhaustAbilityActivated" => TriggerMode::KeywordAbilityActivated(AbilityTag::Exhaust),
            "OutlastAbilityActivated" => TriggerMode::KeywordAbilityActivated(AbilityTag::Outlast),
            "PayCumulativeUpkeep" => TriggerMode::PayCumulativeUpkeep,
            "PayEcho" => TriggerMode::PayEcho,
            "PayLife" => TriggerMode::PayLife,
            "Phase" => TriggerMode::Phase,
            "PhaseIn" => TriggerMode::PhaseIn,
            "PhaseOut" => TriggerMode::PhaseOut,
            "PhaseOutAll" => TriggerMode::PhaseOutAll,
            "PlanarDice" => TriggerMode::PlanarDice,
            "PlaneswalkedFrom" => TriggerMode::Planeswalked {
                role: PlaneswalkRole::From,
            },
            "PlaneswalkedTo" => TriggerMode::Planeswalked {
                role: PlaneswalkRole::To,
            },
            "PlayerPlaneswalked" => TriggerMode::Planeswalked {
                role: PlaneswalkRole::Any,
            },
            "Proliferate" => TriggerMode::Proliferate,
            "Revealed" => TriggerMode::Revealed,
            "RingTemptsYou" => TriggerMode::RingTemptsYou,
            "RolledDie" => TriggerMode::RolledDie,
            "RolledDieOnce" => TriggerMode::RolledDieOnce,
            "RoomEntered" => TriggerMode::RoomEntered,
            "Saddled" => TriggerMode::Saddled,
            "Saddles" => TriggerMode::Saddles,
            "SaddlesOrCrews" => TriggerMode::SaddlesOrCrews,
            "Sacrificed" => TriggerMode::Sacrificed,
            "SacrificedOnce" => TriggerMode::SacrificedOnce,
            "PlayerPerformedAction" => TriggerMode::PlayerPerformedAction,
            "Scry" => TriggerMode::Scry,
            "SearchedLibrary" => TriggerMode::SearchedLibrary,
            "SeekAll" => TriggerMode::SeekAll,
            "SetInMotion" => TriggerMode::SetInMotion,
            "AsSetInMotion" => TriggerMode::AsSetInMotion,
            "Shuffled" => TriggerMode::Shuffled,
            "Specializes" => TriggerMode::Specializes,
            "SpellAbilityCast" => TriggerMode::SpellAbilityCast,
            "SpellAbilityCopy" => TriggerMode::SpellAbilityCopy,
            "SpellCast" => TriggerMode::SpellCast,
            "SpellCastOrCopy" => TriggerMode::SpellCastOrCopy,
            "SpellCopy" => TriggerMode::SpellCopy,
            "StateCondition" => TriggerMode::StateCondition,
            "Stationed" => TriggerMode::Stationed,
            "Surveil" => TriggerMode::Surveil,
            "TakesInitiative" => TriggerMode::TakesInitiative,
            "TapAll" => TriggerMode::TapAll,
            "Taps" => TriggerMode::Taps,
            "TapsForMana" => TriggerMode::TapsForMana,
            "TokenCreated" => TriggerMode::TokenCreated,
            "TokenCreatedOnce" => TriggerMode::TokenCreatedOnce,
            "Trains" => TriggerMode::Trains,
            "Transformed" => TriggerMode::Transformed,
            "TurnBegin" => TriggerMode::TurnBegin,
            "TurnFaceUp" => TriggerMode::TurnFaceUp,
            "Unattach" => TriggerMode::Unattach,
            "UnlockDoor" => TriggerMode::UnlockDoor,
            "UntapAll" => TriggerMode::UntapAll,
            "Untaps" => TriggerMode::Untaps,
            "VisitAttraction" => TriggerMode::VisitAttraction,
            "Vote" => TriggerMode::Vote,
            "YouAttack" => TriggerMode::YouAttack,
            "YouAttackUnblocked" => TriggerMode::YouAttackUnblocked,
            "Waterbend" => TriggerMode::Waterbend,
            _ => TriggerMode::Unknown(s.to_string()),
        };
        Ok(mode)
    }
}

impl fmt::Display for TriggerMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TriggerMode::Unknown(s) => write!(f, "{s}"),
            other => {
                // Use Debug formatting but strip the enum prefix for known variants.
                // Known variants serialize as their name (e.g. ChangesZone -> "ChangesZone").
                write!(f, "{other:?}")
            }
        }
    }
}

/// CR 605.1b: whether a trigger mode observes a mana event — the mode half of
/// triggered-mana-ability classification. The current rule reads: "A triggered
/// ability is a mana ability if ... it triggers from the activation or
/// resolution of an activated mana ability (see rule 605.1a) or from mana
/// being added to a player's mana pool, ...".
///
/// Qualifying modes (each observes only mana events, proven by its matcher):
/// - `TapsForMana`: keyed off `TappedForMana` (CR 106.12a), emitted once per
///   {T}-cost mana-ability resolution that produces mana.
/// - `ManaAbilityProduced`: `ManaAbilityProduced` events only.
/// - `ManaAdded`: `ManaAdded` events only (parser-dormant: the matcher exists
///   but no parser producer emits the mode; included because it is
///   mana-exclusive).
///
/// Excluded with reasons:
/// - `AbilityActivated`: no mana-kind qualifier exists (only
///   `ActivatedAbilityIsNonMana`), and zero printed activation-triggers carry
///   a mana-adding untargeted body (55-card activation-trigger census; the
///   sole add-mana hit, Pygmy Hippo, is Attacks-mode). A future mana-kind
///   qualifier needs a new `TriggerCondition` + matcher axis, not a wider set.
/// - `ManaExpend`: spend-side, not production.
/// - `Taps`, `ChangesZone`, `SpellCast`, `Attacks`, and every other mode:
///   observe non-mana events.
/// - `Unknown`: fails closed (an unrecognized mode cannot prove it observes a
///   mana event).
///
/// Single authority: the trigger parser's mana-ability admission and the
/// `HasManaAbility` filter eval both call this, so the two cannot drift.
pub fn trigger_mode_observes_mana_event(mode: &TriggerMode) -> bool {
    matches!(
        mode,
        TriggerMode::TapsForMana | TriggerMode::ManaAdded | TriggerMode::ManaAbilityProduced
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CR 603.3b: a trigger condition that is another ability triggering is
    /// placed in the second part; every other condition, including an ability
    /// resolving, in the first.
    #[test]
    fn placement_part_separates_ability_triggering_conditions() {
        use crate::types::statics::TriggerCause;
        let second = [
            TriggerMode::AbilityTriggered {
                cause: TriggerCause::CreatureAttacking,
                source: CausedAbilitySource::CausingObject,
            },
            TriggerMode::AbilityTriggered {
                cause: TriggerCause::EntersBattlefield {
                    entrant_filter: crate::types::ability::TargetFilter::Typed(
                        crate::types::ability::TypedFilter::permanent(),
                    ),
                    entrant: crate::types::statics::CausingObject::Any,
                },
                source: CausedAbilitySource::CausingObject,
            },
            TriggerMode::AbilityTriggered {
                cause: TriggerCause::EntersBattlefield {
                    entrant_filter: crate::types::ability::TargetFilter::Typed(
                        crate::types::ability::TypedFilter::permanent(),
                    ),
                    entrant: crate::types::statics::CausingObject::Any,
                },
                source: CausedAbilitySource::Any,
            },
            TriggerMode::FinalSagaChapterAbility {
                lifecycle: AbilityLifecyclePoint::Triggered,
            },
        ];
        for mode in &second {
            assert_eq!(
                mode.placement_part(),
                TriggerPlacementPart::ObservesAbilityTriggering,
                "{mode:?}"
            );
        }
        let first = [
            TriggerMode::FinalSagaChapterAbility {
                lifecycle: AbilityLifecyclePoint::Resolved,
            },
            TriggerMode::Attacks,
            TriggerMode::ChangesZone,
            TriggerMode::CounterAdded,
            TriggerMode::BecomesTarget,
            TriggerMode::CommitCrime,
            TriggerMode::Unknown("x".to_string()),
        ];
        for mode in &first {
            assert_eq!(
                mode.placement_part(),
                TriggerPlacementPart::Ordinary,
                "{mode:?}"
            );
        }
        assert!(TriggerPlacementPart::Ordinary < TriggerPlacementPart::ObservesAbilityTriggering);
    }

    #[test]
    fn parse_known_trigger_modes() {
        assert_eq!(
            TriggerMode::from_str("ChangesZone").unwrap(),
            TriggerMode::ChangesZone
        );
        assert_eq!(
            TriggerMode::from_str("DamageDone").unwrap(),
            TriggerMode::DamageDone
        );
        assert_eq!(
            TriggerMode::from_str("SpellCast").unwrap(),
            TriggerMode::SpellCast
        );
        assert_eq!(
            TriggerMode::from_str("Attacks").unwrap(),
            TriggerMode::Attacks
        );
        assert_eq!(
            TriggerMode::from_str("Blocks").unwrap(),
            TriggerMode::Blocks
        );
        assert_eq!(
            TriggerMode::from_str("AttackerBlocked").unwrap(),
            TriggerMode::AttackerBlocked
        );
        assert_eq!(
            TriggerMode::from_str("LifeGained").unwrap(),
            TriggerMode::LifeGained
        );
        assert_eq!(
            TriggerMode::from_str("TokenCreated").unwrap(),
            TriggerMode::TokenCreated
        );
    }

    #[test]
    fn parse_unknown_trigger_mode() {
        assert_eq!(
            TriggerMode::from_str("NotARealTrigger").unwrap(),
            TriggerMode::Unknown("NotARealTrigger".to_string())
        );
    }

    #[test]
    fn loyalty_ability_activated_mode_string_round_trips() {
        // CR 606.2: the new mode must survive Display -> from_str without
        // degrading to `Unknown` (the from-string map has a `_ => Unknown`
        // fallback, so a missing arm would silently no-fire the trigger).
        let mode = TriggerMode::LoyaltyAbilityActivated;
        assert_eq!(mode.to_string(), "LoyaltyAbilityActivated");
        assert_eq!(
            TriggerMode::from_str(&mode.to_string()).unwrap(),
            TriggerMode::LoyaltyAbilityActivated
        );
        assert_eq!(
            TriggerMode::from_str("LoyaltyAbilityActivated").unwrap(),
            TriggerMode::LoyaltyAbilityActivated
        );
    }

    /// CR 701.31 / CR 701.31d / CR 901.11: the parameterized planeswalk mode must
    /// survive both the Forge-string `from_str` path and serde round-trips without
    /// degrading to `Unknown` (a missing arm would silently no-fire the trigger).
    /// The three legacy Forge strings each map onto a distinct `PlaneswalkRole`.
    #[test]
    fn planeswalked_roles_round_trip() {
        // Forge-string import path: each legacy string resolves to the right role.
        assert_eq!(
            TriggerMode::from_str("PlaneswalkedFrom").unwrap(),
            TriggerMode::Planeswalked {
                role: PlaneswalkRole::From
            }
        );
        assert_eq!(
            TriggerMode::from_str("PlaneswalkedTo").unwrap(),
            TriggerMode::Planeswalked {
                role: PlaneswalkRole::To
            }
        );
        assert_eq!(
            TriggerMode::from_str("PlayerPlaneswalked").unwrap(),
            TriggerMode::Planeswalked {
                role: PlaneswalkRole::Any
            }
        );

        // Serde is the card-data persistence path. Externally-tagged struct
        // variant → `{"Planeswalked":{"role":"..."}}`. Locking this format also
        // documents the on-disk shape used by the integration-card fixture.
        for (role, json) in [
            (PlaneswalkRole::From, r#"{"Planeswalked":{"role":"From"}}"#),
            (PlaneswalkRole::To, r#"{"Planeswalked":{"role":"To"}}"#),
            (PlaneswalkRole::Any, r#"{"Planeswalked":{"role":"Any"}}"#),
        ] {
            let mode = TriggerMode::Planeswalked { role };
            let serialized = serde_json::to_string(&mode).unwrap();
            assert_eq!(serialized, json);
            assert_eq!(
                serde_json::from_str::<TriggerMode>(json).unwrap(),
                mode,
                "serde round-trip must preserve the planeswalk role"
            );
        }
    }

    /// CR 603.2 + CR 603.10 / CR 603.10d: the side axis round-trips through
    /// serde in the struct-variant form, and the legacy unit tag written before
    /// the axis existed still decodes as its only historical meaning (lose
    /// control). The committed GameState dump and integration-card fixtures hold
    /// the legacy form, so removing the `Deserialize` shim fails their consumers.
    #[test]
    fn changes_controller_sides_round_trip_and_legacy_unit_decodes_as_loses() {
        for (side, json) in [
            (
                ControlChangeSide::Loses,
                r#"{"ChangesController":{"side":"Loses"}}"#,
            ),
            (
                ControlChangeSide::Gains,
                r#"{"ChangesController":{"side":"Gains"}}"#,
            ),
        ] {
            let mode = TriggerMode::ChangesController { side };
            assert_eq!(serde_json::to_string(&mode).unwrap(), json);
            assert_eq!(serde_json::from_str::<TriggerMode>(json).unwrap(), mode);
        }

        // Legacy unit form -> Loses (the shim under test).
        assert_eq!(
            serde_json::from_str::<TriggerMode>(r#""ChangesController""#).unwrap(),
            TriggerMode::ChangesController {
                side: ControlChangeSide::Loses
            }
        );
        // The legacy tag also decodes when nested in a trigger definition, the
        // shape the fixtures hold.
        let nested: Vec<TriggerMode> =
            serde_json::from_str(r#"["ChangesController",{"ChangesController":{"side":"Gains"}}]"#)
                .unwrap();
        assert_eq!(
            nested,
            vec![
                TriggerMode::ChangesController {
                    side: ControlChangeSide::Loses
                },
                TriggerMode::ChangesController {
                    side: ControlChangeSide::Gains
                },
            ]
        );
    }

    /// The normalizing `Deserialize` must leave every other mode shape intact:
    /// unit variants, `Unknown(String)`, struct variants, tuple variants.
    #[test]
    fn trigger_mode_deserialize_shim_preserves_other_shapes() {
        assert_eq!(
            serde_json::from_str::<TriggerMode>(r#""ChangesZone""#).unwrap(),
            TriggerMode::ChangesZone
        );
        assert_eq!(
            serde_json::from_str::<TriggerMode>(r#"{"Unknown":"X"}"#).unwrap(),
            TriggerMode::Unknown("X".to_string())
        );
        assert_eq!(
            serde_json::from_str::<TriggerMode>(r#"{"Planeswalked":{"role":"From"}}"#).unwrap(),
            TriggerMode::Planeswalked {
                role: PlaneswalkRole::From
            }
        );
        let boast = TriggerMode::KeywordAbilityActivated(AbilityTag::Boast);
        assert_eq!(
            serde_json::from_str::<TriggerMode>(&serde_json::to_string(&boast).unwrap()).unwrap(),
            boast
        );
        let saga = TriggerMode::FinalSagaChapterAbility {
            lifecycle: AbilityLifecyclePoint::Resolved,
        };
        assert_eq!(
            serde_json::from_str::<TriggerMode>(&serde_json::to_string(&saga).unwrap()).unwrap(),
            saga
        );
        let explored_land = TriggerMode::Explored {
            revealed: Some(ExploredCard::Land),
        };
        assert_eq!(
            serde_json::from_str::<TriggerMode>(&serde_json::to_string(&explored_land).unwrap())
                .unwrap(),
            explored_land
        );
        assert!(serde_json::from_str::<TriggerMode>(r#""NotAMode""#).is_err());
    }

    /// CR 701.44a + CR 701.44b: every `revealed` qualifier round-trips through
    /// serde in the struct-variant form; the legacy unit tag written before the
    /// qualifier existed, and a map with the field omitted, both decode as the
    /// unqualified explore. No committed fixture holds the legacy form any
    /// longer, so this test is the shim's guard for older card data and saves.
    #[test]
    fn explored_qualifiers_round_trip_and_legacy_unit_decodes_as_unqualified() {
        for (revealed, json) in [
            (None, r#"{"Explored":{"revealed":null}}"#),
            (
                Some(ExploredCard::Land),
                r#"{"Explored":{"revealed":"Land"}}"#,
            ),
            (
                Some(ExploredCard::Nonland),
                r#"{"Explored":{"revealed":"Nonland"}}"#,
            ),
        ] {
            let mode = TriggerMode::Explored { revealed };
            assert_eq!(serde_json::to_string(&mode).unwrap(), json);
            assert_eq!(serde_json::from_str::<TriggerMode>(json).unwrap(), mode);
        }

        // Legacy unit form -> unqualified (the shim under test).
        assert_eq!(
            serde_json::from_str::<TriggerMode>(r#""Explored""#).unwrap(),
            TriggerMode::Explored { revealed: None }
        );
        // The legacy tag also decodes when nested, the shape the fixtures hold.
        let nested: Vec<TriggerMode> =
            serde_json::from_str(r#"["Explored",{"Explored":{"revealed":"Nonland"}}]"#).unwrap();
        assert_eq!(
            nested,
            vec![
                TriggerMode::Explored { revealed: None },
                TriggerMode::Explored {
                    revealed: Some(ExploredCard::Nonland)
                },
            ]
        );
        // `#[serde(default)]`: an omitted qualifier is the unqualified explore.
        assert_eq!(
            serde_json::from_str::<TriggerMode>(r#"{"Explored":{}}"#).unwrap(),
            TriggerMode::Explored { revealed: None }
        );
    }

    /// The Forge mode string names only the unqualified explore.
    #[test]
    fn explores_from_str_is_unqualified() {
        assert_eq!(
            TriggerMode::from_str("Explores").unwrap(),
            TriggerMode::Explored { revealed: None }
        );
    }

    /// The legacy source-level variant name decodes to its only historical
    /// meaning (lose control) so the enum stays enumerable; Forge imports do not
    /// use this path (`translate_trigger_mode` fails closed).
    #[test]
    fn changes_controller_from_str_is_loses() {
        assert_eq!(
            TriggerMode::from_str("ChangesController").unwrap(),
            TriggerMode::ChangesController {
                side: ControlChangeSide::Loses
            }
        );
    }

    /// CR 603.10d (Loses -> pre-change controller) / CR 603.10 + CR 603.3a
    /// (Gains -> post-change controller).
    #[test]
    fn control_change_side_participant_names_the_endpoint() {
        let (old, new) = (PlayerId(0), PlayerId(1));
        assert_eq!(ControlChangeSide::Loses.participant(old, new), old);
        assert_eq!(ControlChangeSide::Gains.participant(old, new), new);
    }

    #[test]
    fn trigger_mode_case_sensitive() {
        // Forge uses CamelCase -- lowercase should be Unknown
        assert_eq!(
            TriggerMode::from_str("changeszone").unwrap(),
            TriggerMode::Unknown("changeszone".to_string())
        );
    }

    #[test]
    fn trigger_mode_serialization_roundtrip() {
        let modes = vec![
            TriggerMode::ChangesZone,
            TriggerMode::DamageDone,
            TriggerMode::Unknown("Custom".to_string()),
        ];
        let json = serde_json::to_string(&modes).unwrap();
        let deserialized: Vec<TriggerMode> = serde_json::from_str(&json).unwrap();
        assert_eq!(modes, deserialized);
    }

    #[test]
    fn trigger_mode_hashable() {
        use std::collections::HashSet;
        let mut set = HashSet::new();
        set.insert(TriggerMode::ChangesZone);
        set.insert(TriggerMode::DamageDone);
        set.insert(TriggerMode::ChangesZone); // duplicate
        assert_eq!(set.len(), 2);
    }

    /// CR 603.2 + CR 603.3b: the three printed observer shapes (Firebender
    /// Ascension, Aboleth Spawn, Strict Proctor) survive a serde round trip
    /// through the normalizing `Deserialize`.
    #[test]
    fn ability_triggered_printed_shapes_round_trip() {
        use crate::types::statics::TriggerCause;
        let modes = vec![
            TriggerMode::AbilityTriggered {
                cause: TriggerCause::CreatureAttacking,
                source: CausedAbilitySource::CausingObject,
            },
            TriggerMode::AbilityTriggered {
                cause: TriggerCause::EntersBattlefield {
                    entrant_filter: crate::types::ability::TargetFilter::Typed(
                        crate::types::ability::TypedFilter::permanent(),
                    ),
                    entrant: crate::types::statics::CausingObject::Any,
                },
                source: CausedAbilitySource::CausingObject,
            },
            TriggerMode::AbilityTriggered {
                cause: TriggerCause::EntersBattlefield {
                    entrant_filter: crate::types::ability::TargetFilter::Typed(
                        crate::types::ability::TypedFilter::permanent(),
                    ),
                    entrant: crate::types::statics::CausingObject::Any,
                },
                source: CausedAbilitySource::Any,
            },
        ];
        let json = serde_json::to_string(&modes).unwrap();
        let decoded: Vec<TriggerMode> = serde_json::from_str(&json).unwrap();
        assert_eq!(modes, decoded);
    }

    /// The bare Forge string carries no cause or source, so it cannot name a
    /// D1 shape: it falls to `Unknown` instead of a parameterless observer.
    #[test]
    fn ability_triggered_forge_string_is_unknown() {
        assert_eq!(
            TriggerMode::from_str("AbilityTriggered").unwrap(),
            TriggerMode::Unknown("AbilityTriggered".to_string())
        );
    }

    #[test]
    fn trigger_mode_count_at_least_141() {
        let modes = [
            "Abandoned",
            "AbilityActivated",
            "AbilityCast",
            "AbilityResolves",
            "Adapt",
            "Airbend",
            "Always",
            "AsSetInMotion",
            "Attached",
            "AttackerBlocked",
            "AttackerBlockedOnce",
            "AttackerBlockedByCreature",
            "AttackersDeclared",
            "AttackersDeclaredOneTarget",
            "AttackerUnblocked",
            "AttackerUnblockedOnce",
            "Attacks",
            "AttacksOrBlocks",
            "BecomesBlocked",
            "BecomeMonarch",
            "BecomeMonstrous",
            "BecomeRenowned",
            "BecomesCrewed",
            "BecomesPlotted",
            "BecomesSaddled",
            "BecomesTarget",
            "BecomesTargetOnce",
            "BlockersDeclared",
            "Blocks",
            "BlocksOrBecomesBlocked",
            "CaseSolved",
            "Championed",
            "ChangesController",
            "ChangesZone",
            "ChangesZoneAll",
            "ChaosEnsues",
            "ClaimPrize",
            "Clashed",
            "ClassLevelGained",
            "CommitCrime",
            "ConjureAll",
            "Connives",
            "CollectEvidence",
            "CounterAdded",
            "CounterAddedOnce",
            "CounterPlayerAddedAll",
            "CounterTypeAddedAll",
            "CounterAddedAll",
            "Countered",
            "CounterRemoved",
            "CounterRemovedOnce",
            "CrankContraption",
            "Crewed",
            "Cycled",
            "CycledOrDiscarded",
            "DamageAll",
            "DamageDealtOnce",
            "DamageDone",
            "DamageDoneOnce",
            "DamageDoneOnceByController",
            "DamageReceived",
            "DamagePreventedOnce",
            "DayTimeChanges",
            "Destroyed",
            "Devoured",
            "Discarded",
            "DiscardedAll",
            "Discover",
            "Drawn",
            "DungeonCompleted",
            "Earthbend",
            "ElementalBend",
            "Enlisted",
            "EntersOrAttacks",
            "EntersOrHauntedCreatureDies",
            "Evolve",
            "Evolved",
            "GotchaSaid",
            "Touched",
            "ExcessDamage",
            "ExcessDamageAll",
            "Exerted",
            "Exiled",
            "Exploited",
            "Explores",
            "Fight",
            "FightOnce",
            "Firebend",
            "FlippedCoin",
            "Forage",
            "Foretell",
            "FullyUnlock",
            "GiveGift",
            "Immediate",
            "Investigated",
            "LandPlayed",
            "PlayCard",
            "LeavesBattlefield",
            "LifeChanged",
            "LifeGained",
            "LifeLost",
            "LifeLostAll",
            "LosesGame",
            "LoyaltyAbilityActivated",
            "ManaAdded",
            "ManaAbilityProduced",
            "ManaExpend",
            "ManifestDread",
            "Mentored",
            "Milled",
            "MilledOnce",
            "MilledAll",
            "Mutates",
            "NewGame",
            "NinjutsuActivated",
            "BoastAbilityActivated",
            "ExhaustAbilityActivated",
            "OutlastAbilityActivated",
            // These three deserialize into KeywordAbilityActivated(tag) — all are valid
            "PayCumulativeUpkeep",
            "PayEcho",
            "PayLife",
            "Phase",
            "PhaseIn",
            "PhaseOut",
            "PhaseOutAll",
            "PlanarDice",
            "PlaneswalkedFrom",
            "PlaneswalkedTo",
            "PlayerPlaneswalked",
            "Proliferate",
            "Revealed",
            "RingTemptsYou",
            "RolledDie",
            "RolledDieOnce",
            "RoomEntered",
            "Saddled",
            "Sacrificed",
            "SacrificedOnce",
            "PlayerPerformedAction",
            "Scry",
            "SearchedLibrary",
            "SeekAll",
            "SetInMotion",
            "Shuffled",
            "Specializes",
            "SpellAbilityCast",
            "SpellAbilityCopy",
            "SpellCast",
            "SpellCastOrCopy",
            "SpellCopy",
            "Stationed",
            "Surveil",
            "TakesInitiative",
            "TapAll",
            "Taps",
            "TapsForMana",
            "TokenCreated",
            "TokenCreatedOnce",
            "Trains",
            "Transformed",
            "TurnBegin",
            "TurnFaceUp",
            "Unattach",
            "UnlockDoor",
            "UntapAll",
            "Untaps",
            "VisitAttraction",
            "Vote",
            "Waterbend",
            "YouAttack",
            "YouAttackUnblocked",
        ];

        let mut known_count = 0;
        for mode in &modes {
            let parsed = TriggerMode::from_str(mode).unwrap();
            if !matches!(parsed, TriggerMode::Unknown(_)) {
                known_count += 1;
            }
        }
        assert!(
            known_count >= 147,
            "Expected 147+ known trigger modes, got {known_count}"
        );
    }

    /// CR 508.1c: the subtype axis round-trips through serde in the
    /// struct-variant form, and the legacy unit tag written before the axis
    /// existed still decodes as its only historical meaning (every
    /// planeswalker the protected player controls). Committed card-data and
    /// integration fixtures may hold the legacy form, so removing the
    /// `Deserialize` shim fails their consumers.
    #[test]
    fn planeswalker_subtype_round_trips_and_legacy_unit_decodes_as_unscoped() {
        for (subtype, json) in [
            (None, r#"{"Planeswalker":{"subtype":null}}"#),
            (
                Some("Jace".to_string()),
                r#"{"Planeswalker":{"subtype":"Jace"}}"#,
            ),
        ] {
            let filter = AttackTargetFilter::Planeswalker { subtype };
            assert_eq!(serde_json::to_string(&filter).unwrap(), json);
            assert_eq!(
                serde_json::from_str::<AttackTargetFilter>(json).unwrap(),
                filter
            );
        }

        // Legacy unit form -> unscoped (the shim under test).
        assert_eq!(
            serde_json::from_str::<AttackTargetFilter>(r#""Planeswalker""#).unwrap(),
            AttackTargetFilter::Planeswalker { subtype: None }
        );
        // The legacy tag also decodes when nested, the shape fixtures hold.
        let nested: Vec<AttackTargetFilter> = serde_json::from_str(
            r#"["Planeswalker",{"Planeswalker":{"subtype":"Jace"}},"Player"]"#,
        )
        .unwrap();
        assert_eq!(
            nested,
            vec![
                AttackTargetFilter::Planeswalker { subtype: None },
                AttackTargetFilter::Planeswalker {
                    subtype: Some("Jace".to_string())
                },
                AttackTargetFilter::Player,
            ]
        );
        // Unknown tags still fail: the shim maps exactly one legacy form.
        assert!(serde_json::from_str::<AttackTargetFilter>(r#""NotAFilter""#).is_err());
    }

    /// CR 605.1b: the mode half of triggered-mana-ability classification admits
    /// exactly the three mana-event modes. `ManaAdded` is parser-dormant (no
    /// producer) but mana-exclusive, so it is included; `Unknown` fails closed.
    #[test]
    fn mana_event_modes_are_exactly_the_observing_triple() {
        for mode in [
            TriggerMode::TapsForMana,
            TriggerMode::ManaAbilityProduced,
            TriggerMode::ManaAdded,
        ] {
            assert!(
                trigger_mode_observes_mana_event(&mode),
                "observes: {mode:?}"
            );
        }
        for mode in [
            TriggerMode::Unknown("X".to_string()),
            TriggerMode::AbilityActivated,
            TriggerMode::ManaExpend,
            TriggerMode::Taps,
            TriggerMode::ChangesZone,
            TriggerMode::SpellCast,
            TriggerMode::Attacks,
        ] {
            assert!(
                !trigger_mode_observes_mana_event(&mode),
                "excluded: {mode:?}"
            );
        }
    }
}

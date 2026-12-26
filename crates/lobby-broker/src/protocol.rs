//! Wire protocol for the lobby/matchmaking broker.
//!
//! This is the **lobby subset** of `server_core::protocol`, wire-compatible by
//! construction: every type uses the same `#[serde(tag = "type", content =
//! "data")]` shape and identical field names/`#[serde(default)]` attributes as
//! the canonical `ClientMessage`/`ServerMessage`, so the bytes on the wire are
//! byte-identical regardless of which enum (de)serializes a given frame.
//!
//! `LobbyGame` and `DraftLobbyMetadata` are **defined here** (the broker owns
//! the lobby-listing wire types) and re-exported by `server_core::protocol`, so
//! `server_core::ServerMessage::LobbyUpdate { games: Vec<LobbyGame> }` and the
//! broker both reference the same struct.
//!
//! Incoming frames are deserialized via a **two-stage parse** (`Envelope` →
//! tag match → variant): `#[serde(other)]` is invalid on adjacently-tagged
//! enums, so an unrecognized `type` is routed to the reject path explicitly
//! rather than collapsing into a magic catch-all variant (plan decision A2).

use engine::starter_decks::DeckData;
use engine::types::format::{FormatConfig, GameFormat};
use engine::types::match_config::{MatchConfig, MatchType};
use serde::{Deserialize, Serialize};

/// serde skip predicate for capability booleans whose `false` is the default
/// and must stay off the wire for pre-capability byte compatibility.
fn is_false(value: &bool) -> bool {
    !*value
}

/// Machine-readable reasons for server error replies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerErrorCode {
    DeckRejected,
    /// A lookup or join names a game code that resolves to no listing.
    GameNotFound,
    /// A create requested a room code that is already held.
    CodeInUse,
}

/// Client-minted correlator for one gated tournament action. Opaque to the
/// broker: minted by the caller, echoed on the reply, never stored.
///
/// It identifies a *request*, never a *requester* — authority remains the
/// `organizer_token`/`player_token` in the payload, and this value must never be
/// read as permission. It is not an idempotency token either: replaying the same
/// id re-executes the action, exactly as `PreviewManaPayment`'s `request_id`
/// does on the full-game surface.
///
/// A newtype rather than the bare `u64` its `server_core` siblings use, because
/// `ReportMatchResult` already carries a [`crate::tournament::PairingId`] — a
/// bare `u32` alias — and a second unlabelled integer on that signature is
/// precisely the confusion the newtype idiom exists to prevent.
/// `#[serde(transparent)]` keeps it wire-identical to a bare `u64`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TournamentRequestId(pub u64);

/// Wire-protocol version shared by the native server, client, and Cloudflare
/// lobby Worker. Use `node scripts/protocol-versions.mjs bump game --reason "description"`.
/// The numbered entries below are history. Bump when any `ClientMessage` or `ServerMessage` variant is
/// added, removed, renamed, or has a field type changed. Adding a new optional
/// field with `#[serde(default)]` does not require a bump — **unless the client
/// stops deriving a fallback for it.** That clause is about wire
/// *parseability*, not capability: once the client renders a feature only from
/// the new field, an old server that omits it produces a silent feature loss
/// rather than a parse error, and the handshake is the only place that pairing
/// can be refused. See 24.
///
/// 159 — Coin-flip effects are one `Effect::FlipCoins { flips: CoinFlipRun, .. }`.
///      The `FlipCoin` and `FlipCoinUntilLose` tags are no longer written,
///      `count` moves into `flips`, and the coin-flip resolution frame's kind
///      becomes `Exactly`/`UntilLoss` (`RESOLUTION_STATE_WIRE_VERSION` 8). A
///      v158 or older peer silently reads a multi-flip or until-loss run as one flip.
///      Full-game peers and P2P move in lockstep (wire 141); no lobby carrier
///      names it.
/// 157 — `ChooseFromZoneConstraint::TotalManaValue` extends serialized paused
///      zone choices and ability state. Old readers cannot decode the new tag;
///      full-game and P2P (wire 139) refuse them before state delivery.
/// 156 — `StaticCondition`, `TriggerCondition` and `AbilityCondition` gain
///      `QuantityQuality { quantity, quality }`, with new `NumberQuality`
///      (`{"type":"Prime"}` / `{"type":"Parity","value":"Odd"|"Even"}`), carried
///      in ability definitions inside `GameState` (CR 107.1, CR 603.4). A pre-v156
///      peer cannot parse the tag. Full-game peers and P2P move in lockstep
///      (wire 138); no lobby carrier names it.
///      The same bump adds the optional per-seat `created_tokens` channel (each
///      seat's pinned creation result) to the private
///      player-scope tail sidecar that `PendingContinuation` carries under its
///      existing `player_scope_linked_exile` key (CR 608.2c + CR 608.2f: the
///      tokens every seat created, for a paused "each player creates … The
///      tokens …" tail); it is serde-defaulted, so a sidecar without it decodes
///      as the linked-exile-only sidecar.
///
/// 155 — `PendingChangeZoneIteration` members carry their pre-event entry
///      modifications (CR 603.6a + CR 614.12): `remaining` becomes
///      `ChangeZoneMemberEntry` records and the raw gate fields are removed; old
///      peers cannot parse a parked ChangeZone frame. `RESOLUTION_STATE_WIRE_VERSION`
///      moves from 6 to 7 with it: a v154 peer refuses the version-7 resolution
///      state. Full-game peers and P2P move in lockstep (wire 137); no lobby
///      carrier names it.
///
/// 154 — `PendingCostMoveResume` gains `CounterCostRemovalPayment`, a
///      counter-removal cost paused while a replacement choice settles its
///      current removal (CR 616.1; the settled count is credited to the
///      activation, CR 118.11), with its `PausedCounterCostRemoval` record
///      (which carries its `replacement_subtree` boundary);
///      `ManaAbilityCostCursor` gains the optional `counter_removal` record.
///      Serialized in `GameState.pending_cost_move_resume`: a v153 peer cannot
///      parse the new tag. The same version carries the activation-owned
///      removed-counter count (`SpellContext.cost_removed_counter_amount`,
///      `ManaAbilityCostCursor.cost_removed_counters`,
///      `PendingManaAbility.cost_removed_counters`; optional, skipped when
///      unset), which a v153 peer re-encoding state would drop. Full-game
///      peers and P2P move in lockstep (wire 136); no lobby carrier names it.
///
/// 153 — `ContinuousModification::GrantAllActivatedAbilitiesOf` gains the
///      optional kind selector `kind: Option<ActivatedAbilityKind>`, and the
///      loyalty-grant sibling variant is removed (Nicol Bolas,
///      Dragon-God's loyalty grant is `kind: Some(Loyalty)` on the activated
///      authority — the same parameterization shape as entry 127's FilterProp
///      merge). The field rides in `GameState`'s transient continuous effects
///      with `#[serde(default)]`, and the enum has no `deny_unknown_fields`,
///      so a v152 peer reading kind-bearing Bolas state drops `kind` SILENTLY
///      and over-grants every activated ability of every other planeswalker —
///      the silent-skew class entry 129 refuses to tolerate without a
///      handshake-refusable bump. The removed tag never shipped (no committed
///      export names it), so no migration shim exists; branch-era saved states
///      fail loudly on the unknown variant. P2P moves in lockstep (wire 135);
///      lobby messages are unchanged.
///
/// 152 — `ShortcutDecisionSchema` gains `suggested_declaration` (the offer's
///      eliminating suggestion) and `leading_aims` (published slots a trigger on
///      the stack already targets), and `ShortcutProposal` gains `leading_aims`.
///      A v151 peer drops them. Full-game peers and P2P move in lockstep
///      (wire 134).
///
/// 151: Populated `GameObject.bestow_form` carries removed creature subtypes as
///      an object instead of the legacy boolean. Old readers cannot decode it;
///      full-game and P2P (wire 133) refuse them before state delivery.
/// 150 — The cast-this-way gains rider's serialized payload is reshaped:
///      `CastingPermission::ExileWithAltCost.enters_with_modifications` becomes a
///      `PendingEntersModifications` object (a bare `ContinuousModification`
///      array on a v149 peer) and `Effect::AddPendingEntersModifications` carries
///      its `rider` object in place of the required `modifications` array (the
///      compat reader accepts the legacy shapes; a v149 peer cannot parse either
///      new shape). Full-game peers and P2P move in lockstep (wire 132); no lobby
///      carrier names it.
/// 149 — The CR 608.2n final part of a spell's resolution is owed on the
///      resolution carrier. `GameState::deferred_spell_delivery` (v110: the
///      destination recorded while a spell paused on its own free-cast window)
///      is removed, and `GameState` gains `resolving_spell_final_part`
///      (`{ spell }`, omitted when none): an instant or
///      sorcery whose instructions paused for a choice (Faithless Looting's
///      discard, Doomsday's search, a free-cast window) stays on the stack, and
///      the marker says it still owes its on-resolution hooks, destination and
///      move. A v148 peer drops the key and would move the spell before its
///      paused instructions finish, or leave it on the stack in no zone after a
///      free-cast window, so full-game and P2P refuse the mismatch (wire 131).
///      A pre-v149 snapshot that carries `deferred_spell_delivery` is refused at
///      restore: it cannot say which hooks (rebound, paradigm, epic) already
///      ran, and replaying them would install a second delayed trigger. Lobby
///      messages are unchanged.
///
/// 148 — Timesifter's top-card exile contest. `Effect::ExileTopCardContest`
///      (with its nested winner `AbilityDefinition`) serializes in ability
///      definitions inside `GameState`, and a paused contest round parks
///      `BatchCompletion::TopCardContestRoundComplete` on its resolution frame.
///      A v147 peer cannot parse either tag. Full-game peers and P2P move in
///      lockstep; no lobby carrier names it (wire 130).
/// 147 — Online physical contests (Eye to Eye, Mouth to Mouth). `WaitingFor::
///      PhysicalContest` (serialized `ContestState` inside `GameState`),
///      `Effect::PhysicalContest`, `GameEvent::PhysicalContestStarted` /
///      `PhysicalContestResolved`, `ClientMessage::ContestClick` and
///      `ServerMessage::ContestProgress`. A v146 peer cannot parse the new
///      `WaitingFor`/`Effect`/`GameEvent` tags or either message. Full-game
///      peers and P2P move in lockstep; no lobby carrier names it (wire 129).
/// 146 — `ConfirmedPeriod` gains `performance` and `counted_by` (`CountedBy::Replay { departures }`, CR
///      732.2a: the offer's count is the repetitions the counting replay performed,
///      with the seats that left in each) and `PredictedDeparture` serializes inside
///      it, carried in `WaitingFor::LoopShortcut` and `ShortcutProposal`; their
///      `per_cycle` signature may carry `"scope": "OneRepetition"`, and their
///      `win_kind` becomes optional beside a new optional `win_kind_at`. A v145
///      peer drops the field and would take such an offer as the threshold
///      authority's. Full-game peers and P2P move in lockstep (wire 128); no lobby
///      carrier names it.
/// 145 — `ParentTargetMissingReason` gains `SearchLibrary` (CR 701.23b),
///      serialized on `ResolvedAbility.parent_target_missing_reason`; a v144
///      peer cannot parse the tag. P2P moves in lockstep (wire 127); lobby
///      messages unchanged.
///
/// 144 — One-time boons (#7495) add serialized `GameState` tags, and the
///      perpetual P/T edit is retyped. `Effect::CreateBoon` (with its granted
///      `TriggerDefinition`), `Effect::NoteNumber`, the `HasBoon` trigger and
///      static conditions, and `WaitingFor::ChooseTokenHost` are new tags with
///      no fallback: a v143 peer fails deserialization on any of them — a
///      conditional PARSE bump like 76/79, breaking only while a boon grant,
///      note, or host prompt is actually serialized.
///      `PerpetualModification::ModifyPowerToughness` retypes
///      `power_delta`/`toughness_delta: i32` to required `power`/`toughness:
///      QuantityExpr` (plus a defaulted `keywords` rider): a v143 peer's
///      bare-integer fields miss the new required keys, and a v144 peer's
///      tagged exprs fail a v143 `i32` — the break is unconditional for
///      frames carrying the edit, in BOTH directions. Saved games still
///      load: the former `power_delta`/`toughness_delta` keys survive as
///      serde aliases, with the bare ints riding the existing `QuantityExpr`
///      legacy-integer decoder into `Fixed`. P2P moves in lockstep (wire
///      126); lobby messages are unchanged.
///
/// 143 — `GameState.modal_modes_chosen_this_turn` and
///      `GameState.modal_modes_chosen_this_game` retype from
///      `HashSet<(ObjectId, usize)>` to `HashSet<(ObjectIncarnationRef, usize)>`
///      (CR 400.7: a permanent that leaves and returns is a new object, so its
///      modal no-repeat history is keyed by incarnation). A non-empty entry
///      `[50, 1]` now serializes as `[{"object_id": 50, "incarnation": 0}, 1]`;
///      a v142 typed decoder cannot read it. `ObjectIncarnationRefCompat` still
///      loads legacy bare-id saves. Full-game peers and P2P move in lockstep
///      (wire 125); no lobby carrier names it.
///
/// 142 — `LinkedExileSnapshot` gains `incarnation` (CR 400.7), serialized in
///      `GameState.linked_exile_lki`, `TriggerSourceContext.linked_exile_snapshot`
///      and `ZoneChangeRecord.linked_exile_snapshot`. A v141 peer re-encoding
///      state drops the key, and a v142 peer would read a dropped key as the
///      legacy sentinel and lose the pile. Full-game peers and P2P move in
///      lockstep (wire 124); no lobby carrier names it.
///
/// 141 — `ExileLinkKind` gains `CastCost` (`"CastCost"`, CR 607.2q: a card
///      exiled to pay a cost of casting a permanent spell, linked to that spell
///      and to the permanent it becomes), serialized in `GameState.exile_links`.
///      A v140 peer cannot parse the tag. Full-game peers and P2P move in
///      lockstep (wire 123); no lobby carrier names it.
///
/// 140 — `AttackSubject` gains `EventAttackers` (`"EventAttackers"`, the
///      players a trigger's attack event's attackers were declared attacking,
///      CR 508.6), serialized inside `GameState` wherever a resolving or pending
///      ability carries a `player_scope` (Zurzoth, Chaos Rider). A v139 peer
///      cannot parse the tag. Full-game peers and P2P move in lockstep (wire
///      122); no lobby carrier names it.
///
/// 139 — CR 702.122c per-turn crew relation: `GameState` gains
///      `crew_history_this_turn` (the Vehicle/crewer incarnation pairs) and
///      `FilterProp` gains `CrewedThisTurn { relation }`, both serialized inside
///      `GameState`; a v138 peer cannot parse the new filter tag. Full-game
///      peers and P2P move in lockstep (wire 121); no lobby carrier names it.
/// 134 — `GameEvent::AbilityActivated` gains `stack_entry` (`Option<ObjectId>`,
///      omitted when absent) — the stack object a stack-using activation
///      created (CR 602.2a), which an activation trigger's "copy that ability"
///      names (CR 707.10). Events ride in `GameState` (`current_trigger_event`,
///      each triggered ability's stored event), and an older peer drops the
///      field silently, resolving those copies differently. Full-game peers and
///      P2P move in lockstep (wire 116); no lobby carrier names it.
///
/// 133 — CR 614.12a pre-entry as-enters choices: `ProposedEvent::ZoneChange`
///      gains `enter_with_choices` (the answers riding the entry event),
///      `PendingReplacement` gains `delivery_boundary` (the event the paused
///      delivery's owner parked on), and `NamedChoiceSourceBinding` gains
///      `PendingEntry` (`WaitingFor::NamedChoice.source.binding`). All are
///      serialized inside `GameState`; a v132 peer cannot parse the new binding
///      tag. Full-game peers and P2P move in lockstep (wire 115); no lobby
///      carrier names it.
///
/// 132 — `GameObject::exile_from_stack_linked_source` carries the stamping
///      incarnation (`ObjectIncarnationRef`, CR 400.7). A v131 peer cannot
///      decode a set rider; a legacy bare id decodes as `LEGACY_INCARNATION`
///      and is attributed to no live object. Full-game peers and P2P move in
///      lockstep (wire 114); no lobby carrier names it.
///
/// 131 — `PlayerFilter` gains `AnyOf { filters }`
///      (`{"type":"AnyOf","filters":[…]}`, the union of player sets) and
///      `TargetPlayer` (`{"type":"TargetPlayer"}`, the first declared player
///      target), serialized inside `GameState` wherever a resolving or pending
///      ability carries a `player_scope`. A v130 peer cannot parse either tag.
///      Full-game peers and P2P move in lockstep (wire 113); no lobby carrier
///      names it.
///
/// 130 — `GameState::linked_exile_lki` holds one incarnation-bounded
///      `LinkedExileLki` per departure (CR 400.7). A v129 peer cannot decode a
///      non-empty map. Full-game peers and P2P move in lockstep (wire 112); no
///      lobby carrier names it.
///
/// 129 — Loop-shortcut and period-confirmation shapes, one bump over 128. P2P
///      moves in lockstep (wire 111); lobby messages are unchanged.
///      - `ShortcutDecisionSchema` replaced `max_iterations: u32` with the pair
///        `measured_repetition_bound: Option<u32>` and `deliverable_capacity:
///        u32`, so `WaitingFor::LoopShortcut` publishes the threshold the
///        reduction measured separately from the count this engine will
///        deliver. Both new fields carry a `#[serde(default)]`, the removed one
///        did too, and the struct has no `deny_unknown_fields` — so this half
///        is a capability bump rather than a parse bump: a v128 frame's
///        `max_iterations` is dropped here and a v129 frame's absent key
///        defaults there, leaving a stale peer driving a count neither side
///        measured, silently. The handshake is the only place that skew is
///        refusable.
///      - `DecisionSlot`, which reaches this wire through
///        `WaitingFor::LoopShortcut`'s schema, its declaration and
///        `GameState::decision_templates`, gained a required
///        `point: ChoicePoint` naming WHICH CR choice it identifies, and
///        `PinnedDecision::Order` replaced its bare `source` with a full slot.
///        Neither field carries a serde default, so this half is a PARSE break
///        in both directions, and a snapshot written by either side is
///        unreadable by the other.
///      - `WaitingFor::LoopShortcut` and `ShortcutProposal` gained a required
///        `road: OfferRoad` naming the producer that minted the offer. A v128
///        peer drops the key from every frame it re-encodes, and a frame
///        without it decodes here only through `GameState`'s legacy-offer
///        migration, which infers the road; the exact-match handshake refuses
///        the pairing instead.
///      - `WaitingFor::ManaAbilityManaPayment` and its `ManaAbilityResume` root
///        are new variants a v128 peer cannot parse; `ResolvedAbility` gains
///        the optional `delayed_origin`.
///      - `GameState` drops the recorded loop-action sequence.
///      - `ConfirmedPeriod` gains its reach and `PeriodicDelta` its cleanup
///        pair.
///
/// 127 — `FilterProp`'s three attachment-referent siblings
///      (`AttachedToSource`, `AttachedToRecipient`, `AttachedToPlayer`) are one
///      parameterized prop, `{"type":"AttachedTo","to":{"type":"Source"}}`
///      (`to` is an internally tagged `AttachmentReferent`: `Source`,
///      `Recipient`, `Player { player }`, and the new `DeclaredTarget { slot }`
///      for "attached to that creature", CR 701.3a + CR 303.4b). Serialization
///      writes only the new shape; deserialization still accepts the three old
///      tags (`filter_prop_from_value`), so a v127 peer reads v126 state but a
///      v126 peer cannot parse a v127 `GameState` holding any attachment
///      filter — an unconditional PARSE bump. The same version also makes
///      retarget choices positional (CR 115.7d + CR 707.10c):
///      `GameAction::RetargetSpell.new_targets` is `[TargetRef | null]` (`null`
///      keeps a position's target, a bare target chooses it, so a v126 bare
///      vector still decodes as all-chosen), `RetargetChoice` gains
///      `keep_is_distinct`, `CopyTargetSlot` gains `address`, `can_keep` and
///      `can_decline`, and `CopyRetarget` gains `controller` (the copy's
///      controller when an announcement slot's chooser answers), `mode`,
///      `picks`, `can_keep_rest` and `announcer_election` (a copy
///      announcement's announcing-opponent election) (all serde default). A v126 peer cannot parse a `null` pick, and the client renders
///      the keep permissions only from the engine's fields. Lobby messages are
///      unchanged, and P2P moves in lockstep (wire 109).
///      (Reserved as 119 and then 121 while under review; it landed after 126, so 119 stays unused.)
/// 128 — `TargetFilter` gains `DeclaredPlayer { group }` (CR 608.2c + CR 115.1a),
///      the player a later clause names after a declared target player. It
///      reaches every serialized ability, so a v127 peer cannot deserialize it
///      and the exact-match handshake refuses the pairing. `SpellContext` also
///      gains `outer_declared_players` (CR 603.7a), the players a delayed
///      ability's creating chain named by group, omitted when empty; amended in
///      place, not bumped. Full-game peers and P2P move in lockstep (wire 110);
///      lobby messages are unchanged.
/// 126 — `ZoneChangeRecord` gains `arrival` (the owner and controller the destination object holds), serialized inside `GameState` and in the resolved-rules journal's zone-change commands; a v125 peer rejects the journal when the departure owner differs from the command owner. Full-game peers and P2P move in lockstep (wire 108); no lobby carrier names it.
/// 125 — `MulliganDecisionEntry` and `MulliganDeclaration` (inside `WaitingFor::MulliganDecision`) gain `free_reveals_taken`. Full-game peers and P2P move in lockstep (wire 107); no lobby carrier names it.
/// 124 — the resolved-rules journal admits a land-play `rebound_from` on a `ResolvedZoneChangeCommand` (Library/Graveyard/Exile -> Battlefield), serialized inside `GameState.resolved_rules_journal`. A v123 peer rejects the state as an invalid resolved-rules journal. Full-game peers and P2P move in lockstep (wire 106); no lobby carrier names it.
/// 123 — `FilterProp::PrepareSpell` ("a prepared spell" cast-trigger qualifier,
///      CR 722.3d), `scope` on `Effect::BecomePrepared` /
///      `BecomeUnprepared` (mass "each creature you control becomes
///      prepared", CR 722.3a + CR 115.10a), `prepared_copy_source` on
///      `SpellCastRecord`, and `prepare_face` on `CopiableValues` and
///      `GameObject::copied_prepare_face` (a copy of a preparation creature
///      keeps its prepare spell, CR 722.2b), and `AttackDeclarationRecord::incarnation`
///      (CR 400.7). A v122 peer cannot parse the new
///      `FilterProp` tag and would read a mass scope as a single-target
///      prepare because serde ignores the unknown field. Full-game peers and
///      P2P move in lockstep (wire 105); lobby carriers hold no `GameState`
///      and are unchanged.
/// 122 — `PermissionGrantee` gains `TriggeringSourceController` (CR 603.2 + CR 109.4: a cast grant bound to the controller of the object that caused the trigger — Curse of Hospitality), serialized in the ability definitions of `GameState`, and `GameEvent::DamageDealt.source_incarnation` / `GameEvent::CombatDamageDealtToPlayer.source_incarnations` (CR 400.7) are carried in pending triggers. A v121 peer cannot deserialize the tag. Full-game peers and P2P move in lockstep (wire 104); no lobby carrier names it.
/// 121 — `GameState::triggered_abilities_added_mana_this_turn` records
///       (trigger definition, receiving player), so copied triggers check
///       their own controller's successful mana history. A v120 peer cannot
///       decode a nonempty pair ledger. P2P moves in lockstep (wire 103);
///       lobby-only messages are unchanged.
/// 120 — CR 601.2a spell announcement: `GameObject::spell_announcement`,
///      `GameState::next_spell_announcement` and the `targeter` on
///      `GameEvent::BecomesTarget`. A v119 peer cannot deserialize the new
///      state. P2P moves to wire 102. (119/101 is reserved for the Legends of Jidoor PR.)
/// 118 — `AbilityCondition::ManaColorSpent` and `TriggerCondition::ManaColorSpent` retype `color` from `ManaColor` to `SpentColor` (`ColorWord` or `ManaSymbol`, CR 612.2), serialized in the ability and trigger definitions of `GameState`. A v117 peer cannot deserialize the tagged color and would rewrite a printed mana symbol under a color-word text change. Full-game peers and P2P move in lockstep (wire 100); no lobby carrier names it.
/// 117 — `DerivedViews` gains `shared_piles`, the engine-published seat whose `Player` container stores a shared library and graveyard (a shared-zone format's piles), omitted for a per-player format. A v116 peer drops the key and renders per-seat piles for a state whose other seat's containers are empty. Full-game peers and P2P move in lockstep (wire 99); no lobby carrier names it.
/// 116 — `RESOLUTION_STATE_WIRE_VERSION` 4 to 5: the multi-draw resolution frame gains the simultaneous-draw `dealer` (a shared-library format's in-game simultaneous draw), serialized in `GameState`'s resolution frames and omitted when absent. A v115 peer refuses the version-5 resolution state. Full-game peers and P2P move in lockstep (wire 98); no lobby carrier names it.
/// 115 — `MulliganChoice` gains `FreeReveal` and `MulliganDeclaration` gains `kind`: the Dandân free reveal mulligan (CR 103.5 as modified by the Dandân rule), a `GameAction::MulliganDecision` payload and a held declaration in `GameState.waiting_for`. A v114 peer cannot deserialize the choice and would carry out a held free reveal as a regular mulligan. Full-game peers and P2P move in lockstep (wire 97); no lobby carrier names either.
/// 114 — `WaitingFor::MulliganDecision` gains `declared`, the mulligans recorded in a CR 103.5 declare round until every player has declared. It is serialized in `GameState.waiting_for`, omitted when empty and defaulted when absent, so a v113 peer reading a v114 state in a shared-library format's mulligan round drops the held declarations. Full-game peers and P2P move in lockstep (wire 96); no lobby carrier names it.
/// 113 — `ResolvedZoneChangeCommand` gains `rebound_from`, the owner a card had before a Hand entry from a shared zone rebound it to the taker (CR 108.3 as modified by the Dandân announcement). It is serialized inside `GameState.resolved_rules_journal`, omitted when ownership is unchanged, and defaulted when absent, so a v112 peer reading a v113 state with a rebound card drops the field silently. Full-game peers and P2P move in lockstep (wire 95); no lobby carrier names it.
/// 112 — `ContinuousModification` gains `SubstituteTextWord` (CR 612.1), serialized inside `GameState`'s transient continuous effects, so a v111 peer cannot parse the tag and must be refused before it receives v112 state.
/// 111 — `GameFormat` gains `Dandan`. It serializes as its `Display` string and deserializes through `FromStr`, whose unknown-name arm returns `Err`, so a v110 peer cannot parse a `GameState`, or a `FormatConfig` in a lobby frame, whose format names it. The six new `GameFormat` axis methods are read from the format and add no serialized shape. Full-game peers and P2P move in lockstep (wire 93); lobby carriers move too, see `LOBBY_PROTOCOL_VERSION` 16.
/// 110 — `GameState.deferred_spell_delivery` holds a resolving spell's move to
///       its zone while it is paused on its own free-cast window (CR 608.2n +
///       CR 608.2g: Finale of Promise, Collected Conjuring). An older peer
///       would leave the spell on the stack in no zone after the window, so
///       full-game and P2P refuse the mismatch (wire 92). The same bump adds
///       `WaitingFor::MemberOrderChoice` and
///       `PendingRepeatIteration.order_fixed` (CR 405.3: the controller
///       orders a batch of spell copies).
/// 109 — CR 201.5a granter binding: `ObjectScope::GrantingObject` and
///      `ObjectScope::SpecificObject`, `TargetFilter::GrantingObject { bound }`,
///      `PlayerFilter::GrantingObjectCaster`, plus the `granting_object` stamp on
///      `AbilityDefinition`, `TriggerDefinition`, `StaticDefinition`,
///      `ReplacementDefinition`, `SpellContext` and `TriggerSourceContext`.
///      A v108 peer cannot deserialize the new state. P2P moves to wire 91.
/// 108 — Serialized `IllegalTargetsDisposition::StillResolves` lets a root
///       ability continue after its chosen target becomes illegal. Older peers
///       would silently apply the ordinary non-resolution rule, so full-game
///       and P2P refuse the capability mismatch (wire 90).
/// 107 — `UntilCondition::NextMatches` gains `count` ("until you exile two
///      nonland cards …" — Invasion of Alara, CR 608.2c), the paused loop
///      (`PendingExileFromTopUntil`) keeps its `hits`,
///      `ZoneChoiceCandidateSource` gains `ParentTargets`, and `SpellContext`
///      gains `exile_until_batch` (the loop's cards, carried by a paused
///      continuation). A v106 peer reads a counted loop as a one-card loop and
///      cannot parse the new candidate source. P2P moves in lockstep
///      (wire 89).
/// 106 — Full-game replacement-choice preferences, exact source/definition
///       identities, remembered ordering/optional actions, and prompt
///       eligibility metadata. P2P moves in lockstep (wire 88); lobby-only
///       messages are unchanged.
/// 105 — Deferred mana-source selections carry a nominal base quantity.
///      Older peers cannot decode the new tagged output payload; the full-game
///      handshake rejects the mismatch. P2P moves in lockstep (wire 87).
///      Lobby-only messages are unchanged.
/// 104 — `PendingCast` gains `delved_cards` (serde default, skipped when
///      empty), `PendingCostMoveResume::DelveManaPayment` is removed and
///      `PendingCostMoveCompletion::FinalizeDelvedCast` is added: delve fuel
///      is exiled when the total cost is paid (#9400). A PARSE bump: a v103
///      peer cannot decode a parked delve commit, and a v104 peer cannot
///      decode the removed variant. Full-game peers and P2P move in lockstep
///      (wire 86); lobby carriers hold no `GameState` and are unchanged.
/// 103 — `FormatConfig` loses `allow_experimental_dungeons`: the per-session
///      capability flag behind the experimental dungeon pool is gone, and
///      the pool is now format-derived — Baldur's Gate Wilderness joins the
///      normal venture options and the initiative choice in exactly the
///      formats whose own rules positively restrict nothing (Freeform and
///      Freeform Commander). A CAPABILITY bump like 90's own: the key is
///      simply absent now, and neither side sets `deny_unknown_fields`, so
///      a v102 peer still parses the frame — but it would fail the pool
///      closed and run a freeform game without the Wilderness the rules now
///      require, a silent rule change no parse error would catch.
///      Full-game peers and P2P move in lockstep (wire 85); lobby carriers
///      move too, see `LOBBY_PROTOCOL_VERSION` 15.
/// 102 — `QuantityRef::SharedCardTypes` adds a tagged quantity carried in
///      serialized ability definitions and saved GameState. Readers without
///      this tag cannot deserialize that quantity. P2P moves in lockstep
///      (wire 84), following the mana-activation schema in full-game 101 / wire 83.
/// 101 — `ActivatedAbilityKind` gains `Mana` (CR 605.1a): activating a mana
///      ability now emits `GameEvent::AbilityActivated { kind: "Mana" }`
///      (CR 605.3). The event also gains `departed_source_lki`
///      (`Option<Box<LKISnapshot>>`, omitted when absent) — the source's last
///      known information when a cost moved it off the battlefield (CR 113.7) —
///      and `AbilityActivationRecord` gains `source_zone` (omitted when it is the
///      battlefield). Events ride in `GameState` (`current_trigger_event`,
///      stack trigger batches), so a v100 peer cannot parse a `Mana` kind — a
///      PARSE bump. Lobby messages are unchanged, and P2P moves in lockstep
///      (wire 83).
/// 100 — `Effect::AdditionalPhase` states what it adds as the text words it
///      (CR 500.8–500.10). Its `phase` field (a `Phase`) was replaced by
///      `segment`, the adjacently tagged `TurnSegment` 82 introduced
///      (`{"type":"Phase","data":"Combat"}`,
///      `{"type":"CreatedPhase","data":"Untap"}`,
///      `{"type":"Step","data":"End"}`), and `followed_by` changed its
///      element type from `Phase` to `TurnSegment`. Its `target` field (a
///      `TargetFilter`) was replaced by `recipient`, the adjacently tagged
///      `ExtraPhaseRecipient` (`{"type":"NoPlayer"}`, `{"type":"Controller"}`,
///      `{"type":"TriggeringPlayer"}`,
///      `{"type":"TargetedPlayer","data":{"type":"Player"}}`). Neither
///      `segment` nor `recipient` has a serde default and abilities ride inside
///      `GameObject`, so every full-GameState frame holding any
///      additional-phase card is unparseable across the pair — an
///      unconditional PARSE bump like 82. Lobby messages are unchanged, and
///      P2P moves in lockstep (wire 82).
/// 99 — `StaticMode::GraveyardCastPermission` gains `pool`
///      (`GraveyardPermissionPool`, `#[serde(default, skip_serializing_if = ...)]`):
///      `AnyGraveyard` is "from any graveyard" (CR 404.1 + CR 601.3 — The Great
///      Work). A v98 peer silently defaults it to the own graveyard and refuses a
///      cast from another player's graveyard the permission allows, and desyncs.
///
/// 98 — `PerPlayerScope` gains `Opponents` (CR 102.2 + CR 102.3), the
///      team-relative population of "for each opponent, choose …" (Ultimate
///      Magic: Meteor), written as `{"Each":"Opponents"}` inside `ZoneOwner`.
///      `ZoneOpponentChooserPurpose` gains `PerPlayerChoiceOrder` (CR 101.4c:
///      the chooser picks whose selection to make next) and `SubstituteChooser`
///      (CR 800.4g: electing who makes a departed player's pick), and the
///      parked per-player zone-choice frame gains `current` and `nominee`. A
///      v97 peer cannot deserialize the new values. Full-game peers and P2P move in lockstep
///      (wire 80); lobby messages are unchanged.
/// 97 — `ResolvedAbility.target_reads` and `AbilityDefinition.target_reads`
///      (`TargetReadOrigin`, `#[serde(default, skip_serializing_if = ...)]`) are
///      new: `ParentAnnouncement` marks an instruction whose `Target` reads name
///      the object the immediately preceding instruction announced (CR 115.1 +
///      CR 608.2c — Conformer Shuriken's "If that creature has greater power
///      than this creature, …"), so it announces no target slot of its own and
///      inherits its parent's validated target. A v96 peer silently defaults the
///      field, rebuilds the extra slot or reads the wrong object, and desyncs.
///      Full-game peers and P2P move in lockstep (wire 79); lobby messages are
///      unchanged.
/// 96 — `QuantityRef::NameStickerLetterCount` adds a tagged name-sticker
///      statistic to GameState ability definitions. A v95 peer cannot decode
///      the new tag; full-game peers and P2P move in lockstep (wire 78).
///      Lobby messages are unchanged.
/// 95 — `FilterProp::Unblocked` is reshaped to `FilterProp::BlockStatus { status:
///      AttackerBlockStatus }` (`Blocked` | `Unblocked`), so "blocked creature"
///      filters (CR 509.1h: an attacking creature stays blocked for the rest of
///      combat once blocked) are expressible. The legacy `"Unblocked"` tag still
///      deserializes via a serde alias with a defaulted `status`, but a v94 peer
///      cannot parse the new `"BlockStatus"` tag carried in `GameState` ability
///      definitions. Full-game peers and P2P move in lockstep (wire 77); lobby
///      messages are unchanged.
/// 94 — `SpellContext.creation_lookback_event` (`#[serde(default,
///      skip_serializing_if = "Option::is_none")]`) carries the battlefield
///      departure a phase-delayed triggered ability was created under (CR 603.7
///      + CR 603.10a + CR 608.2h: "that many", "its power" and "this creature's
///      counters" read the departed object), and `TriggerSourceContext.mana_cost`
///      (`#[serde(default)]`) captures the observed object's layered mana cost
///      (CR 707.2 + CR 708.2a). A v93 peer would drop both and resolve the
///      delayed ability differently, so the exact-match handshake refuses the
///      pairing. Full-game peers and P2P move in lockstep (wire 76); lobby
///      messages are unchanged.
/// 93 — `ReductionProvenance` gains `SacrificedForCost(SpellCostSource)`, the
///      reduction an Emerge or Offering sacrifice earns before a deferred
///      target declaration (CR 601.2f + CR 702.119a + CR 702.48c). It reaches
///      `WaitingFor::OrderCostReductions` and `PendingCast`, and a v92 peer
///      cannot deserialize it. Full-game and P2P move in lockstep: wire 75.
/// 92 — `ResolvedAbility.parent_target_missing_reason` is now serialized
///      (`#[serde(default, skip_serializing_if = "Option::is_none")]`, it was
///      `#[serde(skip)]`) and `ParentTargetMissingReason` gains `RevealUntil`
///      (CR 701.20a + CR 603.12: a reveal-until that revealed no matching card),
///      read by the new `EffectOutcomeSignal::RevealUntilMatched` guard of the
///      "When you reveal … this way" reflexive (Yuna's Whistle, Calibrated
///      Blast). A paused continuation carries the verdict across a `GameState`
///      round trip. The same bump carries the CR 701.20a reveal lease:
///      `ResolvedInformationLifetime::UntilStackObjectLeaves` and the
///      `GameState.stack_bound_reveals` map, with its presentation in the new
///      `DerivedViews.stack_revealed_cards` (viewer projections carry no lease
///      map; CR 401.2 keeps a revealed library card's position hidden). A v91
///      peer cannot parse the new
///      tags and would drop the field, minting a reflexive trigger the rules
///      forbid. Full-game peers and P2P move in lockstep (wire 74); lobby
///      messages are unchanged.
/// 91 — `PendingManaAbility::chosen_counter_count: Option<u32>` is retyped to
///      `chosen_counter_counts: Vec<u32>` (#9207), preserving each announced
///      amount for a composite `RemoveCounter` cost. The field is required,
///      so v90 state cannot deserialize as v91 state. P2P moves to wire 73.
/// 90 — `FormatConfig` gained `allow_experimental_dungeons`, the per-session
///      capability flag behind the experimental dungeon pool (Baldur's Gate
///      Wilderness joins the normal venture options and the initiative choice
///      when set). A CAPABILITY bump like 24 and 50: the field is
///      `#[serde(default)]`, so either side still parses a peer that omits
///      it — but a v89 peer would silently fail the flag closed to `false`
///      and run the game without the pool the host chose, a rule change no
///      parse error would catch. Full-game peers and P2P move in lockstep
///      (wire 72); lobby carriers move too, see `LOBBY_PROTOCOL_VERSION` 13.
/// 89 — CR 118.9b graveyard permissions that require a casting method ("You
///      may cast this card from your graveyard using its blitz ability.":
///      Sabin, Master Monk; Tenacious Underdog; Detective's Phoenix):
///      `StaticMode::GraveyardCastPermission` gains `required_cast_keyword`,
///      no longer carried as a card-filter `HasKeywordKind`, and
///      `CastingVariantChoiceOption` gains `additional_cost`. A v88 peer
///      would drop the method silently and admit a printed-cost cast the
///      permission forbids. CR 601.2a + CR 601.2b: the same bump carries the
///      announced graveyard permission: `CastingVariantChoiceOption` gains
///      `authority`, `SpellContext` gains `graveyard_permission_latch`, and
///      `WaitingFor::ChoosePermanentTypeSlot` gains `permission`. Full-game
///      peers and P2P move in lockstep (wire 71); lobby messages are unchanged.
/// 88 — `WaitingFor::DeclareBlockers` gains `block_capacities`
///      (CR 509.1a + CR 101.1): for each able blocker, its block limit —
///      `null` for any number. Serde-additive
///      (`#[serde(default, skip_serializing_if = "HashMap::is_empty")]`), but
///      the client bounds the pile stepper with it; a v87 host would silently
///      omit it. Full-game handshakes must refuse that capability mismatch,
///      as in 60. Lobby messages are unchanged; P2P moves in lockstep
///      (wire 70).
/// 87 — `WaitingFor::DigRestSplitChoice` and `Effect::Dig.rest_split_top_count`
///      extend serialized game state for Telling Time-class rest piles. A v86
///      peer cannot represent the split choice; full-game and P2P peers move
///      in lockstep (wire 69). Lobby messages are unchanged.
/// 86 — `GameEvent::Melded` is a new tagged variant in full-game event frames.
///      A v85 client cannot present the meld sequence from a v86 server, so
///      full-game and P2P peers move in lockstep (wire 68). Lobby messages are
///      unchanged.
/// 85 — `GameEvent` gained the tagged `DieRollIgnored { player_id, sides,
///      result }` display-only variant. `StateUpdate.events` carries it to
///      clients; a v84 peer would accept the session but omit ignored dice from
///      the roll overlay. Full-game peers reject that silent display skew at
///      handshake. P2P moves in lockstep; lobby messages are unchanged.
/// 84 — `WaitingFor::ChooseDungeon` options (`DungeonPreview`) gained required
///      `card` (`DungeonCardView`), `rooms` (`Vec<DungeonRoomNodeView>`), and
///      `room_count` fields, publishing the whole dungeon behind each choice —
///      the card's Scryfall identity plus every room with its outgoing edges
///      and its position on the card face — so the prompt can preview each
///      card instead of describing only its entry room. A PARSE bump like 67,
///      not a silent capability loss like 24: none of the fields carries a
///      serde default, so a v83 peer cannot deserialize a snapshot paused at
///      the dungeon choice. The break is symmetric — a v84 client reading a
///      v83 host's option finds no `card` and throws in render rather than
///      degrading. Saved games still load: the choice-preview migration
///      rebuilds older options from their `dungeon` key. P2P moves in
///      lockstep; lobby messages are unchanged.
///
/// 83 — CR 601.2c + CR 602.2b target-gated activation costs (Professor Hojo,
///      Kopala): `StaticMode::ReduceAbilityCost` gains `targets` and
///      `frequency`, `GameState` gains the per-turn activation journal
///      `abilities_activated_this_turn_by_player`, `ResolvedAbility` gains its
///      pre-payment `activation_record`, the `AbilityActivated` ledger edit
///      gains its record, and the `ActivationCostSnapshot` carrier gains
///      `mana_carrier`, `settlement_tail` and the `TargetSettlement` lock point.
///      A v82 peer would drop the new fields silently, which in P2P prices
///      one activation differently on host and guest.
///
/// 82 — Added phases and steps anchored, identified and counted per
///      CR 500.8–500.10. Every change rides full-game state; lobby messages
///      are unchanged, and P2P moves in lockstep (wire 64).
///      `Effect::AdditionalPhase.after` changed from `Phase` to the adjacently
///      tagged `ExtraPhaseAnchor` (`Step(Phase)` / `ThisStep` /
///      `ThisPhase { named }` / `FirstOfTurn(PhaseGroup)`, e.g.
///      `{"type":"FirstOfTurn","data":"PostcombatMain"}`). `after` has no
///      serde default and abilities ride inside `GameObject`, so every
///      full-GameState frame holding any additional-phase card is unparseable
///      across the pair — an unconditional PARSE bump like 23 and 68.
///      `DelayedTriggerCondition` gained `AtBeginningOfAddedPhase { phase,
///      entry }` (`{"type":"AtBeginningOfAddedPhase","phase":"BeginCombat"}`),
///      which "at the beginning of that combat" (Moraug, World at War,
///      Swinging Ship) parses to; an older peer cannot parse it — PARSE, as
///      above. `ExtraPhase.phase` (a `Phase`) was replaced by `segment`, a
///      `TurnSegment` (`{"type":"Phase","data":"Combat"}`,
///      `{"type":"CreatedPhase","data":"Upkeep"}`,
///      `{"type":"Step","data":"End"}`), and `GameState::extra_phase_resume`
///      changed its element type from `Phase` to
///      `InsertedPhaseResume { anchor, segment, entry }`. Neither `segment`
///      defaults, so a frame whose `extra_phases` or `extra_phase_resume` is
///      non-empty is unparseable in both directions — PARSE, as above; empty
///      vectors serialize identically. `ExtraPhase.id` and
///      `InsertedPhaseResume.entry` (an `ExtraPhaseId`, a bare `u64` naming
///      the scheduled extra phase or step), `GameState`'s allocator
///      `next_extra_phase_id`, and the resolution-scoped
///      `last_added_phase_ids` (omitted while empty) are all
///      `#[serde(default)]`, and no type on the path sets
///      `deny_unknown_fields`, so they parse in both directions, but the
///      values do not cross: an older peer drops the ids, and a newer peer
///      reads an older peer's scheduled phases as unminted (0).
///      `GameState.combat_phases_started_this_turn` and
///      `end_steps_started_this_turn` (two `u32`s) were replaced by
///      `steps_started_this_turn`, a per-step tally keyed by `Phase`
///      (`{"BeginCombat": n, "End": m, …}`) and omitted while empty. All three
///      fields default, so a frame parses in both directions, but the counts
///      do not cross: the receiving side reads zero, so the "first combat
///      phase / first end step of the turn" conditions can answer differently
///      on the two peers — a silent disagreement, which is why that change
///      alone would also be a bump rather than an additive field (see 24). A
///      session persisted mid-turn before the upgrade counts that turn's
///      steps from zero until its next turn begins; no compat deserializer
///      ships.
///
/// 81 — CR 702.117a Surge cast election: `AlternativeCastKeyword::Surge` is a
///      new tag on a `#[serde(tag = "type")]` enum carried by
///      `WaitingFor::AlternativeCastChoice` in serialized `GameState`, with no
///      fallback. A conditional PARSE bump like 76/79: a v80 peer fails to
///      parse only when a Surge prompt is actually serialized. Full-game peers
///      and P2P move in lockstep (wire 63); lobby messages are unchanged.
///
/// 80 — CR 406.3 exile look authority: `ExileLinkKind::HideawayLookable`
///      changed from a unit variant to `{ grant, lookers, source_incarnation }`
///      in serialized `GameState`, and `source_incarnation` has no serde
///      default, so neither side parses the other's look links. A PARSE bump
///      like 78. `DerivedViews::linked_exile_ids` is new and the client renders
///      it directly. Full-game peers and P2P move in lockstep (wire 62); lobby
///      messages are unchanged.
///
/// 79 — CR 601.2f + CR 602.2b activated-ability cost-reduction election:
///      `ReductionProvenance` gains `AbilityCostRider` and `TransientEffect`,
///      new variants on a `#[serde(tag = "type", content = "data")]` enum with
///      no fallback, so a v78 peer fails deserialization on either tag when an
///      activation's election prompt carries one. A PARSE bump like 76, and as
///      conditional: the prompt forms only when two orders of an activation's
///      reductions lock different totals. `CostReductionEntry::minimum_mana`,
///      `PendingCast::activation_cost_snapshot` and
///      `WaitingFor::AbilityModeChoice::activation_cost_snapshot` are additive
///      (`#[serde(default)]`, skipped at 0/`None`); every spell frame stays
///      byte-identical to v78. Full-game peers and P2P move in lockstep
///      (wire 61); lobby messages are unchanged.
///
/// 78 — CR 611.2a + CR 601.2i event-deadline duration ("until a player casts
///      a creature spell"): `Duration::UntilEvent` is a new variant of an enum
///      with no `#[serde(other)]` fallback, carried in full-game state by
///      ability definitions and by `TransientContinuousEffect`, so a v77 peer
///      fails deserialization on the tag. A PARSE bump like 76. The effect's
///      new `duration_event_source` is `#[serde(default)]` and skipped when
///      `None`, and it is `Some` only on an `UntilEvent` effect, so it rides
///      this condition rather than forcing it. Full-game peers and P2P move in
///      lockstep (wire 60); lobby messages are unchanged.
///
/// 77 — Prospective: no `GameState` or `GameAction` shape change lands in
///      this commit. Moved ahead of new `GameFormat` variants.
///      `GameFormat` serializes as its `Display`
///      string and deserializes through `FromStr`
///      (`crates/engine/src/types/format.rs`), whose unknown-name arm
///      returns `Err`, so a build that predates the new format
///      names hard-errors when it deserializes a payload naming one into
///      `GameFormat`. That arm is not reached by a custom format: `FromStr`
///      short-circuits on the `Custom:` prefix and parses the id, failing
///      only when it is not a `u16`, so a `Custom:<id>` payload still
///      deserializes. Pinned by
///      `custom_format_schema::game_format_deserialize_rejects_malformed_custom_strings`
///      (whose inputs include `"NotARealFormat"`) and
///      `::game_format_from_str_display_roundtrip_custom`. The browser half
///      does not hard-error at all: it decodes with `JSON.parse` and its
///      TypeScript types are erased at runtime, so an unknown format name
///      arrives there as an ordinary string. The break is one-directional.
///      On THIS surface the full-game session is exact-match at the
///      handshake (`server_core::MIN_SUPPORTED_PROTOCOL == PROTOCOL_VERSION`,
///      `MIN_SUPPORTED_SERVER_PROTOCOL == PROTOCOL_VERSION`, plus the
///      client's `info.protocolVersion > PROTOCOL_VERSION` ceiling), so no
///      older peer ever receives a v77 `GameState` at all and the
///      deserializer asymmetry above never gets a chance to matter here —
///      see [`LOBBY_PROTOCOL_VERSION`]'s own `/// 11` entry for the surface
///      where it does. (Written as one unbroken paragraph on purpose, per
///      the reason entry 5 gives: a blank `///` line before 4-space
///      indented prose is an indented CODE block to rustdoc.)
///
/// 76 — CR 601.2f caster-elected cost-reduction ordering:
///      `WaitingFor::OrderCostReductions` and `GameAction::OrderCostReductions`
///      are new variants on two `#[serde(tag = "type", content = "data")]`
///      enums that carry no `#[serde(other)]` and no fallback variant, so a
///      v75 peer fails deserialization outright on either tag and a v76 peer
///      cannot round-trip a frame a v75 peer would have to invent. A PARSE
///      bump like 27 and 34, not a capability bump like 24 — and a CONDITIONAL
///      one: the prompt only forms when two legal reduction orders lock in
///      different total costs, or when a CR 601.2b hybrid announcement reaches
///      a total the default cannot. Every other cast's frames are
///      byte-identical to v75.
///      `PendingCast::{accepted_cost_reductions, cost_reduction_election}` are
///      additive: `Vec` with `skip_serializing_if = "Vec::is_empty"` and
///      `Option` with `skip_serializing_if = "Option::is_none"`, both
///      `#[serde(default)]`. A v75 peer parses a v76 `PendingCast` and a v76
///      peer parses every v75 one, so they ride this condition rather than
///      forcing it, and no persisted `PendingCast` changes shape.
///
/// 75 — `ResolutionCastCleanup`, its delayed-trigger receipts, and every
///      receipt-eligible delayed-install origin now carry the producer-issued
///      paid-offer owner. A pre-75 peer can confuse two otherwise equivalent
///      paused offers, so full-game peers and P2P move in lockstep (wire 57);
///      lobby messages are unchanged.
///
/// 74 — `ResolutionCastCleanup` now carries an exact delayed-trigger receipt
///      (token, installed instance, and source) while a paid resolution cast is
///      paused. A pre-74 peer cannot preserve that authority through a state
///      handoff, so it could leave a cancelled offer's trigger armed. Full-game
///      peers and P2P move in lockstep (wire 56); lobby messages are unchanged.
///
/// 73 — `CastingVariantChoiceOption` gained required `face`, making a paused
///      Fuse split-card menu an exact `(variant, face)` tuple. The resumed
///      choice also preserves an added paid-cast cost. Old snapshots cannot
///      safely bind the face or cost, so full-game peers must refuse the skew.
///      Lobby messages are unchanged.
/// 72 — `ResolutionCastFacePolicy` replaces the legacy free-cast-window
///      filter with a required serialized carrier. The same release added
///      `WaitingFor::CastOffer { kind: CastOfferKind::GraveyardPaidCast }`,
///      which carries two additive fields: `additional_cost: Option<ManaCost>` (Ogre
///      Battlecaster's "{R}{R} in addition to its other costs", CR 601.2b) and
///      `installed_triggers: Vec<DelayedTriggerInstanceId>` (the delayed
///      triggers a declined offer withdraws). Both are serde-defaulted and
///      skipped when empty, so a v71 peer parses a v72 offer — and that is the
///      break: it then displays and PAYS the offered card at its printed cost
///      alone, while the v72 host charges the addition, and its decline
///      withdraws nothing. The same paid offer now also opens for seven more
///      printed cards (the paid "cast target … card from your graveyard"
///      class, CR 608.2g) whose v71 peers granted a lingering permission
///      instead — a `WaitingFor` a v71 guest never expects mid-resolution. Full
///      game stays exact-match; P2P moves in lockstep (wire 54); lobby messages
///      are unchanged.
/// 71 — `DraftKind::Winston` and `DraftAction::SharedStackDecision` are
///      serialized by draft WebSocket messages. A PARSE bump like 27 and 34,
///      not a capability bump like 24 — but a CONDITIONAL one, and the
///      condition is worth naming: neither type carries `#[serde(other)]` or a
///      fallback variant, so a v70 peer fails deserialization outright on
///      `"Winston"` or on the `SharedStackDecision` tag, and a v71 peer
///      likewise cannot round-trip a frame a v70 peer would have to invent.
///      The break runs in BOTH directions and is unconditional **for a Winston
///      pod's frames**; every other kind's draft frames are byte-identical to
///      v70, so no existing Premier/Traditional/Sealed/CommanderDraft pod is
///      affected. `DraftDelta::SharedStackDecisionApplied`,
///      `DraftError::{SharedStackDecisionRefused,
///      InvalidSharedStackConfiguration}` and `PickStatus::Waiting` ride the
///      same condition.
///      `DraftPlayerView::{shared_stack, play_first_chooser}`,
///      `SpectatorDraftView::shared_stack` and `DraftSession::shared_stack`
///      are additive: each is `Option` with `#[serde(default,
///      skip_serializing_if = "Option::is_none")]`, so a v70 peer parses a v71
///      non-Winston view and a v71 peer parses every v70 snapshot — exempt on
///      their own, and listed because 71 carries them, not because they force
///      it. The same `skip_serializing_if` is why no existing persisted draft
///      snapshot changes shape, and why the TypeScript mirrors of those fields
///      are declared optional. `play_first_chooser` is ADVISORY: it names the
///      seat the format gives the play/draw choice to, and no engine path
///      enforces it, because game one's starting player still comes from
///      CR 103.1's contest. `PackDistribution::SharedStackPiles { pile_count }`
///      forces nothing here: `DraftProcedure` is computed from `kind` and
///      never persisted, and `DraftProcedureDto` crosses only the
///      wasm-bindgen boundary, not this protocol. Lobby messages are
///      unchanged: `DraftLobbyMetadata::draft_kind` is a length-bounded
///      `String` whose producer is `format!("{:?}", …)`, so `"Winston"` needs
///      no lobby version move — only its doc's label list.
///
///   AMENDED IN PLACE, NOT BUMPED (1/3). The `DraftError` list above lost
///   `SharedStackRequiresHumanSeats`, which was the engine's refusal of a
///   bot seat in a shared-stack pod: such a pod now admits bot seats, so the
///   variant has no producer and is deleted rather than deprecated. Removing
///   a variant is ordinarily a bump, and this one is not, for the reason the
///   next paragraph gives at length: 71 is unreleased upstream (upstream is
///   70), so no peer ever spoke a 71 that carried it, and a second number
///   would announce a break between two shapes that never coexisted on the
///   wire. No TypeScript mirror names it -- MEASURED,
///   `grep -rn SharedStackRequiresHumanSeats client/` is empty.
///
///   AMENDED IN PLACE, NOT BUMPED (2/3). `SharedStackState::history` and
///   `SharedStackView::history` — vectors of the new
///   `SharedStackDecisionRecord` (seat, pile, decision, pile_size; no card,
///   deliberately and permanently) — were added after this entry was
///   written. 71 is unreleased upstream (upstream is 70), so no peer has
///   ever spoken a 71 without them and there is no version for a bump to
///   separate: a second number would announce a break between two shapes
///   that never coexisted on the wire. Both carry `#[serde(default)]`, so a
///   local snapshot persisted by an earlier 71 build loads with an empty
///   history rather than failing `import_draft_session`; the TypeScript
///   mirror is REQUIRED rather than optional (`SharedStackView.history` in
///   `client/src/adapter/draft-adapter.ts`), because the view is built by
///   the engine on every frame and never by a client. They ride the same
///   Winston-pod condition as the rest of this entry: a non-Winston pod's
///   frames stay byte-identical to v70.
///
///   AMENDED IN PLACE, NOT BUMPED (3/3), on the same evidence — 71 is
///   unreleased upstream, so no peer has ever spoken a 71 without these:
///     * `SharedStackState::forced_draws` and `SharedStackView::forced_draw`
///       — the card a seat's final-pile decline drew off the top of the main
///       stack, sight unseen. The state field is per seat with
///       `#[serde(default)]`; the view field is the ONLY card-bearing
///       private field on that view and is projected to the drawing seat
///       alone, never to an opponent and never to either spectator
///       visibility. Rides the Winston-pod condition like the rest.
///     * `SeatPublicView::drafted_card_count` and
///       `DraftPlayerView::distribution` — and THESE TWO BREAK THE
///       CONDITION. They ride every kind's frames, so the sentence above
///       ("every other kind's draft frames are byte-identical to v70") is
///       true of everything named before this paragraph and false of these.
///       Both are required (non-`Option`) engine-built fields, so a v70
///       server's view fails to satisfy a v71 client's shape for EVERY kind,
///       not just Winston — which is what the version gate is for, and it
///       already refuses the mismatch. `drafted_card_count` is a count and
///       never an identity, and it is public in every kind: a pick-and-pass
///       seat's total follows from the pick number, and a shared stack's is
///       visible across the table. `distribution` is a procedure fact
///       published for the same reason `launch_capability` is, and
///       deliberately NOT status-gated, so a surface that outlives the
///       drafting phase can still tell a pile pod from a passing one.
/// 70 — `OutsideGameChoiceSource::BoosterPack` replaced its `set_code: String`
///      with a required `origin: PackOrigin` (`Set(code)` or `Cube`), so a
///      `WaitingFor::OutsideGameChoice` for an opened pack no longer decodes
///      on a v69 peer, and a v69 frame no longer decodes here. The handshake
///      must refuse the pairing. P2P moves in lockstep; lobby messages are
///      unchanged.
/// 69 — `GameEvent` gained the tagged variant `ExtraTurnCreated { player_id,
///      anchor }`. Event-bearing full-game frames can now carry that tag, so
///      the full-game handshake must reject v68 peers that do not share the
///      variant contract. P2P moves in lockstep; lobby messages are unchanged.
/// 68 — `PendingManaAbility::chosen_tappers` changed from `Vec<ObjectId>` to
///      `Option<Vec<ObjectId>>` (#8698) — a `GameState` payload field type
///      change, so an ANSWERED zero-tapper selection of the CR 107.3a
///      X-sentinel form (X=0) is distinguishable from a selection stage that
///      has not been answered at all, and `chosen_tappers` intentionally
///      carries no `#[serde(default)]` (a missing `chosen_tappers` must fail
///      deserialization, not silently read as unanswered and re-surface the
///      same `WaitingFor::PayCost` forever — the exact livelock the retype
///      fixes), so old and new peers can't parse each other's serialized
///      snapshots.
/// 67 — `DerivedViews::DungeonRoomView` gained required `card`
///      (`DungeonCardView`) and `rooms` (`Vec<DungeonRoomNodeView>`) fields,
///      publishing the dungeon card's Scryfall identity and the full room
///      graph with each room's outgoing edges and its position on the card
///      face. A PARSE bump like 66, not a silent capability loss like 24:
///      neither field carries a serde default, so a v66 peer cannot
///      deserialize a snapshot in which anyone is venturing. The break is
///      symmetric — a v67 client reading a v66 host's `dungeon_rooms` entry
///      finds no `card` and throws in render rather than degrading. Follows
///      the same reasoning as the earlier dungeon-projection bump, which
///      chose a parse break over letting a mismatched peer play on with a
///      dead panel.
/// 66 — `ReplacementCondition::FirstTokenCreationEachTurn` moved its required
///      `player` field to an optional `active_player_req`, and
///      `CopyTargetPurpose` gained a `CopyTokenSource` variant. Both are
///      one-way parse breaks. `player` was a REQUIRED field through v65 and
///      carried no `#[serde(default)]`, so a v65 peer hits a missing-field
///      error on a v66 payload; `CopyTargetPurpose` is `#[serde(tag = "type")]`,
///      so a v65 peer hits an unknown-variant error on `CopyTokenSource`.
///      Authored against 65 and renumbered here: #8497 claimed 65 for
///      the entry below while this branch was open, and
///      `check-protocol-version.mjs` could not catch the collision
///      because it enforces that the Rust and TS constants AGREE, not
///      that the number is UNCLAIMED.
///      Lobby messages are unchanged.
/// 65 — `DraftMatchStart` now announces the exact Full-session identity for
///      the spawned match. Draft reconnect uses the authenticated draft seat
///      to attach that socket to the same Full-session lifetime, and Full
///      follow-up frames carry the identity needed to reject stale-generation
///      traffic. `DraftMatchStart.full_key` is a non-optional new field, so
///      this is a parse bump, not a capability bump. Authored against 64 and
///      renumbered here: #8592 claimed 64 for the entry below while this
///      branch was open, and `check-protocol-version.mjs` could not catch the
///      collision because it enforces that the Rust and TS constants AGREE,
///      not that the number is UNCLAIMED. Lobby messages are unchanged.
/// 64 — Retroactive bump for two new-tag changes that landed under 62/63
///      WITHOUT their own bump. Both are one-way parse breaks by the rule
///      entries 46, 51 and 62 state ("no serde default can rescue an unknown
///      variant"), so the exact-match full-game handshake must refuse the
///      pairing rather than admit it and fail mid-game:
///      (a) #8501 added `Effect::OpenBoosterPack`, plus the `BoosterPack`
///          variants of `OutsideGameChoiceSource` and `OutsideGameSelection`.
///          Both enums are `#[serde(tag = "type", content = "data")]`, so the
///          new arms emit TAG VALUES no older peer has a case for, and they
///          ride `GameState.waiting_for` and `GameAction`.
///      (b) #8332 added `slots` + `slot_pools` to `WaitingFor::RetargetChoice`
///          and `controller` to `StackEntryDisplay`. These carry
///          `#[serde(default)]`, so an old peer decodes and then MISRENDERS —
///          `RetargetChoiceModal.tsx` indexes `slot_pools`, whose `??` guards
///          an undefined element rather than an undefined array, so an old
///          host paired with a new guest throws during render.
///      No wire shape changes in THIS bump; it exists so the handshake stops
///      admitting the skew those two PRs opened. `check-protocol-version.mjs`
///      could not have caught either one: it enforces that the Rust and TS
///      constants AGREE, not that they were INCREMENTED, and both PRs kept
///      them agreeing at the wrong value. Lobby messages are unchanged.
/// 63 — `WaitingFor::ReplacementChoice` gained an engine-owned
///      `ReplacementChoiceKind` discriminator and a `last_applied_decides`
///      flag. Both are `#[serde(default)]`, so a v62 peer decodes the payload
///      successfully and then falls back to the `Order` default: it renders a
///      drag-to-order list for a yes/no "you may" prompt, and names a winning
///      outcome for a compositional collision that has none. A silent
///      misrender rather than a decode failure, so the exact-match full-game
///      handshake must refuse the pairing. Lobby messages are unchanged.
/// 62 — `ServerMessage::{GameStarted, StateUpdate}` gained
///      `activation_block_reasons: HashMap<ObjectId, Vec<AbilityBlockEntry>>` —
///      the CR 118.3 "you can't pay this cost right now" read-out, scoped to the
///      acting player and empty for everyone else. It carries
///      `#[serde(default, skip_serializing_if = "HashMap::is_empty")]`, so a v61
///      payload reads as the absent/empty map it always meant. The break is the
///      other direction, and it is over-determined: `AbilityBlockKind` is
///      `#[serde(tag = "type")]`, so the new `CostNotPayableNow` arm emits a TAG
///      VALUE no v61 peer has a case for — a v61 Rust peer fails to deserialize
///      the entry, and a v61 client indexes its reason-key record with an
///      unknown member and renders `t(undefined)`. New tag, not merely a new
///      field, so the bump does not rest on the serde attributes above.
///
/// 61 — `Effect::ChooseCounterKind` gained `domain: CounterKindDomain` and
///      `chooser: CounterKindChooser` — the population a counter-kind choice
///      draws its legal kinds from, and whether the GAME draws one at random
///      instead of prompting the controller (CR 608.2d). Both carry
///      `#[serde(default)]`, so a v60 payload reads as the on-target/controller
///      form it always meant. The break is the other direction: a v60 peer has
///      no field to receive `Printed`/`Random` into and sets no
///      `deny_unknown_fields` to reject them, so it reads Crystalline Giant's
///      printed-list random draw as an on-target choice, finds no counters on a
///      fresh Giant, and places nothing — the exact defect this bump ships the
///      fix for (#7796). Abilities and trigger definitions ride inside
///      `GameObject`, so every full-GameState frame carries the shape. Full-game
///      floors are exact-match on both sides, so the pairing is refused at the
///      handshake. Lobby messages are unchanged.
/// 60 — `DerivedViews::back_face_spell_costs` publishes, for each card the
///      viewer may cast whose player chooses a spell face at cast time (a split
///      card such as a Room, a spell//spell MDFC — CR 709.3 + CR 712.11b), the
///      live cost of the OTHER face; `spell_costs` reports the live face only.
///      The cost badge renders both faces from this map. Serde-additive, but
///      the client renders the map directly; a v59 host would silently show a
///      Room's single-face badge again, on top of the second half's printed
///      cost. Full-game handshakes must refuse that capability mismatch. Lobby
///      messages are unchanged.
/// 59 — `InteractionResponseSpec::Shortcut::preview` changed from
///      `Option<InteractionShortcutPreview>` to `Vec<InteractionShortcutPreview>`,
///      one element per offerable count, and each element gained
///      `allocation: Vec<AmountAssignment>`, the declaration's shape over that
///      element's count. The retype is the break; `allocation` is not — it carries
///      `#[serde(default, skip_serializing_if = "Vec::is_empty")]`, neither type
///      sets `deny_unknown_fields`, and it parses in both directions. A PARSE bump
///      like 23, 36 and 42, not a capability bump like 24 — and an ASYMMETRIC one,
///      so both directions are stated. v58 → v59 fails on EVERY shortcut offer: the
///      old field carried no `skip_serializing_if`, so a v58 peer always emits the
///      key, and neither `null` nor an object deserializes into a sequence.
///      v59 → v58 fails only on an offer that actually carries a preview, because
///      an empty list omits the key and a v58 peer's `Option` field reads that as
///      `None`. The retype breaks the declared Rust types, but no production Rust
///      code deserializes `ServerMessage` — the browser half is what decodes those
///      frames, with `JSON.parse` and no validation, which is why the handshake is
///      the only place the pairing is refusable. No shim ships
///      — no `deserialize_with`, no dual-parse path, no version-conditional branch —
///      and full-game floors are exact-match on both sides
///      (`server_core::MIN_SUPPORTED_PROTOCOL == PROTOCOL_VERSION`, and
///      `MIN_SUPPORTED_SERVER_PROTOCOL` in `client/src/adapter/ws-adapter.ts`), so
///      the pair is refused before it sends the frame. Lobby messages are unchanged.
/// 58 — `DraftPlayerView::commanders_required` publishes the procedure-owned
///      commander designation count. The client renders designation controls
///      from this required field rather than inferring them from `DraftKind`;
///      older full servers omit it. Lobby messages are unchanged.
/// 57 — `GameAction::BeginResolveAll` gained `scope: ResolveAllScope` (`Own`
///      binds only the requester and resolves immediately; `Shared` opens the
///      table-wide consent protocol), and `PriorityPassingMode` gained
///      `FullControl`, which is now engine-authoritative rather than a
///      frontend-only toggle.
/// 56 — Host-only authoritative-state export request/response variants. Native
///      P2P host diagnostics must use a trusted server envelope rather than a
///      redacted player view. Lobby messages are unchanged.
/// 55 — `DerivedViews::room_half_identities` publishes both halves of every
///      battlefield Room in printed order, resolved through the COPIED halves
///      for a permanent that copies a Room (CR 709.5b + CR 707.2). The unlock
///      special action's offer names the half and shows its unlock cost
///      (CR 709.5e) from this map; an enter-as-copy recipient carries neither
///      on its own printed card, and printed order is engine work. The field
///      is serde-additive, but the client renders the map directly rather than
///      deriving halves from raw state; a v54 host would silently label every
///      offered door "Tap for Mana" again. Full-game handshakes must refuse
///      that capability mismatch. Lobby messages are unchanged.
/// 54 — `CreateDraftWithSettings` now carries a tagged `DraftSourceIntent`.
///      A Chaos client sends only candidate set codes; the Full server resolves
///      and persists the private seat-by-round assignment matrix. This changes
///      a Full-server client message, so the full handshake refuses stale
///      peers. Lobby messages are unchanged.
/// 53 — `DraftPlayerView::launch_capability` publishes the engine-authorized
///      post-draft multiplayer launch. The client renders this procedure-owned
///      capability instead of inferring it from `DraftKind`; an older server
///      would omit it and silently hide a completed Commander pod's launch.
///      Full-game handshakes must refuse that capability mismatch. Lobby
///      messages are unchanged.
/// 52 — `DerivedViews::storm_count` publishes the engine-owned number of
///      copies a current Storm trigger will create, or a newly cast Storm spell
///      would create. The field is serde-additive, but the client renders this
///      scalar directly rather than deriving Storm from raw state; a v51 host
///      would therefore silently omit the HUD status. Full-game handshakes
///      must refuse that capability mismatch. Lobby messages are unchanged.
/// Note: renaming or removing a variant silently fails at JSON parse time
/// (clients see "Invalid message: unknown variant") rather than at the
/// handshake. When making such changes, plan a deprecation window where
/// both the old and new variants coexist, then bump and remove the old.
///
/// 51 — Casting permissions gained a typed lifetime. Two parts:
///      (a) `CastingPermission::ExileWithAltAbilityCost` gained `duration` and
///      `source_id`; `::ExileWithAltCost` gained `source_id` beside the
///      `duration` it already carried. `source_id` is the granting permanent
///      that bounds a host-lifetime duration — additive behind serde defaults.
///      (b) `Duration` gained the `WhileControllingHost` ("for as long as you
///      control ~") and `WhileHostOnBattlefield` ("for as long as ~ remains on
///      the battlefield") variants (CR 611.2b). Each new tag is a ONE-WAY
///      parse break like entry 46: a v50 peer cannot deserialize a `GameState`
///      containing it, and no serde default can rescue an unknown variant, so
///      the full-game handshake must refuse the pairing. Lobby messages are
///      unchanged.
/// 50 — `FormatConfig` gained `default_deck_copy_limit`, the resolved
///      per-format deck-copy ceiling (CR 100.2a / CR 100.2b / CR 903.5b)
///      `max_deck_copies` and the deck-compatibility admission path now both
///      read, replacing per-function hardcoded literals and bare-`GameFormat`
///      -derived defaults so the two authorities can't disagree. A CAPABILITY
///      bump like 24: the field is `#[serde(default =
///      "default_deck_copy_limit_fallback")]` (`UpTo(1)`, the tightest
///      possible cap), so a peer missing it still deserializes `GameState`
///      cleanly — but silently loses the format's real declared limit and
///      falls back to the fail-closed singleton cap, wrongly rejecting a
///      legal 4-of deck under Standard/Pioneer/etc. rather than admitting one
///      it shouldn't. The direction is symmetric: whichever peer lacks the
///      field degrades the same way, fail-closed, never fail-open. Lobby
///      carriers move too; see `LOBBY_PROTOCOL_VERSION` 3.
/// 49 — Full-server `DraftPlayerView` payloads require public-seat
///      `active_pack_count`. An older v48 server can complete the handshake
///      yet omit that serde-additive field while the TypeScript client accepts
///      the JSON, leaving it unable to render a seat's active-pack presence.
///      Full handshakes must refuse the capability mismatch. Lobby messages
///      are unchanged.
/// 48 — Full-server `DraftPlayerView` payloads require the engine-owned
///      `pick_selection_mode`. An older server can omit it while the
///      TypeScript client accepts the JSON, then silently treats an ordered
///      Commander Draft pick as direct selection. Lobby messages are unchanged.
/// 47 — Resolution-time optional fixed sacrifice payments add a typed
///      replacement-resumable continuation to `GameState`.
/// 46 — `QuantityRef::Aggregate` and `QuantityRef::TrackedSetAggregate` were
///      replaced on the serialized `GameState` surface by the canonical
///      `QuantityRef::PropertyAggregate` tag with a validated `source` object.
///      New peers accept the two legacy input tags, but a v45 peer cannot
///      deserialize the canonical tag emitted by v46, so full-game handshakes
///      must refuse the one-way parse mismatch. Lobby messages are unchanged.
/// 45 — `GameState` gained serialized cast-occurrence provenance and prepared-copy links.
/// 44 — Resolution-time optional `PayCost(OneOf)` branch choice added a
///      serialized `WaitingFor`/`GameAction` pair.
/// 43 — Engine-owned stack-resolution automation retired the legacy native
///      Resolve All request/result wire messages.
/// 42 — `FormatConfig.deck_size` changed from a bare `u16` to the adjacently
///      tagged `DeckSizeRule` enum (`Minimum(u16)` / `Exactly(u16)`), because
///      CR 903.13f(1) makes Commander Draft a command-zone format with a
///      minimum rather than an exact size, and `GameFormat` gained a
///      `CommanderDraft` variant (CR 903.13a). A PARSE bump like 23 and 36,
///      not a capability bump like 24: `FormatConfig::deck_size` carries
///      neither `#[serde(default)]` nor `deserialize_with`, so a v41 peer's
///      `"deck_size": 60` fails against the adjacently tagged enum and a v42
///      peer's `{"type":"Minimum","data":60}` fails against a v41 `u16` — the
///      break is unconditional and runs in BOTH directions, for every format.
///      `GameState::format_config`'s `#[serde(default = "FormatConfig::standard")]`
///      does NOT rescue it: a field-level default applies only when the key is
///      ABSENT, and an old peer sends the key present with the old inner shape,
///      so the default never runs. The `GameFormat::CommanderDraft` variant is
///      the second and narrower half — it breaks only when that variant is
///      actually serialized.
/// 41 — Operational failure responses are correlated to their pending action.
/// 40 — Action rejection responses carry engine-owned structured context.
/// 39 — `ManaRestriction::CannotCastSpellFromZone` adds a serialized
///      GameState/ManaUnit restriction used by Karolina Dean. Older peers
///      cannot deserialize that externally tagged enum variant. Lobby messages
///      are unchanged.
/// 38 — `WaitingFor::ChooseObjectsSelection` publishes the resolving effect's
///      `min` and optional `max` bounds. Older clients parse and silently
///      ignore these additive fields, then offer selections outside the
///      engine-authoritative range; refuse that capability mismatch at the
///      full-game handshake. Lobby messages are unchanged.
/// 37 — `PayCostKind::TapCreatures` changed from `{ aggregate:
///      Option<TapCreaturesAggregate> }` to a required `{ mode:
///      TapCreaturesSelectionMode }` (Fixed/VariableX/Aggregate) — the fix
///      that also unlocks the `u32::MAX` X-sentinel tap-cost form (Glacian,
///      Powerstone Engineer + 8 sibling cards, #7799). `mode` carries no
///      `#[serde(default)]`: a `GameState` snapshot paused mid-TapCreatures
///      payment (Crew/Saddle/Teamwork/Conspire, or the newly-unlocked
///      X-sentinel form) under the old `aggregate` shape now fails
///      deserialization rather than risk silently misclassifying an
///      aggregate payment as fixed-count (or vice versa) — exactly the
///      ambiguity `TapCreaturesSelectionMode` exists to make
///      unrepresentable. Old and new peers can't parse each other's
///      serialized snapshots while such a payment is in flight.
/// 36 — `WaitingFor::ChooseDungeon::options` changed from `Vec<DungeonId>` to
///      `Vec<DungeonPreview>`, and `WaitingFor::ChooseDungeonRoom` dropped
///      `option_names`, gained a required `dungeon_name`, and changed `options`
///      from `Vec<u8>` to `Vec<RoomPreview>`, so each option carries the room's
///      printed name and room-ability text (CR 309.4b-c). A PARSE bump like 23,
///      not a capability bump like 24: none of the new fields carry
///      `#[serde(default)]`, so a v35 peer fails deserialization on a
///      dungeon-choice `GameState` outright rather than degrading silently.
///      `DerivedViews::dungeon_rooms` rides along in the same bump — it IS
///      `#[serde(default)]`, but the client deleted its `dungeon_progress`
///      room-index derivation, so a v35 server that omits it would leave a new
///      client rendering no dungeon badge at all.
/// 35 — `DerivedViews::current_target_kind` publishes the engine's CR 115.1
///      classification of the live target announcement. A CAPABILITY bump like
///      24 and 32, not a parse bump: the field is `Option` +
///      `skip_serializing_if`, but the client deleted `inferTargetNoun`, so a
///      v34 server that omits it would leave a new client naming no target at
///      all — silently, with no parse error to catch it.
/// 34 — `DraftKind::CommanderDraft` (CR 903.13a) is serialized by draft
///      WebSocket messages, and `DraftAction::Pick` renamed
///      `card_instance_id: String` to `card_instance_ids: Vec<String>` to carry
///      a whole CR 903.13b pick step. The rename is a PARSE bump, not a
///      capability bump: `card_instance_ids` carries no `#[serde(default)]`, so
///      a v33 `Pick` frame fails deserialization on a v34 peer and vice versa.
///      `DraftAction::SubmitDeck::commanders` is additive and `#[serde(default)]`
///      — exempt on its own; it is listed because 34 carries it, not because it
///      forces 34.
///      For a client that advertises `lobby_protocol_version`, this number
///      does not gate lobby admission: both ends compare the LOBBY number
///      instead, and the client echoes the broker's own `protocol_version`
///      back (`openPhaseSocket.ts`) so the legacy window compares a value to
///      itself. On the LEGACY path it DOES gate, at both ends — the
///      `MIN_SUPPORTED_PROTOCOL ..= PROTOCOL_VERSION` window here, and a
///      client-side ceiling in `ws-adapter.ts` that runs BEFORE that echo —
///      so a client built in the window between the previous bump and the
///      lobby-owned version is evicted by this move. No RELEASED tag sits on
///      the legacy path with a `protocol_version` inside the post-bump
///      window; every released build still on that path is already below its
///      own ceiling and stays refused. Lobby gating lives in
///      `LOBBY_PROTOCOL_VERSION` / `MIN_SUPPORTED_LOBBY_PROTOCOL`, which
///      move to 2 alongside this bump for the `FormatConfig.deck_size`
///      retype — that pair is what evicts a released cohort; see its own
///      changelog entry for who and for what is lost.
/// 33 — `LegendCandidateIdentity::Unknown` prevents face-down legend candidates
///      from publishing an affirmative original/copy identity.
/// 32 — `DerivedViews::legend_candidate_identities` publishes the engine-authored
///      original/copy/token-copy identity for each active legend-rule choice. The
///      field is `#[serde(default)]`, but the client deliberately no longer derives
///      this rules-sensitive identity from raw objects; an older server would
///      silently omit every choice identity.
/// 31 — `WaitingFor::LoopShortcut` publishes the engine-issued `declaration`, and
///      `InteractionResponseSpec::Shortcut` publishes `preview`, the per-axis
///      consequence of the offered count. Both are `Option` and neither type sets
///      `deny_unknown_fields`, so a v30 peer still *parses* the frame — this is a
///      capability bump like 24, not a parse bump. UNLIKE 24, no pairing is left to
///      exercise the gap, so this entry names no silent-drop hazard. Full-game floors
///      are exact-match on both sides (`server_core::MIN_SUPPORTED_PROTOCOL ==
///      PROTOCOL_VERSION`, and `MIN_SUPPORTED_SERVER_PROTOCOL` in
///      `client/src/adapter/ws-adapter.ts`), so a v31/v30 full-game pair is refused
///      at the handshake and never sends an action frame. The one-version window is
///      this file's `MIN_SUPPORTED_PROTOCOL` below, and it is lobby-only:
///      `DeclareShortcut` rides `ClientMessage::Action`, which `LobbyClientMessage`
///      has no variant for at all, and which `reject_if_disabled` in
///      `crates/phase-server/src/main.rs` answers under `ServerMode::LobbyOnly` with
///      an explicit rejection rather than a silent drop. The P2P games this broker
///      matchmakes are gated tighter still, on build-commit equality
///      (`check_build_commit`), not on a protocol window.
/// 30 — Serialized player-action completion provenance and modal continuations.
/// 29 — Added requester-correlated `ResolveAllRejected` response frames.
/// 28 — Added native `ResolveAll` request/result frames.
/// 27 — Added `DraftKind::Sealed`, serialized by draft WebSocket messages.
/// 26 — Added `ServerMessage::ActionNoOp` for accepted transport no-ops.
/// 25 — `DebugCardEntries` added a serialized, private resolution frame for
///      multi-card sandbox battlefield entries that pause for replacement or
///      as-enters choices. Old peers cannot deserialize that `GameState` shape.
/// 24 — `DerivedViews::unbounded_families` carries the engine-owned per-seat
///      family collapse state behind each `∞` badge. The field is
///      `#[serde(default)]`, so this is a capability bump rather than a parse
///      bump: the client deleted its row-flag OR-fold derivation, so a v23
///      server that omits the field would leave a new client rendering NO
///      infinity badges at all, silently and with no parse error to catch it.
/// 23 — `PayableResource::ManaGeneric` changed from `{ per_x }` to
///      `{ base_cost: ManaCost }` (#6410) — a `GameState` payload field type
///      change, and `base_cost` intentionally carries no `#[serde(default)]`
///      (a missing `base_cost` must fail deserialization, not silently
///      resolve to a zero-cost payment), so old and new peers can't parse
///      each other's serialized snapshots.
/// 20 — Actor-scoped priority-passing settings and filtered per-player state.
/// 19 — Connive's exact `EventObjectSnapshot` subject and resident paused
///      post-replacement drains changed serialized full-game state. Phase 4
///      later pinned the existing v2 resolution wire shape; it did not add a
///      second protocol change.
/// 18 — Serialized GameState trigger provenance and paused logical zone-change
///      owners are now wire-visible.
/// 16 — Meld pair/attacking-entry choices after mana-payment preview variants.
/// 15 — Mana-payment preview request/response variants.
/// 14 — `PrecastCopyShortcut` action and its two `WaitingFor` variants.
/// 13 — `WaitingFor::MulliganBottomCards` removed from the full-game state
///      payload; mulligan bottoming folded into a
///      `MulliganDecisionPhase::BottomCards` sub-phase on
///      `WaitingFor::MulliganDecision`.
pub const PROTOCOL_VERSION: u32 = crate::protocol_versions::PROTOCOL_VERSION;

/// Minimum protocol version accepted by lobby-only brokers at the hello
/// handshake **from clients that predate [`LOBBY_PROTOCOL_VERSION`]** — the
/// legacy path only. Lobby traffic has a one-version rollout window; full game
/// servers may choose a stricter floor when state/action payloads change.
///
/// Being derived from [`PROTOCOL_VERSION`] is exactly the defect
/// [`LOBBY_PROTOCOL_VERSION`] fixes: a `GameState`-only bump slides this floor
/// even though no lobby message changed. It survives only so already-deployed
/// clients stay reachable; new gating must use [`MIN_SUPPORTED_LOBBY_PROTOCOL`].
pub const MIN_SUPPORTED_PROTOCOL: u32 = PROTOCOL_VERSION.saturating_sub(1);

/// Wire-protocol version of the **lobby** message set ([`LobbyClientMessage`] /
/// [`LobbyServerMessage`]), independent of [`PROTOCOL_VERSION`].
///
/// Use `node scripts/protocol-versions.mjs bump lobby --reason "description"`.
/// Bump ONLY when a lobby variant is added, removed, renamed, or has a field
/// added or its type changed. A full-game bump must NOT move this number: no
/// lobby variant carries `GameState` or `GameAction`, so full-game churn cannot
/// break lobby traffic.
///
/// Sharing one integer between the two surfaces is what took preview
/// multiplayer down: `PROTOCOL_VERSION` moved twice for `GameState`-only
/// changes, [`MIN_SUPPORTED_PROTOCOL`] is derived from it, and the deployed
/// broker's window went disjoint from the shipped client's. This constant is
/// the fix — it moves only for reasons the lobby can actually observe.
///
/// 22 — Tournament deck submission for server-hosted play: a new
///      `SubmitTournamentDeck` [`LobbyClientMessage`] (client → broker, carrying
///      a `DeckData`) — the "a lobby variant is added" trigger — and a
///      `deck_submitted` readiness flag added to `PlayerSummary` (broker →
///      client, on `TournamentUpdate`/`GetTournament`) — the "a field is added"
///      trigger. The deck itself is private and never projected.
///      [`MIN_SUPPORTED_LOBBY_PROTOCOL`] does not move: both are additive (an
///      older reader ignores the new `PlayerSummary` field, and no broker rejects
///      an absent one), and no client emits `SubmitTournamentDeck` until the
///      hosted-play UI ships behind its own client-side capability floor.
/// 21 — `DeckData`/`PlayerDeckList` gain an optional name-keyed printings
///      sidecar (owner-chosen card printings, display-only). Merged from main
///      (`protocol/changes/e1e92950-…json`); additive, so
///      [`MIN_SUPPORTED_LOBBY_PROTOCOL`] does not move. Listed here so the jump
///      from 20 to this message's 22 is traceable.
/// 19 — Prospective: no lobby variant or field changes shape in this
///      commit. Moved ahead of the `PlanechaseCommander` `GameFormat`
///      variant, on the same terms as 11 and 16 (see those entries for the
///      full mechanism). [`MIN_SUPPORTED_LOBBY_PROTOCOL`] stays
///      at 2 and [`PROTOCOL_VERSION`] does not move alongside it. The
///      client-side floor is
///      `MIN_LOBBY_PROTOCOL_FOR_PLANECHASE_COMMANDER` in
///      `client/src/adapter/ws-adapter.ts`. (Written as one unbroken
///      paragraph on purpose, per the reason entry 5 gives: a blank `///`
///      line before 4-space indented prose is an indented CODE block to
///      rustdoc.)
/// 18 — Prospective: no lobby variant or field changes shape in this
///      commit. Moved ahead of the `ArchenemyCommander` `GameFormat`
///      variant, on the same terms as 11 and 16 (see those entries for the
///      full mechanism). [`MIN_SUPPORTED_LOBBY_PROTOCOL`] stays at 2 and
///      [`PROTOCOL_VERSION`] does not move alongside it. The client-side
///      floor is `MIN_LOBBY_PROTOCOL_FOR_ARCHENEMY_COMMANDER` in
///      `client/src/adapter/ws-adapter.ts`. (Written as one unbroken
///      paragraph on purpose, per the reason entry 5 gives: a blank `///`
///      line before 4-space indented prose is an indented CODE block to
///      rustdoc.)
/// 17 — Prospective: no lobby variant or field changes shape in this
///      commit. Moved ahead of the `TwoHeadedGiantCommander` `GameFormat`
///      variant, on the same terms as 11 and 16 (see those entries for the
///      full mechanism: `FromStr`'s unknown-name arm hard-errors on builds that
///      predate the new name, one-directionally). [`MIN_SUPPORTED_LOBBY_PROTOCOL`]
///      stays at 2 and [`PROTOCOL_VERSION`] does not move alongside it. The
///      client-side floor is `MIN_LOBBY_PROTOCOL_FOR_TWO_HEADED_GIANT_COMMANDER`
///      in `client/src/adapter/ws-adapter.ts`. (Written as one unbroken
///      paragraph on purpose, per the reason entry 5 gives: a blank `///`
///      line before 4-space indented prose is an indented CODE block to
///      rustdoc.)
/// 16 — `GameFormat` gains `Dandan` (see `PROTOCOL_VERSION` 110). Every lobby frame that carries a `GameFormat` (entry 11 names the carriers) can now name it, and a Rust broker below 16 rejects that frame because `GameFormat::deserialize` fails on the unknown name; the client-side floor for that pairing is `MIN_LOBBY_PROTOCOL_FOR_DANDAN` in `client/src/adapter/ws-adapter.ts`, frozen at 16. [`MIN_SUPPORTED_LOBBY_PROTOCOL`] does not move, for the reasons entry 11 gives, and [`PROTOCOL_VERSION`] moves for its own reason, `GameState` carrying the name (110).
/// 15 — `FormatConfig` loses `allow_experimental_dungeons` (see
///      `PROTOCOL_VERSION` 103 for the full entry): the per-session toggle is
///      gone and the Baldur's Gate Wilderness pool is format-derived. Same
///      three carriers as 13: `CreateGameWithSettings` on
///      [`LobbyClientMessage`] (client → broker), `JoinTargetInfo` and
///      `PeerInfo` on [`LobbyServerMessage`] (broker → client). Like 13, a
///      CAPABILITY bump, not a parse bump — neither side sets
///      `deny_unknown_fields`, so a v14 frame carrying the stale key and a
///      v15 frame omitting it both deserialize cleanly — so
///      [`MIN_SUPPORTED_LOBBY_PROTOCOL`] does NOT move: a v14 client keeps
///      creating and joining games whose Wilderness pool the format, not a
///      flag, now decides.
/// 14 — `PairingView.report_gate` (broker → client, on `TournamentUpdate` and
///      the `GetTournament` reply) gains a `ReportGate::Hosted` arm — the "a
///      field's type changed" trigger, a serialized enum's value space growing.
///      No broker emits `Hosted` yet: it is set only once server-authoritative
///      hosting is wired (a later PR, which gates that behind its own
///      `MIN_LOBBY_PROTOCOL_FOR_HOSTED_MATCH` client floor), so
///      [`MIN_SUPPORTED_LOBBY_PROTOCOL`] does not move — a pre-14 reader never
///      receives the new arm today, and the browser mirror
///      (`client/src/adapter/types.ts` `ReportGate`) adds it in lockstep so the
///      wire union stays 1:1.
/// 13 — `FormatConfig` gained `allow_experimental_dungeons` (see
///      `PROTOCOL_VERSION` 90 for the full entry). Same three carriers as 2:
///      `CreateGameWithSettings` on [`LobbyClientMessage`] (client → broker),
///      `JoinTargetInfo` and `PeerInfo` on [`LobbyServerMessage`] (broker →
///      client). Like 3, this is a CAPABILITY bump, not a parse bump — the
///      field is `#[serde(default)]` and still deserializes cleanly on either
///      side — so [`MIN_SUPPORTED_LOBBY_PROTOCOL`] does NOT move: a v12
///      client can still create/join a game, it just can't declare or observe
///      the experimental-dungeon override, silently getting the fail-closed
///      `false` instead of the host's choice. That is a capability loss, not
///      a broken session — the same shape as `PROTOCOL_VERSION`'s own
///      capability-bump entries (24, 50, 84), not this file's own entry 2.
/// 12 — `JoinTargetInfo` on [`LobbyServerMessage`] (broker → client) gains an
///      optional `draft_metadata`, the shape [`LobbyGame`] already carries —
///      the "a lobby field is added" trigger. [`MIN_SUPPORTED_LOBBY_PROTOCOL`]
///      does not move and no client floor is added: a reader that predates the
///      field ignores it (neither this enum nor its `server_core` twin sets
///      `deny_unknown_fields`, and the browser decodes with `JSON.parse`), and a
///      12 client facing a pre-12 broker classifies a typed code from its lobby
///      snapshot alone. (One unbroken paragraph on purpose — see
///      entry 5's note on the rustdoc indented-code-block trap.)
/// 11 — Prospective: no lobby variant or field changes shape in this
///      commit. Moved ahead of new `GameFormat` variants.
///      [`MIN_SUPPORTED_LOBBY_PROTOCOL`] stays at 2 — see
///      below for why. `GameFormat` serializes as its `Display` string and
///      deserializes through `FromStr`
///      (`crates/engine/src/types/format.rs`), whose unknown-name arm
///      returns `Err`, so a build that predates the new format
///      names hard-errors when it deserializes a payload naming one into
///      `GameFormat`. That arm is not reached by a custom format: `FromStr`
///      short-circuits on the `Custom:` prefix and parses the id, failing
///      only when it is not a `u16`, so a `Custom:<id>` payload still
///      deserializes. Pinned by
///      `custom_format_schema::game_format_deserialize_rejects_malformed_custom_strings`
///      (whose inputs include `"NotARealFormat"`) and
///      `::game_format_from_str_display_roundtrip_custom`. The browser half
///      does not hard-error at all: it decodes with `JSON.parse` and its
///      TypeScript types are erased at runtime, so an unknown format name
///      arrives there as an ordinary string. The break is one-directional.
///      On THIS surface the broker -> client direction still decodes a
///      payload naming a format it predates: the deserializer there is the
///      browser's `JSON.parse`, and `JoinTargetInfo` / `PeerInfo` on
///      [`LobbyServerMessage`] (this file's entry 2 names both carriers)
///      each reach `FormatConfig -> GameFormat`, so a v11 broker's replies
///      genuinely carry one. A client naming `Freeform` or
///      `FreeformCommander` to a Rust broker below 11 fails:
///      `GameFormat::deserialize` rejects the frame. The client-side floor
///      for that pairing is `MIN_LOBBY_PROTOCOL_FOR_FREEFORM_FORMATS` in
///      `client/src/adapter/ws-adapter.ts`. [`MIN_SUPPORTED_LOBBY_PROTOCOL`]
///      does not move: moving it would evict every v2–v10 lobby client from
///      browsing and joining over a value most of them will never
///      encounter. [`PROTOCOL_VERSION`] does not move alongside it either: no
///      variant here carries `GameState` or `GameAction`. (Written as one
///      unbroken paragraph on purpose, per the reason entry 5 gives:
///      a blank `///` line before 4-space indented prose is an indented
///      CODE block to rustdoc.)
/// 10 — Requested room codes. `CreateGameWithSettings` gains an optional
///     `requested_code` (`#[serde(default)]`) — the "a lobby field is added"
///     trigger — carrying a caller-pre-minted `[A-Z0-9]{6}` code (the Discord
///     LFG bot mints it before the host creates the room) that the host claims
///     instead of a broker-minted one; `None` keeps broker minting.
///     [`ServerErrorCode`], carried server → client on `Error.code`, gains
///     `game_not_found` (a lookup or join code that resolves to no listing) and
///     `code_in_use` (a requested code already held). Purely ADDITIVE, so
///     [`MIN_SUPPORTED_LOBBY_PROTOCOL`] does **not** move: a pre-10 broker drops
///     the unknown field and mints its own code, a silent capability loss the
///     client detects as `GameCreated.game_code != requested`; a pre-10 client
///     reads the new codes as an ignored optional string, and every coded
///     message keeps its prose, so substring classification still works — the
///     only out-of-build consumer of these frames is the browser's
///     `JSON.parse`. Any client-side floor gating on requested codes belongs to
///     the client change that first relies on them. [`PROTOCOL_VERSION`] does
///     not move: the `ClientMessage` twin is an optional `#[serde(default)]`
///     field whose fallback the client derives, which that constant's policy
///     exempts, and no variant here carries `GameState`. (One unbroken
///     paragraph on purpose — see entry 5's note on the rustdoc
///     indented-code-block trap.)
/// 9 — Recoverable credential rotation via idempotent replay.
///     `RenewTournamentCredential` gains a `rotation_nonce` field
///     (`#[serde(default)]`, optional) — the "a lobby field is added" trigger.
///     `renew_credential` used to mint a new secret, commit it, and invalidate
///     the old one atomically, so a renewal reply lost after the commit stranded
///     the holder on a dead, unrenewable secret (the #8782 \[HIGH\]). Now a
///     rotation from the current secret records the secret it superseded beside
///     that nonce, and a retry presenting the superseded secret WITH the same
///     nonce REPLAYS the already-committed secret instead of minting a second one
///     — so a lost reply is recoverable, while a superseded secret alone (a
///     wrong or absent nonce) can neither mint nor obtain a credential, keeping
///     the authority with its legitimate holder rather than allowing a takeover.
///     Purely ADDITIVE, so [`MIN_SUPPORTED_LOBBY_PROTOCOL`] does **not** move:
///     the field is optional (a frame omitting it deserializes to an empty
///     nonce, which can only mint from a current secret, never replay), only v9+
///     clients send this frame at all, and a pre-9 broker ignores the unknown
///     field. A v9-aware client additionally gates its PROACTIVE rotation on the
///     broker advertising >= 9 (a CLIENT-side floor,
///     `MIN_LOBBY_PROTOCOL_FOR_RECOVERABLE_ROTATION` in
///     `client/src/adapter/ws-adapter.ts`, the same shape as 6(c)'s
///     `MIN_LOBBY_PROTOCOL_FOR_DEFAULT_SCORING`), since replay recovery only
///     exists at or above this version. [`PROTOCOL_VERSION`] does not move: no
///     variant here carries `GameState`. (One unbroken paragraph on purpose —
///     see entry 5's note on the rustdoc indented-code-block trap.)
/// 8 — Tournament match structure: a per-event best-of choice. `CreateTournament`
///     gains `match_type: Option<MatchType>` (Bo1 / Bo3); `None` resolves to the
///     arity default (`Bo3` head-to-head, `Bo1` for pods — which are single-game
///     per MSTR), preserving pre-8 behaviour exactly. `TournamentSummary` gains
///     the resolved `match_type`, server → client. One field added, optional
///     (`#[serde(default)]`) — the "a lobby field is added" trigger and nothing
///     else. Purely ADDITIVE, so [`MIN_SUPPORTED_LOBBY_PROTOCOL`] does not move
///     and no client-side floor is needed: a client's `match_type` reaching a
///     pre-8 broker deserializes away as an unknown field (a silent capability
///     loss — the event runs Bo3 head-to-head as before — not a parse error),
///     and a pre-8 broker's summary omitting it is inert against a `JSON.parse`
///     client. This lets a 2-player event be Bo1 (e.g. single-game single
///     elimination); the broker's `validate_match_result` keys the reported
///     outcome shape on `match_type` (Bo1 ⇒ single winner, empty `game_wins`;
///     Bo3 ⇒ the completed 2-of-3 tally, head-to-head only).
///     [`PROTOCOL_VERSION`] does not move: no variant here carries `GameState`.
/// 7 — Tournament game-format label and an "automatic + N" round option. Three
///     fields are added, all `#[serde(default)]` and OPTIONAL, so this is the
///     "a lobby field is added" trigger and nothing else. (a)
///     `CreateTournament` gains `format: Option<GameFormat>` — a display label
///     for the event's format, mirroring the `format: Option<GameFormat>`
///     [`LobbyGame`] already carries — and (b) `plus_rounds: Option<u32>`,
///     which adds N to the bracket- and arity-derived default round count for
///     the "Swiss plus N" community shape (mutually exclusive with the existing
///     `total_rounds` override, rejected at validation). (c) [`TournamentSummary`]
///     gains `format: Option<GameFormat>`, server → client, so a browsing or
///     spectating client sees the resolved label without recomputing it. This
///     entry is one unbroken paragraph on purpose, for the reason entry 5 below
///     spells out — a blank `///` line before 4-space-indented prose is a
///     rustdoc code block. Purely ADDITIVE in BOTH directions, so
///     [`MIN_SUPPORTED_LOBBY_PROTOCOL`] does **not** move and — unlike 6(c) — no
///     client-side capability floor is needed. A new client's `format`/`plus_rounds`
///     reaching a pre-7 broker deserialize away as unknown fields (no enum here
///     sets `deny_unknown_fields`), so the event is created with no label and
///     the auto round count, a silent capability loss rather than a parse error.
///     A pre-7 broker's summary omitting `format` is inert against a new client
///     whose consumer is `JSON.parse`. [`PROTOCOL_VERSION`] does **not** move:
///     no variant here carries `GameState` or `GameAction`.
/// 6 — Broker-owned tournament action legality, broker-owned default scoring,
///     and expiring/rotating tournament credentials. Three triggers fire at
///     once and any one of them alone would be mandatory. (a) Two
///     [`LobbyClientMessage`]/[`LobbyServerMessage`] variants are added —
///     `RenewTournamentCredential` and `TournamentCredentialRenewed` — the
///     "a lobby variant is added" trigger. (b) [`PairingView`] gains a required
///     `report_gate` and [`TournamentSummary`] gains a required `open_actions`
///     and a required `scoring`, all three server → client, so the broker
///     rather than every client owns which affordances are legal and what an
///     event actually scores. (c) `CreateTournament::scoring` is RELAXED from a
///     required [`crate::tournament::ScoringPolicy`] to an optional one, with
///     `None` meaning "the broker applies `ScoringPolicy::default_for_arity`" —
///     the "a field type changed" trigger. `TournamentCreated` and
///     `TournamentJoined` additionally gain a required `expires_at_ms` beside
///     the token each already carried, because a credential that expires is
///     useless to a holder who cannot learn when. [`MIN_SUPPORTED_LOBBY_PROTOCOL`]
///     does **not** move, and the asymmetry between (b) and (c) is the reason
///     it does not have to. The server → client additions are inert against an
///     older client: the consumer is `JSON.parse`, which ignores unknown
///     fields, so nothing it already understood breaks. The client → broker
///     relaxation is NOT symmetric — a new client omitting `scoring` against a
///     pre-6 broker gets a hard `missing field` parse error, not a degrade —
///     but that direction is gated by a CLIENT-side capability floor
///     (`MIN_LOBBY_PROTOCOL_FOR_DEFAULT_SCORING` in
///     `client/src/adapter/ws-adapter.ts`), which keeps a below-floor client
///     sending an explicit policy, rather than by evicting the session here. A
///     broker floor move would evict every older client over a field they can
///     simply keep sending. [`PROTOCOL_VERSION`] does **not** move either: no
///     variant here carries `GameState` or `GameAction`.
/// 5 — Request-correlated settlement for the four GATED tournament actions.
///     Two [`LobbyServerMessage`] variants are added — `TournamentActionAck`
///     and `TournamentActionRejected` — which is the first of the four triggers
///     listed above and is what makes this bump mandatory. Both are
///     requester-only point replies carrying the [`TournamentRequestId`] the
///     caller minted, so a caller can tell its own outcome from an ambient
///     `TournamentUpdate` for the same tournament. `TournamentUpdate` itself is
///     deliberately unchanged: it is fanned out to every subscriber, and a
///     correlator on a broadcast would either be meaningless to all of them or
///     force a second, differently-shaped frame for the acting client.
///     `StartTournamentRound`, `ReportMatchResult`, `DropFromTournament` and
///     `EndTournament` each gain one optional `request_id`, with the same
///     `#[serde(default, skip_serializing_if = "Option::is_none")]` shape
///     `ClientHello::lobby_protocol_version` already uses in this enum. Purely
///     ADDITIVE in BOTH directions, which is why [`MIN_SUPPORTED_LOBBY_PROTOCOL`]
///     does **not** move: an old frame omitting the field deserializes to
///     `None` on a v5 broker, and a v5 frame carrying it deserializes cleanly on
///     a v4 broker because neither enum sets `deny_unknown_fields`. A `None`
///     correlator serializes to byte-identical output to today's, so an
///     uncorrelated caller sees no change on the wire at all. Finally,
///     [`PROTOCOL_VERSION`] does **not** move: no variant here carries
///     `GameState` or `GameAction`, so the lobby number is the one that
///     governs — the same rule the tournament set itself followed at 4, which
///     added twelve variants across three crates and moved only this constant.
///     (Written as one unbroken paragraph on purpose. A blank `///` line
///     followed by this 4-space indentation is an indented CODE block to
///     rustdoc, which then tries to compile the prose as a doctest.)
/// 4 — The tournament-organizer message set: seven [`LobbyClientMessage`]
///     variants (`CreateTournament`, `JoinTournament`, `GetTournament`,
///     `StartTournamentRound`, `ReportMatchResult`, `DropFromTournament`,
///     `EndTournament`) and five [`LobbyServerMessage`] variants
///     (`TournamentCreated`, `TournamentJoined`, `TournamentUpdate`,
///     `TournamentRemoved`, `TournamentListUpdate`). "A lobby variant is
///     added" is the first of the four triggers listed above, so this bump is
///     required by this constant's own documented policy.
///     Purely ADDITIVE, which is why [`MIN_SUPPORTED_LOBBY_PROTOCOL`] does
///     **not** move alongside it — the asymmetry with 2 is deliberate. Bump 2
///     retyped a field three existing carriers already held in both
///     directions, so a v1 peer could neither send nor interpret a frame it
///     routinely exchanged; only a floor move could say that out loud. Nothing
///     here changes any existing variant's shape. A v2 client keeps parsing
///     every frame it already understood, never sends a tournament variant,
///     and — for the broker → client half where `JSON.parse` validates nothing
///     — receives no tournament frame at all unless it first subscribed to a
///     surface it has no code for. Raising the floor would evict that entire
///     cohort's lobby session to protect it from messages it cannot receive.
///     On the client → broker half a v4-only tag reaching a v2 broker is
///     already answered per-frame by [`ParsedFrame::UnknownTag`], which is the
///     stated reason no upper bound exists either.
/// 3 — `FormatConfig` gained `default_deck_copy_limit` (see `PROTOCOL_VERSION`
///     50 for the full entry). Same three carriers as 2:
///     `CreateGameWithSettings` on [`LobbyClientMessage`] (client → broker),
///     `JoinTargetInfo` and `PeerInfo` on [`LobbyServerMessage`] (broker →
///     client). Unlike 2, this is a CAPABILITY bump, not a parse bump — the
///     field is `#[serde(default)]` and still deserializes cleanly on either
///     side — so [`MIN_SUPPORTED_LOBBY_PROTOCOL`] does NOT move: a v2 client
///     can still create/join a game, it just can't declare or observe a
///     non-default deck-copy-limit override, silently getting the fail-closed
///     `UpTo(1)` fallback instead of the format's real default. That is a
///     capability loss, not a broken session — the same shape as
///     `PROTOCOL_VERSION`'s own capability-bump entries (24, 50), not this
///     file's own entry 2.
/// 2 — `FormatConfig::deck_size` changed from a bare `u16` to the adjacently
///     tagged `DeckSizeRule` — a field TYPE change, one of the four triggers
///     listed above.
///     Three lobby carriers hold a `FormatConfig`, in both directions:
///     `CreateGameWithSettings` on [`LobbyClientMessage`] (client → broker),
///     and `JoinTargetInfo` and `PeerInfo` on [`LobbyServerMessage`]
///     (broker → client). The client → broker one fails LOUDLY: serde refuses
///     a bare integer for an adjacently tagged enum, so the frame is reported
///     as [`ParsedFrame::Malformed`]. The two broker → client carriers cannot
///     fail at all — the browser deserializes them with `JSON.parse`, which
///     validates nothing, and the TypeScript declaration is erased at
///     runtime. That asymmetry is WHY a version number is the only available
///     signal here: on the broker → client half no per-frame check exists to
///     reject a stale shape.
///     What the paired floor move evicts: the entire lobby session of every
///     client built against lobby version 1 — hosting, browsing and joining
///     alike — even though exactly one `LobbyClientMessage` variant actually
///     carries a `FormatConfig` and the rest would still have parsed. It
///     migrates nothing and does not make such a client work; it converts a
///     mid-session create-game failure — and, on the join path, a `deck_size`
///     in a shape that build cannot interpret and that no per-frame check on
///     that direction can reject — into one legible handshake refusal.
/// 1 — Initial lobby-owned version, covering the `LobbyClientMessage` /
///     `LobbyServerMessage` variant sets, unchanged since #1880.
pub const LOBBY_PROTOCOL_VERSION: u32 = crate::protocol_versions::LOBBY_PROTOCOL_VERSION;

/// Lowest [`LOBBY_PROTOCOL_VERSION`] a broker accepts from a client.
///
/// There is deliberately **no upper bound**. A client newer than the broker can
/// only fail by sending a lobby variant this broker does not know, and
/// [`parse_lobby_client_message`] already answers that with an explicit
/// [`ParsedFrame::UnknownTag`] rejection scoped to the offending frame. That is
/// a loud, per-feature failure; refusing the whole connection instead evicts a
/// client over a variant it may never send.
///
/// The LOWER bound exists for the opposite reason, and the cohort the sentence
/// above names is exactly the one it evicts. A client that only browses and
/// joins never sends `CreateGameWithSettings`, and every other
/// [`LobbyClientMessage`] variant it uses still parses — so on the client →
/// broker direction there is indeed little to refuse it over. But every
/// `JoinTargetInfo` and `PeerInfo` that cohort RECEIVES carries the same
/// [`FormatConfig`], on the direction where the deserializer is the browser's
/// `JSON.parse`. It is handed a `deck_size` whose shape its build cannot
/// interpret, nothing in that build reads the field, and a stale shape cannot
/// fail there — no per-frame rejection is possible on that half at all. That
/// absence of any other voice is the ground for the floor: the handshake is
/// the only place the mismatch can be said out loud. The upper bound stays
/// absent because [`ParsedFrame::UnknownTag`] is available there; the lower
/// bound exists because on the broker → client half nothing equivalent is.
pub const MIN_SUPPORTED_LOBBY_PROTOCOL: u32 =
    crate::protocol_versions::MIN_SUPPORTED_LOBBY_PROTOCOL;

/// Public-lobby view of a single registered game. Populated by the server,
/// never by clients. Field shape mirrors the pre-extraction
/// `server_core::protocol::LobbyGame` exactly for wire compatibility.
/// `PartialEq` is additive over the pre-extraction type — needed so the broker's
/// `Outbound`/`LobbyServerMessage` can derive it for order-sequence assertions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LobbyGame {
    pub game_code: String,
    pub host_name: String,
    pub created_at: u64,
    pub has_password: bool,
    /// Display string (e.g. `"0.1.11"`). Human-readable; not a compatibility gate.
    #[serde(default)]
    pub host_version: String,
    /// Git short-hash of the host's build. The compatibility gate — clients on
    /// a different commit cannot join because GameState / rules may have diverged.
    #[serde(default)]
    pub host_build_commit: String,
    /// Number of seats currently occupied (host + joined guests, including AI
    /// if present). Updated as players join/leave.
    #[serde(default)]
    pub current_players: u32,
    /// Configured seat count for this game. For 1v1 formats this is 2; for
    /// Commander it ranges 2–4.
    #[serde(default)]
    pub max_players: u32,
    /// Game format (Standard, Commander, etc.) — lets lobby UIs filter or
    /// badge the row. Optional because older persisted entries predate the
    /// field.
    #[serde(default)]
    pub format: Option<GameFormat>,
    /// Optional per-match label distinct from the host's player name. When
    /// set, lobby UIs render this as the row's primary title and the host's
    /// name as secondary metadata. `None` means "use the host's name".
    #[serde(default)]
    pub room_name: Option<String>,
    /// True when this room is P2P-brokered (host runs the engine). False for
    /// server-run rooms. Derived from `host_peer_id` presence at publish time.
    #[serde(default)]
    pub is_p2p: bool,
    /// True when the host enabled Sandbox mode. Populated from
    /// `format_config.allow_debug_actions`.
    #[serde(default)]
    pub is_sandbox: bool,
    /// True when the room is configured as ranked.
    #[serde(default)]
    pub is_ranked: bool,
    /// When present, this lobby entry is a draft pod rather than a
    /// constructed-play room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_metadata: Option<DraftLobbyMetadata>,
}

/// Metadata attached to a lobby entry when the room is a draft pod.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftLobbyMetadata {
    /// Three-letter set code (e.g. "MKM", "OTJ"). For cube drafts, set to
    /// `"custom-cube"`; see [`DraftLobbyMetadata::cube_name`] for the
    /// human-readable cube name.
    pub set_code: String,
    /// Draft kind label: "Quick", "Premier", "Traditional", "Sealed",
    /// "CommanderDraft", or "Winston". The field is a `String`, so adding a
    /// label is documentation only — the wire shape is transparent to it and
    /// no deserialization changes.
    ///
    /// This doc IS the registration: the field is a length-bounded `String`
    /// (`validation.rs`'s `MAX_DRAFT_KIND_LEN = 32`, no allowlist) whose
    /// producers are `format!("{:?}", …)` over the engine's `DraftKind`
    /// (`server-core/src/persist.rs`, `phase-server/src/main.rs`), so a new
    /// kind owes no producer edit. For the same reason
    /// [`LOBBY_PROTOCOL_VERSION`] correctly does NOT move for a new kind —
    /// no lobby variant's wire shape observes the label.
    pub draft_kind: String,
    /// Human-readable cube name when the pod is a cube draft. Absent for
    /// set drafts. Backward-compatible: `#[serde(default)]` accepts
    /// existing serialized records without the field; `skip_serializing_if`
    /// keeps the wire output byte-identical for set drafts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cube_name: Option<String>,
}

// ---------------------------------------------------------------------------
// Tournament wire views
// ---------------------------------------------------------------------------
//
// Projections of `crate::tournament`'s durable types onto the wire, populated
// by the server and never by clients — the same framing [`LobbyGame`] carries.
// They exist for exactly one reason: `TournamentMeta` and `TournamentPlayer`
// hold `organizer_token`/`player_token`, and those two secrets must never
// reach a client that does not already own them. Serializing the domain types
// directly would leak every player's token to every subscriber, so the token
// fields are dropped by construction here rather than by a
// `skip_serializing_if` a later edit could quietly remove.
//
// Domain types that carry no secret (`MatchArity`, `BracketShape`,
// `TournamentStatus`, `PairingOutcome`, `TournamentStanding`) are reused
// directly as field types rather than mirrored, so a change to one of them
// cannot leave a parallel wire copy behind.

/// One entrant, as any client may see them. The token-free half of
/// [`crate::tournament::TournamentPlayer`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerSummary {
    pub player_key: String,
    pub display_name: String,
    pub dropped: bool,
    /// Whether this entrant has submitted a deck for server-hosted play
    /// ([`crate::tournament::TournamentManager::submit_deck`]) — a readiness flag
    /// the client renders (e.g. "deck submitted" / "deck needed"). Only the
    /// boolean crosses the wire: the deck itself is private and NEVER projected,
    /// so an opponent cannot see a decklist before the match.
    #[serde(default)]
    pub deck_submitted: bool,
}

impl From<&crate::tournament::TournamentPlayer> for PlayerSummary {
    fn from(player: &crate::tournament::TournamentPlayer) -> Self {
        Self {
            player_key: player.player_key.clone(),
            display_name: player.display_name.clone(),
            dropped: player.dropped,
            deck_submitted: player.deck.is_some(),
        }
    }
}

/// One pairing, with its seats resolved from bare `player_key`s to full
/// [`PlayerSummary`]s so a client can render it without a second lookup.
///
/// `players` is a `Vec`, not a `player_a`/`player_b` pair: the same shape
/// carries a head-to-head pairing, a full or short pod at any
/// [`crate::tournament::MatchArity`], and a one-seat bye.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingView {
    pub id: crate::tournament::PairingId,
    pub round: u32,
    pub players: Vec<PlayerSummary>,
    /// `None` while the pairing is still pending.
    pub outcome: Option<crate::tournament::PairingOutcome>,
    /// Whether the broker would accept a report for this pairing from a
    /// correctly credentialed, seated, non-dropped entrant — every conjunct of
    /// [`crate::tournament::TournamentManager::report_result`]'s gate that does
    /// not depend on who is asking, computed by the single authority
    /// [`crate::tournament::TournamentMeta::report_gate`].
    ///
    /// The authorization conjuncts are deliberately absent and cannot be here:
    /// this view rides `TournamentUpdate`, one payload fanned to every
    /// subscriber, so a per-viewer answer would be broadcast to everyone. A
    /// client composes this server-provided fact with its own credential map;
    /// it re-derives no rule.
    pub report_gate: crate::tournament::ReportGate,
    /// The code of the live server-hosted game serving this pairing, or `None`
    /// when no game hosts it. Carries no secret: both seats share the code,
    /// and a code names a room without granting entry. Entry is a seat
    /// credential delivered only by a point reply to the seated entrant's own
    /// authenticated `ClaimHostedSeat`, never by this broadcast view.
    ///
    /// The tournament core is `game_code`-free by design, so
    /// [`TournamentView::from`] always projects `None`. A Full server owns the
    /// pairing-to-game binding and fills this field on every view it sends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_code: Option<String>,
}

/// One row of the tournament list — enough to render a lobby listing without
/// fetching the full [`TournamentView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TournamentSummary {
    pub code: String,
    pub name: String,
    pub arity: crate::tournament::MatchArity,
    pub bracket: crate::tournament::BracketShape,
    pub status: crate::tournament::TournamentStatus,
    /// **Active** entrants — `TournamentMeta::active_player_count`, not
    /// `players.len()`. A listing answers "how many players are still in this
    /// event", which is what a browsing client is deciding on; a dropped
    /// player is not one of them. [`TournamentView::players`] still carries
    /// every registered entrant, dropped ones included, so the detail view
    /// never loses history this row summarizes away.
    pub player_count: u32,
    pub current_round: u32,
    /// The scheduled length, read through
    /// [`crate::tournament::TournamentMeta::total_rounds`] — the single
    /// authority that resolves the organizer override, the latched default,
    /// and the live default in that order.
    pub total_rounds: u32,
    pub created_at: u64,
    /// The RESOLVED scoring policy this event is actually scored under —
    /// either the organizer's explicit choice or
    /// [`crate::tournament::ScoringPolicy::default_for_arity`] applied by the
    /// broker when `CreateTournament::scoring` was omitted.
    ///
    /// Sent back concrete for the same reason `total_rounds` above is: once
    /// the broker owns the default, an organizer who omitted one could not
    /// otherwise see what their event scores, and a client that recomputed it
    /// would be the duplicated rule this field exists to delete.
    pub scoring: crate::tournament::ScoringPolicy,
    /// Which tournament-scoped gated actions the broker would currently admit
    /// from a correctly credentialed actor, computed by the single authority
    /// [`crate::tournament::TournamentMeta::open_actions`].
    ///
    /// A SET over one typed axis rather than three sibling `can_*: bool`
    /// fields. Reporting is deliberately absent: its gate is pairing-scoped and
    /// lives on [`PairingView::report_gate`]. Like that field this is
    /// viewer-INdependent — the authorization conjuncts cannot ride a frame
    /// fanned to every subscriber.
    ///
    /// It lives on the summary rather than on [`TournamentView`] so the
    /// tournament LIST page can gate its affordances off the same field without
    /// fetching a full view, and because the summary already carries `status`,
    /// `current_round` and `total_rounds` — the very inputs the gate reads.
    pub open_actions: std::collections::BTreeSet<crate::tournament::TournamentAction>,
    /// The event's game format, a display label only (Standard, Commander, …).
    /// `None` when the organizer named none. Mirrors [`LobbyGame::format`]: the
    /// tournament never touches `GameState`, so it carries the `GameFormat`
    /// label rather than a full [`FormatConfig`], and enforces no deck legality.
    /// Additive in lobby protocol 7; absent from a pre-7 broker's summary.
    #[serde(default)]
    pub format: Option<GameFormat>,
    /// The RESOLVED match structure (Bo1 / Bo3) this event runs — the organizer's
    /// explicit choice or the arity default the broker applied. Bo3 only ever
    /// appears at head-to-head; pods are always Bo1 (single-game per MSTR).
    /// Additive in lobby protocol 8; absent from a pre-8 broker's summary.
    #[serde(default)]
    pub match_type: MatchType,
}

impl From<&crate::tournament::TournamentMeta> for TournamentSummary {
    fn from(meta: &crate::tournament::TournamentMeta) -> Self {
        Self {
            code: meta.code.clone(),
            name: meta.name.clone(),
            arity: meta.arity,
            bracket: meta.bracket,
            status: meta.status,
            player_count: meta.active_player_count(),
            current_round: meta.current_round,
            total_rounds: meta.total_rounds(),
            created_at: meta.created_at,
            scoring: meta.scoring,
            open_actions: meta.open_actions(),
            format: meta.format,
            match_type: meta.match_type,
        }
    }
}

/// The full detail view of one tournament: its summary row plus every
/// registered entrant, the complete pairing history, and the standings
/// recomputed fresh from that history.
///
/// `players`/`pairings` map 1:1 from
/// [`crate::tournament::TournamentMeta::players`]/`.pairings` — a full view,
/// never a filtered subset. Dropped players stay listed (their `dropped` flag
/// is the distinction a client renders), and every round's pairings stay
/// present, because the standings are only interpretable against the history
/// that produced them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TournamentView {
    pub summary: TournamentSummary,
    pub players: Vec<PlayerSummary>,
    pub pairings: Vec<PairingView>,
    pub standings: Vec<crate::tournament::TournamentStanding>,
}

impl From<&crate::tournament::TournamentMeta> for TournamentView {
    fn from(meta: &crate::tournament::TournamentMeta) -> Self {
        let player_summary = |key: &String| {
            meta.player(key)
                .map(PlayerSummary::from)
                .unwrap_or_else(|| {
                    // A pairing seat naming a player the field does not hold is
                    // unreachable through `TournamentManager` (pairings are built
                    // from the standings order, itself derived from `players`).
                    // Rendering the bare key rather than dropping the seat keeps a
                    // corrupted snapshot legible instead of silently shrinking a
                    // pairing to fewer seats than it was played with.
                    PlayerSummary {
                        player_key: key.clone(),
                        display_name: key.clone(),
                        dropped: false,
                        deck_submitted: false,
                    }
                })
        };
        Self {
            summary: TournamentSummary::from(meta),
            players: meta.players.iter().map(PlayerSummary::from).collect(),
            pairings: meta
                .pairings
                .iter()
                .map(|pairing| PairingView {
                    id: pairing.id,
                    round: pairing.round,
                    players: pairing.players.iter().map(player_summary).collect(),
                    outcome: pairing.outcome.clone(),
                    report_gate: meta.report_gate(pairing),
                    game_code: None,
                })
                .collect(),
            standings: meta.standings(),
        }
    }
}

/// One format's waiting-player count, broadcast in `QueueUpdate`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueueFormatCount {
    pub format: GameFormat,
    pub waiting: u32,
}

/// Public view of a matched pair. Carries no secret: `host_claim_token`
/// lives only in `QueueManager` and in the host's private `QueueJoined` reply.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueueMatchView {
    pub pair_id: String,
    pub format: GameFormat,
    pub host_queue_id: String,
    pub guest_queue_id: String,
    pub host_name: String,
    pub guest_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_code: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QueueCancelReason {
    OpponentLeft,
    Expired,
}

/// The lobby subset of `server_core::protocol::ClientMessage`. Wire-compatible:
/// the `type`/`data` tags and field shapes match the canonical enum exactly.
///
/// Deserialize incoming frames with [`parse_lobby_client_message`], NOT a bare
/// `serde_json::from_str` — that routes unknown tags to the reject path.
/// (No `PartialEq`: `DeckData` is not `PartialEq`, matching the canonical
/// `ClientMessage`, which is also not `PartialEq`.)
// clippy::large_enum_variant: `CreateGameWithSettings` is the outlier. This
// enum is a short-lived per-frame deserialize target that is matched and
// destructured at once, never stored or queued, so boxing that variant's fields
// buys nothing but call-site churn. (Same allow as the canonical
// `ClientMessage`; this subset's variant balance trips the lint on its own.)
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum LobbyClientMessage {
    ClientHello {
        client_version: String,
        build_commit: String,
        protocol_version: u32,
        /// The client's [`LOBBY_PROTOCOL_VERSION`]. `None` from clients built
        /// before the lobby owned its own version; those fall back to the
        /// `protocol_version` window. Additive and optional, so an older broker
        /// ignores it and an older client omits it — no `PROTOCOL_VERSION` bump
        /// is required for either direction to keep parsing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lobby_protocol_version: Option<u32>,
    },
    SubscribeLobby,
    UnsubscribeLobby,
    JoinQueue {
        format: GameFormat,
        display_name: String,
        /// Instance default true: only match a deck with no Universes Beyond
        /// cards (deck-contents matching, not a queue key). False = UB opt-in.
        #[serde(default = "default_true", skip_serializing_if = "is_true")]
        only_face_no_ub: bool,
        /// Whether this player's active deck contains a Universes Beyond card.
        #[serde(default, skip_serializing_if = "is_false")]
        deck_has_ub: bool,
    },
    LeaveQueue,
    ClaimQueueMatch {
        pair_id: String,
        claim_token: String,
        game_code: String,
    },
    CreateGameWithSettings {
        deck: DeckData,
        display_name: String,
        public: bool,
        password: Option<String>,
        timer_seconds: Option<u32>,
        #[serde(default = "default_player_count")]
        player_count: u8,
        #[serde(default)]
        match_config: MatchConfig,
        /// Relayed to the host's build only, so decoded as the host's engine wrote it.
        #[serde(
            default,
            deserialize_with = "FormatConfig::deserialize_recorded_option"
        )]
        format_config: Option<FormatConfig>,
        #[serde(default)]
        room_name: Option<String>,
        #[serde(default)]
        host_peer_id: Option<String>,
        #[serde(default)]
        draft_metadata: Option<DraftLobbyMetadata>,
        #[serde(default = "default_true")]
        start_when_full: bool,
        #[serde(default)]
        ranked: bool,
        /// Room code pre-minted by a caller (the Discord LFG bot) that the host
        /// claims instead of a broker-minted one; `None` keeps broker minting.
        /// Added in lobby protocol 10. A pre-10 broker ignores it and mints its
        /// own, which the client detects as `GameCreated.game_code != requested`.
        #[serde(default)]
        requested_code: Option<String>,
    },
    JoinGameWithPassword {
        game_code: String,
        deck: DeckData,
        display_name: String,
        password: Option<String>,
        #[serde(default)]
        reservation_token: Option<String>,
    },
    LookupJoinTarget {
        game_code: String,
        password: Option<String>,
        #[serde(default)]
        reserve: bool,
        #[serde(default)]
        display_name: Option<String>,
        #[serde(default)]
        release_reservation_token: Option<String>,
    },
    Ping {
        timestamp: u64,
    },
    UpdateLobbyMetadata {
        game_code: String,
        current_players: u8,
        max_players: u8,
        #[serde(default)]
        consumed_reservation_tokens: Vec<String>,
    },
    UnregisterLobby {
        game_code: String,
    },

    // --- Tournament organizer (lobby protocol 4) --------------------------
    //
    // Authority on every gated variant below is the TOKEN carried in the
    // payload, compared against the stored `organizer_token`/`player_token` —
    // never the socket's `ConnState`. That is the whole point of the model:
    // closing and reopening a connection must not cost an organizer their
    // event or a player their standing.
    /// Create a tournament. The broker mints the code and the
    /// `organizer_token`; the client chooses only the shape.
    CreateTournament {
        name: String,
        arity: crate::tournament::MatchArity,
        /// Organizer override for the match-point scoring policy. `None` uses
        /// the arity-derived default
        /// ([`crate::tournament::ScoringPolicy::default_for_arity`]), applied
        /// by the broker and sent back resolved on
        /// [`TournamentSummary::scoring`] — the same shape `total_rounds`
        /// below already has, for the same reason: the rule belongs to the
        /// broker, and a client that computed it would be a second copy of it.
        ///
        /// `#[serde(default)]` is redundant on an `Option` — serde already
        /// defaults a missing one to `None` — and is written anyway because
        /// every other optional field in this enum carries it and consistency
        /// in a wire contract is worth more than terseness. It is not
        /// load-bearing.
        #[serde(default)]
        scoring: Option<crate::tournament::ScoringPolicy>,
        bracket: crate::tournament::BracketShape,
        /// Organizer override for the scheduled round count, an EXACT count that
        /// wins outright. `None` uses the bracket- and arity-selected default.
        /// Mutually exclusive with `plus_rounds` below — supplying both is
        /// rejected at [`crate::validation`].
        #[serde(default)]
        total_rounds: Option<u32>,
        /// "Automatic + N": add N to the bracket- and arity-derived default
        /// round count (the "Swiss plus N" community shape). `None` adds
        /// nothing. Kept a separate field from `total_rounds` rather than folded
        /// into it because the broker still owns the base default — a client
        /// that resolved `default + N` itself would be the recomputed rule the
        /// resolver exists to keep server-side. Additive in lobby protocol 7.
        #[serde(default)]
        plus_rounds: Option<u32>,
        /// The event's game-format label (Standard, Commander, …), sent back
        /// resolved on [`TournamentSummary::format`]. Display metadata only: the
        /// tournament never touches `GameState` and enforces no deck legality.
        /// `None` names no format. Additive in lobby protocol 7.
        #[serde(default)]
        format: Option<GameFormat>,
        /// The match structure (Bo1 / Bo3). `None` resolves to the arity default
        /// ([`crate::tournament::default_match_type`]: Bo3 head-to-head, Bo1 for
        /// pods, which are single-game per MSTR), sent back resolved on
        /// [`TournamentSummary::match_type`]. An explicit `Bo3` at an arity other
        /// than head-to-head is rejected at create time (Bo3 is inherently
        /// 2-player). Additive in lobby protocol 8.
        #[serde(default)]
        match_type: Option<MatchType>,
    },
    /// Register as an entrant. `player_key` is **client-supplied** and opaque
    /// to the broker — the stable per-entrant identity, following
    /// `host_peer_id`'s precedent. The `player_token` that authorizes this
    /// entrant's later actions is minted by the broker in reply.
    JoinTournament {
        code: String,
        player_key: String,
        display_name: String,
    },
    /// Read one tournament's current view. Ungated: a tournament is public
    /// once its code is known, exactly like a lobby listing.
    GetTournament {
        code: String,
    },
    /// Player-gated: ask for the seat credential of the presenting entrant's
    /// live server-hosted game. The broker authenticates `player_token` and
    /// resolves it to the entrant. It never takes the entrant's identity from
    /// the payload, so no one can claim another entrant's seat. A Full server
    /// answers with a point reply carrying the credential. A claim that was
    /// dispatched and not granted is answered with
    /// [`LobbyServerMessage::HostedSeatRefused`]; one whose fields fail their
    /// bounds is answered before dispatch with
    /// [`LobbyServerMessage::TournamentActionRejected`]. Both echo `request_id`.
    /// The credential is a secret, so it never rides a broadcast.
    ClaimHostedSeat {
        code: String,
        player_token: String,
        /// This caller's [`TournamentRequestId`], echoed on the grant and on
        /// every refusal, so two claims in flight on one socket, or a retry
        /// after an abandoned claim, each settle on their own answer.
        /// Required, unlike the gated actions' optional correlator: the
        /// claim was introduced correlated, so no uncorrelated caller exists.
        request_id: TournamentRequestId,
    },
    /// Organizer-gated: pair the next round.
    StartTournamentRound {
        code: String,
        organizer_token: String,
        /// This caller's [`TournamentRequestId`]. `None` from clients built
        /// before the lobby correlated its gated actions; those are answered
        /// exactly as before — broadcast only, no ack. Additive and optional,
        /// so an older broker ignores it and an older client omits it — no
        /// `PROTOCOL_VERSION` bump is required for either direction to keep
        /// parsing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<TournamentRequestId>,
    },
    /// Player-gated: report a played pairing's result. The token must belong
    /// to a player seated in THIS pairing, not merely to some entrant.
    ReportMatchResult {
        code: String,
        pairing_id: crate::tournament::PairingId,
        player_token: String,
        outcome: crate::tournament::PodOutcome,
        /// This caller's [`TournamentRequestId`]. See
        /// [`LobbyClientMessage::StartTournamentRound`] — same additive,
        /// optional shape, same `None`-means-uncorrelated meaning.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<TournamentRequestId>,
    },
    /// Player-gated: submit (or resubmit) the token owner's deck for
    /// server-hosted play. Held privately on the entrant until the server spawns
    /// their pairing's table; the tournament enforces no deck legality. The token
    /// need only belong to a seated, non-dropped entrant (not to any particular
    /// pairing) — a deck is per-event, not per-pairing.
    SubmitTournamentDeck {
        code: String,
        player_token: String,
        deck: DeckData,
        /// This caller's [`TournamentRequestId`]. See
        /// [`LobbyClientMessage::StartTournamentRound`] — same additive,
        /// optional shape, same `None`-means-uncorrelated meaning.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<TournamentRequestId>,
    },
    /// Player-gated: drop the token's owner from the event.
    DropFromTournament {
        code: String,
        player_token: String,
        /// This caller's [`TournamentRequestId`]. See
        /// [`LobbyClientMessage::StartTournamentRound`] — same additive,
        /// optional shape, same `None`-means-uncorrelated meaning.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<TournamentRequestId>,
    },
    /// Organizer-gated: freeze the event as `Completed`.
    EndTournament {
        code: String,
        organizer_token: String,
        /// This caller's [`TournamentRequestId`]. See
        /// [`LobbyClientMessage::StartTournamentRound`] — same additive,
        /// optional shape, same `None`-means-uncorrelated meaning.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<TournamentRequestId>,
    },

    // --- Credential rotation (lobby protocol 6) ---------------------------
    /// Token-gated: rotate the presented credential and answer with a fresh
    /// one. The only way a holder recovers from
    /// [`crate::tournament::TOURNAMENT_CREDENTIAL_TTL_MS`] elapsing without
    /// re-earning its authority from scratch.
    ///
    /// Carries **no** [`TournamentRequestId`]: it is not one of the four gated
    /// ACTIONS, and its reply is already a distinguishable point reply naming
    /// the code and role it answers for. See
    /// [`LobbyClientMessage::tournament_request_id`], where it answers `None`.
    ///
    /// `role` is the [`crate::tournament::TournamentRole`] axis rather than two
    /// sibling `RenewOrganizerCredential` / `RenewPlayerCredential` variants,
    /// per "parameterize, don't proliferate".
    RenewTournamentCredential {
        code: String,
        role: crate::tournament::TournamentRole,
        /// The credential being rotated. Either the live CURRENT secret (mints a
        /// fresh one) or the secret a prior rotation superseded (replays that
        /// rotation, with `rotation_nonce`); an expired one is refused either way.
        token: String,
        /// The client-minted, per-attempt nonce that makes rotation recoverable
        /// yet safe from takeover. A first attempt sends a fresh nonce and mints;
        /// a RETRY after a lost reply re-sends the SAME nonce with the SAME
        /// (now-superseded) `token`, and the broker replays the already-committed
        /// secret instead of minting a second one
        /// ([`crate::tournament::TournamentCredential::renew`]). A superseded
        /// token WITHOUT the matching nonce cannot mint or replay — that is what
        /// stops a stolen superseded secret becoming a fresh authority.
        ///
        /// `#[serde(default)]` for wire tolerance: an empty nonce simply never
        /// matches a stored rotation record, so it can only mint from a current
        /// secret, never replay. Only v9+ clients send this frame at all.
        #[serde(default)]
        rotation_nonce: String,
    },
}

impl LobbyClientMessage {
    /// This frame's gated-action correlator, if it carries one.
    ///
    /// Exhaustive by construction — no wildcard arm — so a future gated variant
    /// that forgets a correlator is visible here as a compile error rather than
    /// silently uncorrelated. Every non-gated variant answers `None` because it
    /// has no correlator to carry, which is the same answer a gated variant
    /// sent by a pre-correlation client gives; the two are indistinguishable by
    /// design, since both mean "there is nothing to correlate a reply to".
    pub fn tournament_request_id(&self) -> Option<TournamentRequestId> {
        match self {
            Self::StartTournamentRound { request_id, .. }
            | Self::ReportMatchResult { request_id, .. }
            | Self::SubmitTournamentDeck { request_id, .. }
            | Self::DropFromTournament { request_id, .. }
            | Self::EndTournament { request_id, .. } => *request_id,
            // A seat claim is always correlated, so a refusal before dispatch
            // (the bounds guard) settles that claim and no other.
            Self::ClaimHostedSeat { request_id, .. } => Some(*request_id),
            Self::ClientHello { .. }
            | Self::SubscribeLobby
            | Self::UnsubscribeLobby
            | Self::JoinQueue { .. }
            | Self::LeaveQueue
            | Self::ClaimQueueMatch { .. }
            | Self::CreateGameWithSettings { .. }
            | Self::JoinGameWithPassword { .. }
            | Self::LookupJoinTarget { .. }
            | Self::Ping { .. }
            | Self::UpdateLobbyMetadata { .. }
            | Self::UnregisterLobby { .. }
            | Self::CreateTournament { .. }
            | Self::JoinTournament { .. }
            // Credential rotation is token-gated but is not one of the four
            // correlated gated ACTIONS: it mutates no tournament state, and
            // its `TournamentCredentialRenewed` reply is already a point reply
            // naming the code and role it answers for, so there is nothing an
            // ambient broadcast could be confused with.
            | Self::RenewTournamentCredential { .. }
            | Self::GetTournament { .. } => None,
        }
    }
}

fn default_player_count() -> u8 {
    2
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

/// The lobby subset of `server_core::protocol::ServerMessage`. Includes the
/// point-reply variants (`ServerHello`, `GameCreated`, `PeerInfo`,
/// `JoinTargetInfo`, `Error`, `Pong`, `PasswordRequired`) AND the fan-out
/// variants (`LobbyUpdate`, `LobbyGame{Added,Updated,Removed}`, `PlayerCount`).
/// Wire-compatible with the canonical enum.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", content = "data")]
pub enum LobbyServerMessage {
    ServerHello {
        server_version: String,
        build_commit: String,
        protocol_version: u32,
        mode: ServerMode,
        /// This broker's [`LOBBY_PROTOCOL_VERSION`]. Advertised alongside — not
        /// instead of — `protocol_version`, which older clients still gate on
        /// and which therefore must keep tracking the full-game constant.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lobby_protocol_version: Option<u32>,
        /// True when this broker implements the queue message set. Additive and
        /// optional: older brokers omit it, older clients ignore it. Omitted
        /// when false so queue-less hellos stay byte-identical to the old shape.
        #[serde(default, skip_serializing_if = "is_false")]
        queue_enabled: bool,
    },
    GameCreated {
        game_code: String,
        player_token: String,
    },
    Error {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<ServerErrorCode>,
    },
    LobbyUpdate {
        games: Vec<LobbyGame>,
    },
    LobbyGameAdded {
        game: LobbyGame,
    },
    LobbyGameUpdated {
        game: LobbyGame,
    },
    LobbyGameRemoved {
        game_code: String,
    },
    PlayerCount {
        count: u32,
    },
    QueueJoined {
        queue_id: String,
        claim_token: String,
        format: GameFormat,
    },
    QueueUpdate {
        queues: Vec<QueueFormatCount>,
    },
    QueueMatched {
        pair: QueueMatchView,
    },
    QueuePairCancelled {
        pair_id: String,
        reason: QueueCancelReason,
    },
    PasswordRequired {
        game_code: String,
    },
    JoinTargetInfo {
        game_code: String,
        is_p2p: bool,
        #[serde(default)]
        format_config: Option<FormatConfig>,
        #[serde(default)]
        match_config: MatchConfig,
        player_count: u8,
        filled_seats: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reservation_token: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reservation_expires_at_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        draft_metadata: Option<DraftLobbyMetadata>,
    },
    Pong {
        timestamp: u64,
    },
    PeerInfo {
        game_code: String,
        host_peer_id: String,
        #[serde(default)]
        format_config: Option<FormatConfig>,
        #[serde(default)]
        match_config: MatchConfig,
        player_count: u8,
        filled_seats: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reservation_token: Option<String>,
    },

    // --- Tournament organizer (lobby protocol 4) --------------------------
    //
    // `TournamentCreated`/`TournamentJoined` are the ONLY two variants that
    // carry a token, and both are point replies to the caller who just earned
    // it. Every broadcast variant below carries a [`TournamentView`] or
    // [`TournamentSummary`], neither of which has a token field to leak.
    /// Point reply to `CreateTournament`. Carries the minted `organizer_token`
    /// — never broadcast.
    TournamentCreated {
        code: String,
        organizer_token: String,
        /// When `organizer_token` stops being accepted, in epoch
        /// milliseconds. Rides the reply that MINTS the credential because
        /// that is the only frame that can carry it: a
        /// [`TournamentSummary`]/[`TournamentView`] is fanned to every
        /// subscriber and an expiry is per-holder by definition, so without
        /// this field a holder would have to mirror the server's TTL constant
        /// locally or fire a renewal round trip after every create.
        expires_at_ms: u64,
        view: TournamentView,
    },
    /// Point reply to `JoinTournament`. Carries this entrant's minted
    /// `player_token` — never broadcast.
    TournamentJoined {
        code: String,
        player_token: String,
        /// When `player_token` stops being accepted, in epoch milliseconds.
        /// Same reasoning as [`LobbyServerMessage::TournamentCreated`]'s.
        expires_at_ms: u64,
        view: TournamentView,
    },
    /// One tournament's detail view changed. Also the point reply to
    /// `GetTournament`.
    TournamentUpdate {
        code: String,
        view: TournamentView,
    },
    /// A tournament record is gone (a stale `Registration`, or a terminal
    /// event past its retention window).
    TournamentRemoved {
        code: String,
    },
    /// The full list of tournaments this broker holds. Emitted once per
    /// list-affecting change, and once on `SubscribeLobby`.
    TournamentListUpdate {
        tournaments: Vec<TournamentSummary>,
    },
    /// Requester-only acknowledgement of one gated tournament action. Carries
    /// the [`TournamentRequestId`] the caller minted, so a caller can tell its
    /// own outcome from an ambient `TournamentUpdate` for the same tournament —
    /// which may come from another participant, from this caller's own
    /// concurrent `GetTournament`, or from the reaper.
    ///
    /// Sent `ToSelf`, never fanned out: the correlator is meaningless to every
    /// other subscriber. It carries **no token** — the caller already holds the
    /// one that authorized the action — so unlike `TournamentCreated` /
    /// `TournamentJoined` this point reply has nothing to leak.
    TournamentActionAck {
        request_id: TournamentRequestId,
        code: String,
        view: TournamentView,
    },
    /// Requester-only refusal of one gated tournament action, carrying the
    /// caller's own [`TournamentRequestId`].
    ///
    /// One refusal shape, not the result/rejected/failed trio the full-game
    /// surface uses: the lobby draws no distinction between an engine rejection
    /// DTO and an operational failure — every refusal here is prose from one
    /// `fn error` — so importing that split would be proliferation. Carries no
    /// token and no view.
    TournamentActionRejected {
        request_id: TournamentRequestId,
        message: String,
    },

    // --- Credential rotation (lobby protocol 6) ---------------------------
    /// Point reply to `RenewTournamentCredential`, carrying the FRESHLY MINTED
    /// secret that replaces the presented one — never broadcast, and the third
    /// variant in this enum that carries a token.
    ///
    /// Rotation rather than extension: the presented secret stops being
    /// accepted the instant this is sent.
    TournamentCredentialRenewed {
        code: String,
        role: crate::tournament::TournamentRole,
        token: String,
        /// When `token` stops being accepted, in epoch milliseconds. Strictly
        /// greater than the replaced credential's whenever the clock has moved,
        /// because the new expiry is measured from now rather than echoed.
        expires_at_ms: u64,
    },

    // --- Hosted seat delivery (hosted-matches 2c) -------------------------
    /// Point reply refusing a `ClaimHostedSeat`: the credential was not
    /// accepted, the entrant has no live hosted game, or this server does not
    /// host tournament games. Carries no token. The grant counterpart,
    /// `HostedSeatGranted`, is a full-game `ServerMessage`, because its seat
    /// credential is bound to a Full session identity that this crate does not
    /// model.
    HostedSeatRefused {
        /// The refused claim's own [`TournamentRequestId`].
        request_id: TournamentRequestId,
        code: String,
        reason: String,
    },
}

impl LobbyServerMessage {
    pub fn error(message: impl Into<String>) -> Self {
        Self::Error {
            message: message.into(),
            code: None,
        }
    }

    pub fn error_with_code(code: ServerErrorCode, message: impl Into<String>) -> Self {
        Self::Error {
            message: message.into(),
            code: Some(code),
        }
    }
}

/// Prose for a [`ServerErrorCode::CodeInUse`] refusal, shared by the lobby
/// broker and the Full-mode server. It deliberately avoids "not found", "full"
/// and "password": legacy clients classify errors by substring
/// (`brokerClient.ts` `classifyError`), and a held code is none of those.
pub fn code_in_use_message(game_code: &str) -> String {
    format!("Game code {game_code} is already in use")
}

/// Advertised role of the server. Mirrors `server_core::protocol::ServerMode`
/// exactly (same variants, same serde shape) so `ServerHello` is wire-identical.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerMode {
    Full,
    LobbyOnly,
}

/// Two-stage parse envelope: pull the `type` tag and keep `data` as raw JSON,
/// so an unrecognized tag can be rejected explicitly rather than failing the
/// whole parse (or, worse, collapsing into a magic variant via the
/// `#[serde(other)]` mechanism that is invalid on adjacently-tagged enums).
#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(rename = "type")]
    tag: String,
    #[serde(borrow)]
    data: Option<&'a serde_json::value::RawValue>,
}

/// Outcome of parsing an incoming lobby frame.
#[derive(Debug)]
pub enum ParsedFrame {
    /// A recognized lobby message. Boxed because `LobbyClientMessage` is far
    /// larger than the string variants (clippy `large_enum_variant`).
    Message(Box<LobbyClientMessage>),
    /// The frame was malformed JSON, a recognized tag whose `data` failed to
    /// deserialize, or a well-formed frame whose field values exceeded the
    /// bounds in [`crate::validation`]. Carries a human-readable reason for the
    /// `Error` reply.
    Malformed(String),
    /// A fully-deserialized, correlated tournament action whose field values
    /// failed validation. Unlike [`Self::Malformed`] — a bare `Error` the
    /// correlated client authority ignores — this carries the request id so the
    /// shell answers with a correlated `TournamentActionRejected`, settling the
    /// client's pending request instead of leaving it to time out. Two frames
    /// take this path: a correlated `SubmitTournamentDeck`, whose `DeckData` can
    /// legitimately approach the per-list caps (an uncorrelated `None` one keeps
    /// [`Self::Malformed`]), and `ClaimHostedSeat`, which is always correlated
    /// and settles on nothing else. This mirrors the
    /// native boundary's split in `server_core::wire_rejection_message`.
    RejectedTournamentAction {
        request_id: TournamentRequestId,
        reason: String,
    },
    /// The frame's `type` is not a known lobby tag. The shell routes this to
    /// the same reject path as a mode-disabled message.
    UnknownTag(String),
}

/// The set of `type` tags this broker recognizes. Kept as a function (not a
/// const slice match) so it stays trivially in sync with the enum variants —
/// every arm of [`deserialize_variant`] has a matching entry here.
///
/// **This gate is NOT compile-checked.** Unlike the exhaustive `match`es over
/// [`LobbyClientMessage`] elsewhere in this crate, a variant added to the enum
/// without an entry here still compiles — and then every frame carrying it is
/// answered [`ParsedFrame::UnknownTag`], as if a client had invented the tag.
/// `every_client_variant_tag_is_known` in this module's tests is the standing
/// guard: it asserts a representative frame for each variant round-trips
/// rather than enumerating the strings a second time.
fn is_known_lobby_tag(tag: &str) -> bool {
    matches!(
        tag,
        "ClientHello"
            | "SubscribeLobby"
            | "UnsubscribeLobby"
            | "JoinQueue"
            | "LeaveQueue"
            | "ClaimQueueMatch"
            | "CreateGameWithSettings"
            | "JoinGameWithPassword"
            | "LookupJoinTarget"
            | "Ping"
            | "UpdateLobbyMetadata"
            | "UnregisterLobby"
            | "CreateTournament"
            | "JoinTournament"
            | "GetTournament"
            | "ClaimHostedSeat"
            | "StartTournamentRound"
            | "ReportMatchResult"
            | "SubmitTournamentDeck"
            | "DropFromTournament"
            | "EndTournament"
            | "RenewTournamentCredential"
    )
}

/// Parse an incoming WebSocket text frame into a [`ParsedFrame`]. Unknown tags
/// route to [`ParsedFrame::UnknownTag`] (reject), malformed JSON or bad payload
/// to [`ParsedFrame::Malformed`].
pub fn parse_lobby_client_message(text: &str) -> ParsedFrame {
    let envelope: Envelope = match serde_json::from_str(text) {
        Ok(e) => e,
        Err(e) => return ParsedFrame::Malformed(e.to_string()),
    };

    if !is_known_lobby_tag(&envelope.tag) {
        return ParsedFrame::UnknownTag(envelope.tag);
    }

    // Re-serialize the {type, data} pair and let the adjacently-tagged enum's
    // own deserializer handle it. This keeps a single source of truth for the
    // field-level deserialization (defaults, renames) rather than duplicating
    // every variant's field parsing here.
    let data_json = envelope.data.map(|d| d.get()).unwrap_or("null");
    let reconstructed = format!(
        r#"{{"type":{},"data":{}}}"#,
        json_string(&envelope.tag),
        data_json
    );
    match serde_json::from_str::<LobbyClientMessage>(&reconstructed) {
        Ok(mut msg) => match crate::validation::validate_lobby_message(&msg) {
            Ok(()) => {
                match &mut msg {
                    LobbyClientMessage::CreateGameWithSettings { deck, .. }
                    | LobbyClientMessage::JoinGameWithPassword { deck, .. }
                    | LobbyClientMessage::SubmitTournamentDeck { deck, .. } => {
                        engine::types::card_printing::admit_validated_deck_printings(
                            &mut deck.printings,
                        );
                    }
                    _ => {}
                }
                ParsedFrame::Message(Box::new(msg))
            }
            Err(reason) => correlated_tournament_rejection(&msg, reason),
        },
        Err(e) => ParsedFrame::Malformed(e.to_string()),
    }
}

/// Route a validation refusal on a fully-deserialized frame to a correlated
/// [`ParsedFrame::RejectedTournamentAction`] when the frame is a correlated
/// deck submission or a seat claim, and to a bare
/// [`ParsedFrame::Malformed`] otherwise. The native boundary makes the same
/// split in `server_core::wire_rejection_message`; keeping both in step is what
/// lets a correlated `SubmitTournamentDeck` settle identically on either
/// transport.
fn correlated_tournament_rejection(msg: &LobbyClientMessage, reason: String) -> ParsedFrame {
    match msg {
        LobbyClientMessage::SubmitTournamentDeck {
            request_id: Some(request_id),
            ..
        }
        // A seat claim is always correlated, and its claimant waits on that
        // correlator alone, so a bounds refusal must answer it rather than
        // leave it to time out on a bare `Error`.
        | LobbyClientMessage::ClaimHostedSeat { request_id, .. } => {
            ParsedFrame::RejectedTournamentAction {
                request_id: *request_id,
                reason,
            }
        }
        _ => ParsedFrame::Malformed(reason),
    }
}

/// Serialize a string as a JSON string literal (quotes + escaping).
fn json_string(s: &str) -> String {
    serde_json::to_string(s).expect("string always serializes")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Public exports read the registry; independent allocation is tested by its loader.
    #[test]
    fn lobby_protocol_version_is_independent_of_the_full_game_one() {
        let versions = crate::protocol_registry::load_versions(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
        )
        .unwrap();
        assert_eq!(LOBBY_PROTOCOL_VERSION, versions.lobby);
        assert_eq!(crate::DIRECTORY_VERSION, versions.directory);
        assert_eq!(MIN_SUPPORTED_LOBBY_PROTOCOL, versions.minimum_lobby);
        // Deliberately still 2, not 12: every lobby version past 2 keeps this
        // floor's guarantee — that a version-2 client can still parse every
        // frame it already understands. Individually: 3 is additive in both
        // directions (an optional, defaulted field); 4 adds variants only,
        // harmless to a v2 client's `JSON.parse` handling; 5 is
        // additive in both directions (variants plus an optional, defaulted
        // field); 6 is additive in the only direction this floor governs — its
        // server → client fields are ignored by a consumer that doesn't name
        // them — and its relaxation (`scoring`) makes the broker MORE
        // permissive, not less; 7 and 8 are additive, optional fields only; 9
        // is additive, a client → broker field a version-2 client, predating
        // it, never sends; 10 adds an optional, defaulted `requested_code`
        // field plus two additive `ServerErrorCode` variants, both ignored by
        // a pre-10 consumer; 11 adds no field or variant; 12 adds an optional
        // broker → client field that a consumer which does not name it
        // ignores; 13 adds an optional, defaulted `FormatConfig` field on
        // the same three carriers as 2, ignored the same way; 14 adds a hosted
        // report gate that has no production emitter yet; 15 removes that
        // `FormatConfig` field again, which parses cleanly in both directions
        // because neither side sets `deny_unknown_fields`; 16 adds a built-in
        // format name, guarded by a client floor, and 17, 18, and 19 add
        // built-in format names the same way. See the constant's own
        // changelog.
        assert_eq!(MIN_SUPPORTED_LOBBY_PROTOCOL, 2);
        // A `const` block, not a runtime assert: both operands are constants, so
        // this is decidable at compile time. A floor above the current version
        // would refuse every client, and that should fail the BUILD rather than
        // wait for someone to run the test suite.
        const {
            assert!(
                MIN_SUPPORTED_LOBBY_PROTOCOL <= LOBBY_PROTOCOL_VERSION,
                "a floor above the current version would refuse every client"
            )
        };
    }

    #[test]
    fn protocol_version_tracks_full_game_wire_additions() {
        let versions = crate::protocol_registry::load_versions(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
        )
        .unwrap();
        assert_eq!(PROTOCOL_VERSION, versions.full);
        // Lobby keeps its one-version rollout window; full-game servers stay
        // current-only (`server_core::MIN_SUPPORTED_PROTOCOL == PROTOCOL_VERSION`),
        // which refuses an older full-game peer that cannot preserve the exact
        // Full-session identity across draft match attachment and follow-ups.
        assert_eq!(MIN_SUPPORTED_PROTOCOL, PROTOCOL_VERSION.saturating_sub(1));
    }

    #[test]
    fn lobby_ingress_canonicalizes_only_fresh_printing_rows() {
        use serde_json::json;

        let mut deck = json!({
            "main_deck":["Eternal Witness", "Pearl Medallion"],
            "sideboard":["Pearl Medallion"],
            "printings":[
                {"section":"main_deck","name":"Eternal Witness","count":1,
                 "printing":{"set_code":"cmm","collector_number":"286","finish":{"foil":"future-treatment"}}},
                {"section":"main_deck","name":"Pearl Medallion","count":1,
                 "printing":{"set_code":"cmm","collector_number":"612","finish":{"foil":7}}},
                {"section":"sideboard","name":"Pearl Medallion","count":1,
                 "printing":{"set_code":"cmm","collector_number":"612","finish":"etched"}},
            ],
        });
        for (name, set, collector, treatment) in [
            ("Emrakul, the Exigent Doom", "fra", "413", "fracture"),
            ("Hallowed Fountain", "unf", "528", "galaxy"),
            ("Sol Ring", "sld", "1664", "retro"),
            ("Satya, Aetherflux Genius", "m3c", "142", "ripple"),
            ("Bitterblossom", "sld", "1898", "rainbow"),
            ("Howling Mine", "brr", "83z", "double_rainbow"),
            ("Questing Beast", "sld", "1263", "halo"),
            ("Nature's Will", "wot", "102", "confetti"),
            ("Tyrranax Rex", "one", "355", "oil_slick"),
            (
                "Sheoldred, the Apocalypse",
                "dmu",
                "436",
                "step_and_compleat",
            ),
            ("Koma, World-Eater", "fdn", "408", "mana"),
            ("Liliana, the Last Hope", "2x2", "573", "textured"),
            ("Mox Opal", "mps", "19", "masterpiece"),
            ("Aatchik, Emerald Radian", "dft", "473", "first_place"),
            ("Island", "fic", "479", "chocobo_track"),
        ] {
            deck["main_deck"].as_array_mut().unwrap().push(json!(name));
            deck["printings"].as_array_mut().unwrap().push(json!({
                "section":"main_deck","name":name,"count":1,
                "printing":{"set_code":set,"collector_number":collector,"finish":{"foil":treatment}}
            }));
        }
        let retained: DeckData = serde_json::from_value(deck.clone()).unwrap();
        let mut tournament = meta_fixture();
        tournament.players[0].deck = Some(retained);
        let saved = serde_json::to_string(&tournament).unwrap();
        let restored: TournamentMeta = serde_json::from_str(&saved).unwrap();
        assert_eq!(
            serde_json::to_value(restored.players[0].deck.as_ref().unwrap()).unwrap()["printings"],
            deck["printings"]
        );
        let mut expected = deck["printings"].clone();
        expected[0]["printing"]["finish"] = json!({"foil":"standard"});
        expected[1]["printing"]
            .as_object_mut()
            .unwrap()
            .remove("finish");
        for (tag, mut data) in [
            (
                "CreateGameWithSettings",
                json!({"display_name":"Host","public":true}),
            ),
            (
                "JoinGameWithPassword",
                json!({"game_code":"ROOM01","display_name":"Guest"}),
            ),
            (
                "SubmitTournamentDeck",
                json!({"code":"TOUR01","player_token":"tok"}),
            ),
        ] {
            data["deck"] = deck.clone();
            let wire = json!({"type":tag,"data":data});
            let ParsedFrame::Message(message) = parse_lobby_client_message(&wire.to_string())
            else {
                panic!("expected admitted {tag} frame");
            };
            let admitted = match (tag, *message) {
                (
                    "CreateGameWithSettings",
                    LobbyClientMessage::CreateGameWithSettings { deck, .. },
                )
                | ("JoinGameWithPassword", LobbyClientMessage::JoinGameWithPassword { deck, .. })
                | ("SubmitTournamentDeck", LobbyClientMessage::SubmitTournamentDeck { deck, .. }) => {
                    deck
                }
                (_, other) => panic!("expected {tag}, got {other:?}"),
            };
            assert_eq!(
                serde_json::to_value(admitted.printings).unwrap(),
                expected,
                "{tag}"
            );
        }
    }

    #[test]
    fn known_tags_parse_to_messages() {
        let frame = r#"{"type":"Ping","data":{"timestamp":42}}"#;
        match parse_lobby_client_message(frame) {
            ParsedFrame::Message(msg) => match *msg {
                LobbyClientMessage::Ping { timestamp } => assert_eq!(timestamp, 42),
                other => panic!("expected Ping, got {other:?}"),
            },
            other => panic!("expected Ping, got {other:?}"),
        }
    }

    #[test]
    fn unit_variant_with_no_data_parses() {
        let frame = r#"{"type":"SubscribeLobby"}"#;
        match parse_lobby_client_message(frame) {
            ParsedFrame::Message(msg) => {
                assert!(matches!(*msg, LobbyClientMessage::SubscribeLobby))
            }
            other => panic!("expected SubscribeLobby, got {other:?}"),
        }
    }

    #[test]
    fn queue_frames_roundtrip() {
        let join = LobbyClientMessage::JoinQueue {
            format: engine::types::format::GameFormat::Standard,
            display_name: "Alice".into(),
            only_face_no_ub: true,
            deck_has_ub: false,
        };
        let json = serde_json::to_string(&join).unwrap();
        assert_eq!(
            json,
            r#"{"type":"JoinQueue","data":{"format":"Standard","display_name":"Alice"}}"#
        );
        let back: LobbyClientMessage = serde_json::from_str(&json).unwrap();
        match back {
            LobbyClientMessage::JoinQueue {
                only_face_no_ub,
                deck_has_ub,
                ..
            } => {
                assert!(only_face_no_ub, "omitted only_face_no_ub defaults to clean");
                assert!(!deck_has_ub);
            }
            other => panic!("expected JoinQueue, got {other:?}"),
        }

        let allow = LobbyClientMessage::JoinQueue {
            format: engine::types::format::GameFormat::Standard,
            display_name: "UB Player".into(),
            only_face_no_ub: false,
            deck_has_ub: true,
        };
        let allow_json = serde_json::to_string(&allow).unwrap();
        assert_eq!(
            allow_json,
            r#"{"type":"JoinQueue","data":{"format":"Standard","display_name":"UB Player","only_face_no_ub":false,"deck_has_ub":true}}"#
        );
        let back: LobbyClientMessage = serde_json::from_str(&allow_json).unwrap();
        match back {
            LobbyClientMessage::JoinQueue {
                only_face_no_ub,
                deck_has_ub,
                ..
            } => {
                assert!(!only_face_no_ub);
                assert!(deck_has_ub);
            }
            other => panic!("expected JoinQueue, got {other:?}"),
        }

        let matched = LobbyServerMessage::QueueMatched {
            pair: QueueMatchView {
                pair_id: "p1".into(),
                format: engine::types::format::GameFormat::Standard,
                host_queue_id: "h1".into(),
                guest_queue_id: "g1".into(),
                host_name: "Alice".into(),
                guest_name: "Bob".into(),
                game_code: None,
            },
        };
        let json = serde_json::to_string(&matched).unwrap();
        assert!(json.contains(r#""type":"QueueMatched""#));
        assert!(json.contains(r#""pair_id":"p1""#));

        let hello = |queue_enabled: bool| LobbyServerMessage::ServerHello {
            server_version: "0.1.0".into(),
            build_commit: "abc".into(),
            protocol_version: PROTOCOL_VERSION,
            mode: ServerMode::LobbyOnly,
            lobby_protocol_version: Some(LOBBY_PROTOCOL_VERSION),
            queue_enabled,
        };
        let off = serde_json::to_string(&hello(false)).unwrap();
        assert!(!off.contains("queue_enabled"), "{off}");
        let on = serde_json::to_string(&hello(true)).unwrap();
        assert!(on.contains(r#""queue_enabled":true"#), "{on}");
        let back: LobbyServerMessage = serde_json::from_str(&on).unwrap();
        assert!(matches!(
            back,
            LobbyServerMessage::ServerHello {
                queue_enabled: true,
                ..
            }
        ));
    }

    #[test]
    fn unknown_tag_routes_to_reject() {
        // `Action` is a real canonical tag but NOT a lobby tag — must reject,
        // not parse into a magic variant.
        let frame = r#"{"type":"Action","data":{"action":"PassPriority"}}"#;
        match parse_lobby_client_message(frame) {
            ParsedFrame::UnknownTag(tag) => assert_eq!(tag, "Action"),
            other => panic!("expected UnknownTag, got {other:?}"),
        }
    }

    #[test]
    fn malformed_json_routes_to_malformed() {
        assert!(matches!(
            parse_lobby_client_message("not json"),
            ParsedFrame::Malformed(_)
        ));
    }

    #[test]
    fn known_tag_with_bad_payload_routes_to_malformed() {
        let frame = r#"{"type":"Ping","data":{"timestamp":"not a number"}}"#;
        assert!(matches!(
            parse_lobby_client_message(frame),
            ParsedFrame::Malformed(_)
        ));
    }

    /// The Worker transport boundary: a fully-deserialized `SubmitTournamentDeck`
    /// whose deck fails its bounds carries its `request_id` through the refusal as
    /// a correlated [`ParsedFrame::RejectedTournamentAction`] (so the broker-wasm
    /// shell answers with a correlated `TournamentActionRejected`), while the
    /// uncorrelated (`None`) frame keeps the bare [`ParsedFrame::Malformed`].
    /// REVERT-FAIL: route the `Some` case back to `Malformed` and the exact-id
    /// assertion fails.
    #[test]
    fn oversized_tournament_deck_preserves_request_id_through_refusal() {
        let over_bounds = || engine::starter_decks::DeckData {
            main_deck: vec!["Forest".to_string(); crate::inbound_guard::MAX_MAIN_DECK_ENTRIES + 1],
            ..Default::default()
        };
        let request_id = TournamentRequestId(7);
        let correlated = LobbyClientMessage::SubmitTournamentDeck {
            code: "TOUR01".to_string(),
            player_token: "tok".to_string(),
            deck: over_bounds(),
            request_id: Some(request_id),
        };
        let frame = serde_json::to_string(&correlated).expect("serialize");
        match parse_lobby_client_message(&frame) {
            ParsedFrame::RejectedTournamentAction {
                request_id: got, ..
            } => assert_eq!(got, request_id),
            other => panic!("expected RejectedTournamentAction, got {other:?}"),
        }

        let uncorrelated = LobbyClientMessage::SubmitTournamentDeck {
            code: "TOUR01".to_string(),
            player_token: "tok".to_string(),
            deck: over_bounds(),
            request_id: None,
        };
        let frame = serde_json::to_string(&uncorrelated).expect("serialize");
        assert!(matches!(
            parse_lobby_client_message(&frame),
            ParsedFrame::Malformed(_)
        ));
    }

    /// A seat claim whose fields fail their bounds is refused to that claim:
    /// the Worker answers its correlator, not a bare `Error` the claimant
    /// ignores.
    #[test]
    fn oversized_seat_claim_preserves_request_id_through_refusal() {
        let request_id = TournamentRequestId(8);
        let claim = LobbyClientMessage::ClaimHostedSeat {
            code: "TOUR01".to_string(),
            player_token: "t".repeat(crate::validation::MAX_TOKEN_LEN + 1),
            request_id,
        };
        let frame = serde_json::to_string(&claim).expect("serialize");
        match parse_lobby_client_message(&frame) {
            ParsedFrame::RejectedTournamentAction {
                request_id: got, ..
            } => assert_eq!(got, request_id),
            other => panic!("expected RejectedTournamentAction, got {other:?}"),
        }
    }

    // --- Tournament wire surface (lobby protocol 4) -----------------------

    use crate::tournament::{
        BracketShape, MatchArity, PairingOutcome, PodOutcome, ReportGate, ScoringPolicy,
        TournamentAction, TournamentCredential, TournamentMeta, TournamentPairing,
        TournamentPlayer, TournamentRole, TournamentStatus,
    };

    /// The two secrets this whole surface must never broadcast. Used as
    /// needles in the leak assertions below, so a leak is caught by the token
    /// VALUE appearing in the bytes, not by a field name a rename could dodge.
    const ORGANIZER_SECRET: &str = "organizer-secret-do-not-leak";
    const PLAYER_A_SECRET: &str = "player-a-secret-do-not-leak";
    const PLAYER_B_SECRET: &str = "player-b-secret-do-not-leak";

    /// Expiry for the hand-built credentials above. Far enough out that no
    /// assertion in this module can trip over a fixture that expired, which
    /// would fail as an authorization problem rather than as the wire-shape
    /// problem these tests are about.
    const FIXTURE_EXPIRY_MS: u64 = u64::MAX;

    /// A tournament with real tokens, two entrants (one dropped), and a
    /// resolved round-1 pairing — enough shape that a projection which merely
    /// forgot to populate a field cannot pass the leak tests vacuously.
    fn meta_fixture() -> TournamentMeta {
        TournamentMeta {
            code: "TOUR01".to_string(),
            name: "Friday Night".to_string(),
            organizer_token: TournamentCredential::from_parts(ORGANIZER_SECRET, FIXTURE_EXPIRY_MS),
            arity: MatchArity::HEAD_TO_HEAD,
            scoring: ScoringPolicy::default(),
            bracket: BracketShape::Swiss,
            total_rounds_override: Some(3),
            resolved_total_rounds: None,
            plus_rounds: None,
            format: None,
            match_type: MatchType::Bo3,
            current_round: 1,
            status: TournamentStatus::InProgress,
            players: vec![
                TournamentPlayer {
                    player_key: "key-a".to_string(),
                    player_token: TournamentCredential::from_parts(
                        PLAYER_A_SECRET,
                        FIXTURE_EXPIRY_MS,
                    ),
                    display_name: "Alice".to_string(),
                    dropped: false,
                    deck: None,
                },
                TournamentPlayer {
                    player_key: "key-b".to_string(),
                    player_token: TournamentCredential::from_parts(
                        PLAYER_B_SECRET,
                        FIXTURE_EXPIRY_MS,
                    ),
                    display_name: "Bob".to_string(),
                    dropped: true,
                    deck: None,
                },
            ],
            pairings: vec![TournamentPairing {
                id: 0,
                round: 1,
                players: vec!["key-a".to_string(), "key-b".to_string()],
                outcome: Some(PairingOutcome::Reported(PodOutcome::Decisive {
                    winner: "key-a".to_string(),
                    game_wins: [("key-a".to_string(), 2u8), ("key-b".to_string(), 1u8)]
                        .into_iter()
                        .collect(),
                })),
            }],
            hosted: Default::default(),
            created_at: 1_000,
            last_activity_at: 2_000,
        }
    }

    /// In the tournament chain, 4 introduced the
    /// message set on top of the `FormatConfig` capability bump at 3, 5 added
    /// request-correlated settlement for its four gated actions, 6 moved
    /// action legality, default scoring and credential lifetime onto the
    /// wire, 7 added a game-format label and an "automatic + N" round
    /// option, 8 added the match-structure choice (Bo1 / Bo3), 9 added
    /// credential-rotation idempotency, 10 added requested room codes, 11 is a
    /// pre-emptive bump that adds nothing on this surface at all, and 12 added
    /// `draft_metadata` to the `JoinTargetInfo` reply.
    ///
    /// This historical introduction chain remains valid as the current version advances.
    #[test]
    fn the_tournament_chain_spans_lobby_versions_four_through_nineteen() {
        const PRE_TOURNAMENT_LOBBY_VERSION: u32 = 3;
        const TOURNAMENT_SET_LOBBY_VERSION: u32 = PRE_TOURNAMENT_LOBBY_VERSION + 1;
        const CORRELATED_SETTLEMENT_LOBBY_VERSION: u32 = TOURNAMENT_SET_LOBBY_VERSION + 1;
        const BROKER_OWNED_POLICY_LOBBY_VERSION: u32 = CORRELATED_SETTLEMENT_LOBBY_VERSION + 1;
        const FORMAT_AND_PLUS_ROUNDS_LOBBY_VERSION: u32 = BROKER_OWNED_POLICY_LOBBY_VERSION + 1;
        const MATCH_STRUCTURE_LOBBY_VERSION: u32 = FORMAT_AND_PLUS_ROUNDS_LOBBY_VERSION + 1;
        // Adds a field (`rotation_nonce`) to an existing variant, additively.
        const RECOVERABLE_ROTATION_LOBBY_VERSION: u32 = MATCH_STRUCTURE_LOBBY_VERSION + 1;
        // The first step outside the tournament surface: requested room codes.
        const REQUESTED_ROOM_CODE_LOBBY_VERSION: u32 = RECOVERABLE_ROTATION_LOBBY_VERSION + 1;
        // The one true non-surface step: no field, no variant — a
        // pre-emptive bump moved ahead of new `GameFormat` variants.
        const PREEMPTIVE_FORMAT_LOBBY_VERSION: u32 = REQUESTED_ROOM_CODE_LOBBY_VERSION + 1;
        // Adds an optional field (`draft_metadata`) to a broker → client reply.
        const JOIN_TARGET_DRAFT_METADATA_LOBBY_VERSION: u32 = PREEMPTIVE_FORMAT_LOBBY_VERSION + 1;
        // Adds an optional field (`allow_experimental_dungeons`) to `FormatConfig`.
        const EXPERIMENTAL_DUNGEONS_LOBBY_VERSION: u32 =
            JOIN_TARGET_DRAFT_METADATA_LOBBY_VERSION + 1;
        // Adds a `Hosted` arm to `PairingView.report_gate` (a serialized enum's
        // value space grows) — the "a field's type changed" trigger.
        const HOSTED_MATCH_LOBBY_VERSION: u32 = EXPERIMENTAL_DUNGEONS_LOBBY_VERSION + 1;
        // Removes `allow_experimental_dungeons` from `FormatConfig`; the
        // Baldur's Gate Wilderness pool is format-derived instead.
        const FORMAT_DERIVED_DUNGEON_POOL_LOBBY_VERSION: u32 = HOSTED_MATCH_LOBBY_VERSION + 1;
        // Adds the `Dandan` built-in format name, guarded by a client floor.
        const DANDAN_FORMAT_LOBBY_VERSION: u32 = FORMAT_DERIVED_DUNGEON_POOL_LOBBY_VERSION + 1;
        const { assert!(LOBBY_PROTOCOL_VERSION >= DANDAN_FORMAT_LOBBY_VERSION) };
    }

    /// The guard for [`is_known_lobby_tag`], which is a string `matches!` and
    /// therefore NOT compile-checked against the enum. A variant added without
    /// a tag entry parses to `UnknownTag` and is silently never dispatched;
    /// this test is the only thing that catches that.
    #[test]
    fn every_client_variant_tag_is_known() {
        // One representative frame per tournament variant, as a client would
        // actually send it.
        let frames = [
            (
                "JoinQueue",
                r#"{"type":"JoinQueue","data":{"format":"Standard","display_name":"Alice"}}"#,
            ),
            ("LeaveQueue", r#"{"type":"LeaveQueue"}"#),
            (
                "ClaimQueueMatch",
                r#"{"type":"ClaimQueueMatch","data":{"pair_id":"p1","claim_token":"t1","game_code":"ABC123"}}"#,
            ),
            (
                "CreateTournament",
                r#"{"type":"CreateTournament","data":{"name":"Friday Night","arity":2,"scoring":{"win_points":3,"draw_points":1,"loss_points":0},"bracket":"Swiss","total_rounds":3}}"#,
            ),
            (
                "JoinTournament",
                r#"{"type":"JoinTournament","data":{"code":"TOUR01","player_key":"key-a","display_name":"Alice"}}"#,
            ),
            (
                "GetTournament",
                r#"{"type":"GetTournament","data":{"code":"TOUR01"}}"#,
            ),
            (
                "ClaimHostedSeat",
                r#"{"type":"ClaimHostedSeat","data":{"code":"TOUR01","player_token":"tok","request_id":46}}"#,
            ),
            (
                "StartTournamentRound",
                r#"{"type":"StartTournamentRound","data":{"code":"TOUR01","organizer_token":"tok"}}"#,
            ),
            (
                "ReportMatchResult",
                r#"{"type":"ReportMatchResult","data":{"code":"TOUR01","pairing_id":0,"player_token":"tok","outcome":{"Decisive":{"winner":"key-a","game_wins":{"key-a":2,"key-b":1}}}}}"#,
            ),
            (
                "SubmitTournamentDeck",
                r#"{"type":"SubmitTournamentDeck","data":{"code":"TOUR01","player_token":"tok","deck":{"main_deck":["Island","Forest"]}}}"#,
            ),
            (
                "DropFromTournament",
                r#"{"type":"DropFromTournament","data":{"code":"TOUR01","player_token":"tok"}}"#,
            ),
            (
                "EndTournament",
                r#"{"type":"EndTournament","data":{"code":"TOUR01","organizer_token":"tok"}}"#,
            ),
            // The four gated variants again, this time as a CORRELATED client
            // sends them. Adding the correlator changes no tag, so nothing in
            // `is_known_lobby_tag` moves — but a frame that parsed only in its
            // uncorrelated shape would be a silent capability loss for exactly
            // the four actions this correlator exists for.
            (
                "StartTournamentRound (correlated)",
                r#"{"type":"StartTournamentRound","data":{"code":"TOUR01","organizer_token":"tok","request_id":42}}"#,
            ),
            (
                "ReportMatchResult (correlated)",
                r#"{"type":"ReportMatchResult","data":{"code":"TOUR01","pairing_id":0,"player_token":"tok","outcome":{"Decisive":{"winner":"key-a","game_wins":{"key-a":2,"key-b":1}}},"request_id":43}}"#,
            ),
            (
                "SubmitTournamentDeck (correlated)",
                r#"{"type":"SubmitTournamentDeck","data":{"code":"TOUR01","player_token":"tok","deck":{"main_deck":["Island","Forest"]},"request_id":44}}"#,
            ),
            (
                "DropFromTournament (correlated)",
                r#"{"type":"DropFromTournament","data":{"code":"TOUR01","player_token":"tok","request_id":44}}"#,
            ),
            (
                "EndTournament (correlated)",
                r#"{"type":"EndTournament","data":{"code":"TOUR01","organizer_token":"tok","request_id":45}}"#,
            ),
            // Lobby protocol 6's one new client variant. `is_known_lobby_tag`
            // is a string `matches!`, so without this row a missing entry
            // would route every rotation attempt to `UnknownTag` and the
            // capability would be silently absent rather than broken.
            (
                "RenewTournamentCredential",
                r#"{"type":"RenewTournamentCredential","data":{"code":"TOUR01","role":"Organizer","token":"tok"}}"#,
            ),
            (
                "RenewTournamentCredential (player)",
                r#"{"type":"RenewTournamentCredential","data":{"code":"TOUR01","role":"Player","token":"tok"}}"#,
            ),
            // Lobby protocol 6 relaxed `scoring` to optional, so the frame a
            // v6 client sends when it wants the broker's arity default has to
            // parse too — its absence is the whole point of the relaxation.
            (
                "CreateTournament (scoring omitted)",
                r#"{"type":"CreateTournament","data":{"name":"Friday Night","arity":4,"bracket":"Swiss","total_rounds":3}}"#,
            ),
        ];

        for (tag, frame) in frames {
            match parse_lobby_client_message(frame) {
                ParsedFrame::Message(_) => {}
                other => panic!(
                    "{tag} must parse to a Message — an UnknownTag here means \
                     is_known_lobby_tag was not extended: {other:?}"
                ),
            }
        }
    }

    /// Discriminates the test above from a vacuous pass: an invented tag with
    /// the same shape must still be refused, so `every_client_variant_tag_is_known`
    /// cannot be satisfied by removing the gate entirely.
    #[test]
    fn an_invented_tournament_tag_is_still_unknown() {
        let frame = r#"{"type":"CancelTournament","data":{"code":"TOUR01"}}"#;
        match parse_lobby_client_message(frame) {
            ParsedFrame::UnknownTag(tag) => assert_eq!(tag, "CancelTournament"),
            other => panic!("expected UnknownTag, got {other:?}"),
        }
    }

    /// Every gated literal here carries `request_id: None` deliberately: this
    /// test's subject is the PRE-correlation frame shape, and an uncorrelated
    /// literal is the only honest fixture for it. The correlated shape has its
    /// own round-trip in `correlated_gated_frames_round_trip_and_none_omits_the_key`.
    #[test]
    fn tournament_client_variants_round_trip_through_serde() {
        let messages = vec![
            LobbyClientMessage::CreateTournament {
                name: "Friday Night".to_string(),
                arity: MatchArity::COMMANDER_POD,
                scoring: Some(ScoringPolicy::default_for_arity(MatchArity::COMMANDER_POD)),
                bracket: BracketShape::Swiss,
                total_rounds: Some(4),
                plus_rounds: None,
                format: None,
                match_type: None,
            },
            LobbyClientMessage::JoinTournament {
                code: "TOUR01".to_string(),
                player_key: "key-a".to_string(),
                display_name: "Alice".to_string(),
            },
            LobbyClientMessage::GetTournament {
                code: "TOUR01".to_string(),
            },
            LobbyClientMessage::ClaimHostedSeat {
                code: "TOUR01".to_string(),
                player_token: "tok".to_string(),
                request_id: TournamentRequestId(46),
            },
            LobbyClientMessage::StartTournamentRound {
                code: "TOUR01".to_string(),
                organizer_token: "tok".to_string(),
                request_id: None,
            },
            LobbyClientMessage::ReportMatchResult {
                code: "TOUR01".to_string(),
                pairing_id: 7,
                player_token: "tok".to_string(),
                outcome: PodOutcome::Draw,
                request_id: None,
            },
            LobbyClientMessage::DropFromTournament {
                code: "TOUR01".to_string(),
                player_token: "tok".to_string(),
                request_id: None,
            },
            LobbyClientMessage::EndTournament {
                code: "TOUR01".to_string(),
                organizer_token: "tok".to_string(),
                request_id: None,
            },
            LobbyClientMessage::RenewTournamentCredential {
                code: "TOUR01".to_string(),
                role: TournamentRole::Organizer,
                token: "tok".to_string(),
                rotation_nonce: "nonce".to_string(),
            },
        ];

        for msg in messages {
            let json = serde_json::to_string(&msg).expect("serializes");
            match parse_lobby_client_message(&json) {
                ParsedFrame::Message(parsed) => {
                    // Compare through the serialized form: `LobbyClientMessage`
                    // is deliberately not `PartialEq` (`DeckData` is not).
                    assert_eq!(
                        serde_json::to_string(&*parsed).expect("re-serializes"),
                        json
                    );
                }
                other => panic!("{json} did not round-trip: {other:?}"),
            }
        }
    }

    #[test]
    fn tournament_server_variants_round_trip_through_serde() {
        let view = TournamentView::from(&meta_fixture());
        let messages = vec![
            LobbyServerMessage::TournamentCreated {
                code: "TOUR01".to_string(),
                organizer_token: ORGANIZER_SECRET.to_string(),
                expires_at_ms: 1_700_000_000_000,
                view: view.clone(),
            },
            LobbyServerMessage::TournamentJoined {
                code: "TOUR01".to_string(),
                player_token: PLAYER_A_SECRET.to_string(),
                expires_at_ms: 1_700_000_000_000,
                view: view.clone(),
            },
            LobbyServerMessage::TournamentUpdate {
                code: "TOUR01".to_string(),
                view: view.clone(),
            },
            LobbyServerMessage::TournamentRemoved {
                code: "TOUR01".to_string(),
            },
            LobbyServerMessage::TournamentListUpdate {
                tournaments: vec![view.summary.clone()],
            },
            LobbyServerMessage::TournamentActionAck {
                request_id: TournamentRequestId(7),
                code: "TOUR01".to_string(),
                view: view.clone(),
            },
            LobbyServerMessage::TournamentActionRejected {
                request_id: TournamentRequestId(7),
                message: "not the organizer".to_string(),
            },
            LobbyServerMessage::TournamentCredentialRenewed {
                code: "TOUR01".to_string(),
                role: TournamentRole::Player,
                token: PLAYER_A_SECRET.to_string(),
                expires_at_ms: 1_700_000_000_000,
            },
        ];

        for msg in messages {
            let json = serde_json::to_string(&msg).expect("serializes");
            let back: LobbyServerMessage = serde_json::from_str(&json).expect("deserializes");
            assert_eq!(back, msg);
        }
    }

    /// The correlator's own wire shape, both halves of it.
    ///
    /// The `Some` half proves a correlated frame survives the two-stage parse
    /// with its id intact. The `None` half is the one that keeps this change
    /// additive in the outgoing direction: `skip_serializing_if` must keep the
    /// key OFF the wire entirely, so an uncorrelated frame is byte-identical to
    /// what a pre-correlation client already sends.
    #[test]
    fn correlated_gated_frames_round_trip_and_none_omits_the_key() {
        let correlated = vec![
            LobbyClientMessage::StartTournamentRound {
                code: "TOUR01".to_string(),
                organizer_token: "tok".to_string(),
                request_id: Some(TournamentRequestId(42)),
            },
            LobbyClientMessage::ReportMatchResult {
                code: "TOUR01".to_string(),
                pairing_id: 7,
                player_token: "tok".to_string(),
                outcome: PodOutcome::Draw,
                request_id: Some(TournamentRequestId(43)),
            },
            LobbyClientMessage::DropFromTournament {
                code: "TOUR01".to_string(),
                player_token: "tok".to_string(),
                request_id: Some(TournamentRequestId(44)),
            },
            LobbyClientMessage::EndTournament {
                code: "TOUR01".to_string(),
                organizer_token: "tok".to_string(),
                request_id: Some(TournamentRequestId(45)),
            },
        ];

        for msg in correlated {
            let json = serde_json::to_string(&msg).expect("serializes");
            // `#[serde(transparent)]` — the correlator is a bare integer on the
            // wire, not a wrapper object.
            assert!(
                json.contains(r#""request_id":4"#),
                "the correlator must ride as a bare integer: {json}"
            );
            match parse_lobby_client_message(&json) {
                ParsedFrame::Message(parsed) => {
                    assert_eq!(
                        serde_json::to_string(&*parsed).expect("re-serializes"),
                        json,
                        "the correlator did not survive the two-stage parse"
                    );
                    assert!(
                        parsed.tournament_request_id().is_some(),
                        "{json} parsed but lost its correlator"
                    );
                }
                other => panic!("{json} did not round-trip: {other:?}"),
            }
        }

        // The additivity half: `None` emits no key at all, so the bytes match
        // what a pre-correlation client sends.
        let uncorrelated = LobbyClientMessage::EndTournament {
            code: "TOUR01".to_string(),
            organizer_token: "tok".to_string(),
            request_id: None,
        };
        let json = serde_json::to_string(&uncorrelated).expect("serializes");
        assert_eq!(
            json, r#"{"type":"EndTournament","data":{"code":"TOUR01","organizer_token":"tok"}}"#,
            "an uncorrelated frame must be byte-identical to the pre-correlation shape"
        );
    }

    /// A frame from a client that predates correlation parses, and parses as
    /// UNCORRELATED — the property that lets a v5 broker keep answering a v4
    /// client unchanged.
    #[test]
    fn a_pre_correlation_frame_parses_with_no_request_id() {
        let old_shape =
            r#"{"type":"StartTournamentRound","data":{"code":"TOUR01","organizer_token":"tok"}}"#;
        match parse_lobby_client_message(old_shape) {
            ParsedFrame::Message(msg) => match *msg {
                LobbyClientMessage::StartTournamentRound { request_id, .. } => {
                    assert_eq!(request_id, None)
                }
                other => panic!("expected StartTournamentRound, got {other:?}"),
            },
            other => panic!("a pre-correlation frame must still parse: {other:?}"),
        }

        // Reach-guard: the assertion above passes because of
        // `#[serde(default)]`, not because this test is insensitive to a
        // missing field. The same payload against a shape whose correlator is
        // REQUIRED must fail — so `default` is load-bearing rather than
        // incidental.
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct RequiredCorrelator {
            code: String,
            organizer_token: String,
            request_id: TournamentRequestId,
        }
        let data = r#"{"code":"TOUR01","organizer_token":"tok"}"#;
        assert!(
            serde_json::from_str::<RequiredCorrelator>(data).is_err(),
            "the positive control must reject a frame with no correlator"
        );
        // And the same control ACCEPTS one that carries it, so it is not
        // rejecting everything.
        let correlated = r#"{"code":"TOUR01","organizer_token":"tok","request_id":42}"#;
        assert!(serde_json::from_str::<RequiredCorrelator>(correlated).is_ok());
    }

    /// [`LobbyClientMessage::tournament_request_id`] is total and discriminating.
    ///
    /// The exhaustive match it is written as cannot be checked by the compiler
    /// for CORRECTNESS — only for totality — so this pins that each gated
    /// variant returns its own id while every other variant returns `None`.
    #[test]
    fn tournament_request_id_is_total_and_only_gated_variants_carry_one() {
        let gated = [
            LobbyClientMessage::StartTournamentRound {
                code: "TOUR01".to_string(),
                organizer_token: "tok".to_string(),
                request_id: Some(TournamentRequestId(1)),
            },
            LobbyClientMessage::ReportMatchResult {
                code: "TOUR01".to_string(),
                pairing_id: 0,
                player_token: "tok".to_string(),
                outcome: PodOutcome::Draw,
                request_id: Some(TournamentRequestId(2)),
            },
            LobbyClientMessage::SubmitTournamentDeck {
                code: "TOUR01".to_string(),
                player_token: "tok".to_string(),
                deck: DeckData::default(),
                request_id: Some(TournamentRequestId(3)),
            },
            LobbyClientMessage::DropFromTournament {
                code: "TOUR01".to_string(),
                player_token: "tok".to_string(),
                request_id: Some(TournamentRequestId(4)),
            },
            LobbyClientMessage::EndTournament {
                code: "TOUR01".to_string(),
                organizer_token: "tok".to_string(),
                request_id: Some(TournamentRequestId(5)),
            },
        ];
        for (i, msg) in gated.iter().enumerate() {
            assert_eq!(
                msg.tournament_request_id(),
                Some(TournamentRequestId(i as u64 + 1)),
                "{msg:?} lost its correlator"
            );
        }
        // A seat claim always carries its correlator.
        assert_eq!(
            LobbyClientMessage::ClaimHostedSeat {
                code: "TOUR01".to_string(),
                player_token: "tok".to_string(),
                request_id: TournamentRequestId(6),
            }
            .tournament_request_id(),
            Some(TournamentRequestId(6))
        );

        // Non-gated variants have no correlator to carry.
        for msg in [
            LobbyClientMessage::SubscribeLobby,
            LobbyClientMessage::GetTournament {
                code: "TOUR01".to_string(),
            },
            LobbyClientMessage::JoinTournament {
                code: "TOUR01".to_string(),
                player_key: "key-a".to_string(),
                display_name: "Alice".to_string(),
            },
            // V14. Token-gated but NOT one of the four correlated actions: its
            // reply is already a distinguishable point reply naming the code
            // and role it answers for, so there is no ambient broadcast it
            // could be confused with.
            LobbyClientMessage::RenewTournamentCredential {
                code: "TOUR01".to_string(),
                role: TournamentRole::Organizer,
                token: "tok".to_string(),
                rotation_nonce: "nonce".to_string(),
            },
        ] {
            assert_eq!(msg.tournament_request_id(), None, "{msg:?}");
        }

        // The discriminating case: `None` is NOT a blanket answer for "not
        // gated" — a gated variant from a pre-correlation client answers `None`
        // too, and it must, because there is genuinely nothing to correlate.
        assert_eq!(
            LobbyClientMessage::EndTournament {
                code: "TOUR01".to_string(),
                organizer_token: "tok".to_string(),
                request_id: None,
            }
            .tournament_request_id(),
            None
        );
    }

    /// V7. `CreateTournament::scoring` is optional from lobby protocol 6, and
    /// the relaxation is asymmetric — which is the whole reason
    /// `MIN_LOBBY_PROTOCOL_FOR_DEFAULT_SCORING` exists on the client.
    ///
    /// Three directions are pinned here rather than one, because each is a
    /// different claim: a frame that carries `scoring` still parses (so no
    /// deployed client breaks), a frame that omits it now parses to `None` (so
    /// the broker default is reachable), and the omitted frame is an EXPECTED
    /// parse ERROR against the pre-6 required shape (so the necessity of the
    /// client-side floor is documented in code rather than asserted in prose).
    #[test]
    fn scoring_is_optional_from_six_and_the_pre_six_shape_still_requires_it() {
        let with_scoring = r#"{"name":"Friday Night","arity":2,"scoring":{"win_points":3,"draw_points":1,"loss_points":0},"bracket":"Swiss","total_rounds":3}"#;
        let without_scoring =
            r#"{"name":"Friday Night","arity":4,"bracket":"Swiss","total_rounds":3}"#;

        /// The pre-6 shape of the payload, kept as a local mirror so the
        /// direction the floor guards can be exercised after the real type has
        /// moved on. `scoring` is REQUIRED here, exactly as it was at 5.
        #[derive(Debug, Deserialize)]
        #[allow(dead_code)]
        struct PreSixCreateTournament {
            name: String,
            arity: crate::tournament::MatchArity,
            scoring: ScoringPolicy,
            bracket: BracketShape,
            #[serde(default)]
            total_rounds: Option<u32>,
        }

        // The direction that must NOT break: a client that keeps sending an
        // explicit policy is understood by both the old shape and the new one.
        let old_shape_old_frame = serde_json::from_str::<PreSixCreateTournament>(with_scoring)
            .expect("a pre-6 broker still understands an explicit policy");
        assert_eq!(old_shape_old_frame.scoring.win_points(), 3);
        let new_shape_old_frame = serde_json::from_str::<serde_json::Value>(&format!(
            r#"{{"type":"CreateTournament","data":{with_scoring}}}"#
        ))
        .expect("frame is valid json");
        match parse_lobby_client_message(&new_shape_old_frame.to_string()) {
            ParsedFrame::Message(msg) => match *msg {
                LobbyClientMessage::CreateTournament { scoring, .. } => {
                    assert_eq!(
                        scoring.map(|s| s.win_points()),
                        Some(3),
                        "an explicit policy must survive the relaxation"
                    );
                }
                other => panic!("wrong variant: {other:?}"),
            },
            other => panic!("explicit-scoring frame must parse: {other:?}"),
        }

        // The new capability: omitted means "the broker decides".
        match parse_lobby_client_message(&format!(
            r#"{{"type":"CreateTournament","data":{without_scoring}}}"#
        )) {
            ParsedFrame::Message(msg) => match *msg {
                LobbyClientMessage::CreateTournament { scoring, .. } => {
                    assert_eq!(
                        scoring, None,
                        "an omitted policy must reach the broker as None"
                    );
                }
                other => panic!("wrong variant: {other:?}"),
            },
            other => panic!("omitted-scoring frame must parse at 6: {other:?}"),
        }

        // The asymmetry, pinned as an EXPECTED failure. This is what a v6
        // client omitting `scoring` would hit against a pre-6 broker: a hard
        // `missing field` error, not a degrade — so the client gates on a
        // capability floor rather than trying and recovering.
        let err = serde_json::from_str::<PreSixCreateTournament>(without_scoring)
            .expect_err("the pre-6 shape must REFUSE an omitted policy");
        assert!(
            err.to_string().contains("missing field") && err.to_string().contains("scoring"),
            "expected a missing-field error naming `scoring`, got: {err}"
        );
    }

    /// The relaxation stays byte-identical on the wire for a client that keeps
    /// sending an explicit policy: `Some(policy)` serializes to exactly the
    /// scalar object the required field did, so a v6 client below the
    /// default-scoring floor is not merely tolerated, it is indistinguishable.
    #[test]
    fn an_explicit_scoring_serializes_byte_identically_to_the_pre_six_shape() {
        let msg = LobbyClientMessage::CreateTournament {
            name: "Friday Night".to_string(),
            arity: MatchArity::HEAD_TO_HEAD,
            scoring: Some(ScoringPolicy::default_for_arity(MatchArity::HEAD_TO_HEAD)),
            bracket: BracketShape::Swiss,
            total_rounds: Some(3),
            plus_rounds: None,
            format: None,
            match_type: None,
        };
        let json = serde_json::to_string(&msg).expect("serializes");
        assert!(
            json.contains(r#""scoring":{"win_points":3,"draw_points":1,"loss_points":0}"#),
            "an explicit policy must ride the wire unwrapped, got: {json}"
        );
        // Positive control on the assertion itself: the omitted case is
        // genuinely different on the wire, so the check above is not one that
        // any serialization would pass.
        let omitted = LobbyClientMessage::CreateTournament {
            name: "Friday Night".to_string(),
            arity: MatchArity::HEAD_TO_HEAD,
            scoring: None,
            bracket: BracketShape::Swiss,
            total_rounds: Some(3),
            plus_rounds: None,
            format: None,
            match_type: None,
        };
        let omitted_json = serde_json::to_string(&omitted).expect("serializes");
        assert!(!omitted_json.contains(r#""win_points""#), "{omitted_json}");
    }

    /// V1/V2, wire half. The projections carry the manager's answer rather
    /// than computing one of their own, and the answer actually varies with the
    /// tournament's state — which is what makes the field worth sending.
    #[test]
    fn the_views_carry_the_brokers_action_legality_verbatim() {
        let running = meta_fixture();
        let summary = TournamentSummary::from(&running);
        assert_eq!(summary.scoring, running.scoring);
        assert_eq!(
            summary.open_actions,
            std::collections::BTreeSet::from([
                TournamentAction::StartRound,
                TournamentAction::EndTournament,
                TournamentAction::Drop,
            ]),
        );
        let view = TournamentView::from(&running);
        assert_eq!(
            view.pairings[0].report_gate,
            ReportGate::Open,
            "an already-reported pairing stays reportable — corrections are legal"
        );

        // The discriminating half: the same fixture in a terminal status
        // projects the opposite answer on both fields. Without this, a
        // projection that hardcoded the constants above would pass.
        let mut finished = meta_fixture();
        finished.status = TournamentStatus::Completed;
        assert!(TournamentSummary::from(&finished).open_actions.is_empty());
        assert_eq!(
            TournamentView::from(&finished).pairings[0].report_gate,
            ReportGate::TournamentNotRunning,
        );
    }

    /// The two correlated settlement replies carry no token, so neither can
    /// leak one — the same structural byte-level assertion
    /// `broadcast_tournament_messages_never_carry_a_token` makes for the
    /// fan-out variants, applied to the point replies that are NOT allowed the
    /// exemption `TournamentCreated`/`TournamentJoined` hold.
    #[test]
    fn correlated_settlement_messages_never_carry_a_token() {
        let meta = meta_fixture();
        let view = TournamentView::from(&meta);
        let replies = [
            LobbyServerMessage::TournamentActionAck {
                request_id: TournamentRequestId(7),
                code: meta.code.clone(),
                view: view.clone(),
            },
            LobbyServerMessage::TournamentActionRejected {
                request_id: TournamentRequestId(7),
                message: "not the organizer".to_string(),
            },
        ];

        for msg in &replies {
            let json = serde_json::to_string(msg).expect("serializes");
            for secret in [ORGANIZER_SECRET, PLAYER_A_SECRET, PLAYER_B_SECRET] {
                assert!(!json.contains(secret), "{json} leaked {secret}");
            }
        }

        // Non-vacuity: the ack really did carry this tournament's populated
        // view, so the leak assertion above ran against real content rather
        // than an empty projection.
        let ack_json = serde_json::to_string(&replies[0]).expect("serializes");
        assert!(ack_json.contains("Alice") && ack_json.contains("Friday Night"));
    }

    /// The whole reason the view types exist. A structural assertion on the
    /// serialized BYTES: neither token value may appear anywhere in a view,
    /// however deeply nested.
    #[test]
    fn tournament_views_never_carry_a_token() {
        let meta = meta_fixture();
        let view = TournamentView::from(&meta);
        let json = serde_json::to_string(&view).expect("serializes");

        for secret in [ORGANIZER_SECRET, PLAYER_A_SECRET, PLAYER_B_SECRET] {
            assert!(
                !json.contains(secret),
                "TournamentView leaked {secret}: {json}"
            );
        }
        // Non-vacuity: the view really did carry this tournament's content,
        // so the assertion above ran against a populated projection.
        assert!(json.contains("Alice") && json.contains("Bob"));
        assert!(json.contains("Friday Night"));
        assert_eq!(view.players.len(), 2);
        assert_eq!(view.pairings.len(), 1);
        assert_eq!(view.pairings[0].players.len(), 2);
        assert_eq!(view.standings.len(), 2);
    }

    /// The broadcast path specifically: a `TournamentListUpdate` and a
    /// `TournamentUpdate` are fanned out to every subscriber, so neither may
    /// carry a secret even though `TournamentCreated`/`TournamentJoined`
    /// (point replies) legitimately do.
    #[test]
    fn broadcast_tournament_messages_never_carry_a_token() {
        let mut meta = meta_fixture();
        const PRIVATE_CARD: &str = "private-deck-card-do-not-leak";
        meta.players[0].deck = Some(DeckData {
            main_deck: vec![PRIVATE_CARD.to_string()],
            ..Default::default()
        });
        let view = TournamentView::from(&meta);
        assert!(view.players[0].deck_submitted);
        let broadcasts = [
            LobbyServerMessage::TournamentUpdate {
                code: meta.code.clone(),
                view: view.clone(),
            },
            LobbyServerMessage::TournamentListUpdate {
                tournaments: vec![TournamentSummary::from(&meta)],
            },
            LobbyServerMessage::TournamentRemoved {
                code: meta.code.clone(),
            },
        ];

        for msg in broadcasts {
            let json = serde_json::to_string(&msg).expect("serializes");
            for secret in [ORGANIZER_SECRET, PLAYER_A_SECRET, PLAYER_B_SECRET] {
                assert!(!json.contains(secret), "{json} leaked {secret}");
            }
            assert!(
                !json.contains(PRIVATE_CARD),
                "{json} leaked a submitted deck"
            );
        }
    }

    /// `PairingView::game_code` is the shared, non-secret discovery fact for a
    /// hosted pairing. The core projects `None`, which stays off the wire, so
    /// a view from a server that hosts nothing is byte-identical to the one
    /// before the field existed. A server-filled code round-trips, and the
    /// enriched broadcast still carries no secret.
    #[test]
    fn pairing_game_code_is_absent_by_default_and_round_trips_when_hosted() {
        let meta = meta_fixture();
        let mut view = TournamentView::from(&meta);
        assert!(view.pairings.iter().all(|p| p.game_code.is_none()));
        let json = serde_json::to_string(&view).expect("serializes");
        assert!(!json.contains("game_code"), "None must be omitted: {json}");

        view.pairings[0].game_code = Some("GAME42".to_string());
        let msg = LobbyServerMessage::TournamentUpdate {
            code: meta.code.clone(),
            view: view.clone(),
        };
        let json = serde_json::to_string(&msg).expect("serializes");
        for secret in [ORGANIZER_SECRET, PLAYER_A_SECRET, PLAYER_B_SECRET] {
            assert!(!json.contains(secret), "{json} leaked {secret}");
        }
        let back: LobbyServerMessage = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back, msg);
    }

    /// A refused seat claim is a point reply, and it still names no secret: it
    /// tells the claimant why, never whose seat it was or what credential
    /// would have worked.
    #[test]
    fn hosted_seat_refusal_round_trips_and_carries_no_token() {
        let msg = LobbyServerMessage::HostedSeatRefused {
            request_id: TournamentRequestId(9),
            code: "TOUR01".to_string(),
            reason: "No hosted game is live for you in tournament TOUR01".to_string(),
        };
        let json = serde_json::to_string(&msg).expect("serializes");
        for secret in [ORGANIZER_SECRET, PLAYER_A_SECRET, PLAYER_B_SECRET] {
            assert!(!json.contains(secret), "{json} leaked {secret}");
        }
        let back: LobbyServerMessage = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back, msg);
    }

    /// `player_count` on a list row counts ACTIVE entrants, and the detail
    /// view still carries the dropped one. Pins the documented choice so a
    /// later edit cannot silently swap it for `players.len()`.
    #[test]
    fn summary_counts_active_players_while_the_view_keeps_dropped_ones() {
        let meta = meta_fixture();
        let summary = TournamentSummary::from(&meta);
        assert_eq!(summary.player_count, 1, "Bob dropped, so one active");
        assert_eq!(meta.players.len(), 2);

        let view = TournamentView::from(&meta);
        assert_eq!(view.players.len(), 2, "the detail view keeps history");
        assert!(view.players.iter().any(|p| p.dropped));
    }

    /// Hostile fixture for Verification Matrix row 9's `PairingView` case:
    /// every `PairingOutcome` shape must survive projection and serde without
    /// collapsing to a default.
    #[test]
    fn every_pairing_outcome_survives_the_view_projection() {
        let mut meta = meta_fixture();
        meta.pairings = vec![
            TournamentPairing {
                id: 0,
                round: 1,
                players: vec!["key-a".to_string()],
                outcome: Some(PairingOutcome::Bye),
            },
            TournamentPairing {
                id: 1,
                round: 1,
                players: vec!["key-a".to_string(), "key-b".to_string()],
                outcome: Some(PairingOutcome::Forfeit {
                    winner: "key-a".to_string(),
                }),
            },
            TournamentPairing {
                id: 2,
                round: 1,
                players: vec!["key-a".to_string(), "key-b".to_string()],
                outcome: Some(PairingOutcome::Reported(PodOutcome::Decisive {
                    winner: "key-b".to_string(),
                    game_wins: [("key-a".to_string(), 1u8), ("key-b".to_string(), 2u8)]
                        .into_iter()
                        .collect(),
                })),
            },
            TournamentPairing {
                id: 3,
                round: 1,
                players: vec!["key-a".to_string(), "key-b".to_string()],
                outcome: Some(PairingOutcome::Reported(PodOutcome::Draw)),
            },
            TournamentPairing {
                id: 4,
                round: 2,
                players: vec!["key-a".to_string(), "key-b".to_string()],
                outcome: None,
            },
        ];

        let view = TournamentView::from(&meta);
        let json = serde_json::to_string(&view).expect("serializes");
        let back: TournamentView = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back, view);

        let outcomes: Vec<_> = view.pairings.iter().map(|p| p.outcome.clone()).collect();
        assert_eq!(outcomes[0], Some(PairingOutcome::Bye));
        assert!(matches!(outcomes[1], Some(PairingOutcome::Forfeit { .. })));
        assert!(matches!(
            outcomes[2],
            Some(PairingOutcome::Reported(PodOutcome::Decisive { .. }))
        ));
        assert_eq!(
            outcomes[3],
            Some(PairingOutcome::Reported(PodOutcome::Draw))
        );
        assert_eq!(outcomes[4], None, "a pending pairing stays pending");
    }

    #[test]
    fn well_formed_frame_with_out_of_bounds_field_routes_to_malformed() {
        // Valid JSON and a known tag, but the display name exceeds the bound,
        // so validation rejects it at the parse boundary.
        let long_name = "a".repeat(21);
        let frame = format!(
            r#"{{"type":"CreateGameWithSettings","data":{{"deck":{{"main_deck":[]}},"display_name":"{long_name}","public":true,"password":null,"timer_seconds":null}}}}"#
        );
        assert!(matches!(
            parse_lobby_client_message(&frame),
            ParsedFrame::Malformed(_)
        ));
    }

    /// A `CreateGameWithSettings` frame carrying `requested_code`, serialized
    /// from the enum so the field name on the wire is the one serde emits.
    fn requested_code_frame(requested_code: &str) -> String {
        serde_json::to_string(&LobbyClientMessage::CreateGameWithSettings {
            deck: DeckData::default(),
            display_name: "Host".to_string(),
            public: true,
            password: None,
            timer_seconds: None,
            player_count: 2,
            match_config: MatchConfig::default(),
            format_config: None,
            room_name: None,
            host_peer_id: None,
            draft_metadata: None,
            start_when_full: true,
            ranked: false,
            requested_code: Some(requested_code.to_string()),
        })
        .expect("message serializes")
    }

    #[test]
    fn well_formed_requested_code_survives_the_parse_boundary() {
        match parse_lobby_client_message(&requested_code_frame("AB12CD")) {
            ParsedFrame::Message(msg) => match *msg {
                LobbyClientMessage::CreateGameWithSettings { requested_code, .. } => {
                    assert_eq!(requested_code.as_deref(), Some("AB12CD"));
                }
                other => panic!("expected CreateGameWithSettings, got {other:?}"),
            },
            other => panic!("expected Message, got {other:?}"),
        }
    }

    #[test]
    fn malformed_requested_code_routes_to_malformed() {
        match parse_lobby_client_message(&requested_code_frame("ab12cd")) {
            ParsedFrame::Malformed(reason) => assert!(
                reason.contains("requested_code"),
                "the refusal names the field: {reason}"
            ),
            other => panic!("expected Malformed, got {other:?}"),
        }
    }

    #[test]
    fn absent_requested_code_defaults_to_none() {
        let frame = r#"{"type":"CreateGameWithSettings","data":{"deck":{"main_deck":[]},"display_name":"Host","public":true,"password":null,"timer_seconds":null}}"#;
        match parse_lobby_client_message(frame) {
            ParsedFrame::Message(msg) => match *msg {
                LobbyClientMessage::CreateGameWithSettings { requested_code, .. } => {
                    assert_eq!(requested_code, None);
                }
                other => panic!("expected CreateGameWithSettings, got {other:?}"),
            },
            other => panic!("expected Message, got {other:?}"),
        }
    }

    /// The deck carriers' `bracket_tier` is nullable from lobby protocol 17: an
    /// explicit `null` and an omitted field both decode as undeclared, never as a
    /// declared Core, and a named tier still decodes as declared. The lobby moved
    /// because `DeckData`'s field type changed. A broker below 17 would reject a
    /// `null` frame, but no client sends one: `brokerClient` registers and joins
    /// with an empty, tier-less deck.
    #[test]
    fn deck_carriers_decode_a_null_or_omitted_bracket_tier_as_undeclared() {
        use engine::game::bracket_estimate::CommanderBracketTier;

        let deck_tier = |frame: &str| match parse_lobby_client_message(frame) {
            ParsedFrame::Message(msg) => match *msg {
                LobbyClientMessage::CreateGameWithSettings { deck, .. }
                | LobbyClientMessage::JoinGameWithPassword { deck, .. } => deck.bracket_tier,
                other => panic!("expected a deck carrier, got {other:?}"),
            },
            other => panic!("expected Message, got {other:?}"),
        };
        for (deck, expected) in [
            (r#"{"main_deck":[],"bracket_tier":null}"#, None),
            (r#"{"main_deck":[]}"#, None),
            (
                r#"{"main_deck":[],"bracket_tier":"core"}"#,
                Some(CommanderBracketTier::Core),
            ),
        ] {
            let create = format!(
                r#"{{"type":"CreateGameWithSettings","data":{{"deck":{deck},"display_name":"Host","public":true,"password":null,"timer_seconds":null}}}}"#
            );
            let join = format!(
                r#"{{"type":"JoinGameWithPassword","data":{{"game_code":"ABC123","deck":{deck},"display_name":"Guest","password":null}}}}"#
            );
            assert_eq!(
                deck_tier(&create),
                expected,
                "CreateGameWithSettings {deck}"
            );
            assert_eq!(deck_tier(&join), expected, "JoinGameWithPassword {deck}");
        }
    }

    #[test]
    fn lobby_and_tournament_deck_carriers_decode_pattern_sleeves() {
        use engine::types::sleeve::{SleeveColor, SleevePattern, SleeveRef};
        use serde_json::json;
        for (sleeve, expected) in [
            (
                Some(json!({"type": "Pattern", "pattern": "Panel", "color": "#171E2A"})),
                Some(SleeveRef::Pattern {
                    pattern: SleevePattern::Panel,
                    color: SleeveColor::from_rgb(0x171e2a),
                }),
            ),
            (None, None),
            (
                Some(json!({"type": "Pattern", "pattern": "Future", "color": "#171e2a"})),
                None,
            ),
            (
                Some(json!({"type": "Pattern", "pattern": "Panel", "color": 7})),
                None,
            ),
            (
                Some(json!({"type": "Pattern", "pattern": 7, "color": "#171e2a"})),
                None,
            ),
        ] {
            let mut deck = json!({"main_deck": ["Forest"]});
            if let Some(sleeve) = sleeve {
                deck["sleeve"] = sleeve;
            }
            for frame in [
                json!({"type":"CreateGameWithSettings","data":{"deck":deck,"display_name":"Host","public":true}}),
                json!({"type":"JoinGameWithPassword","data":{"game_code":"ABC123","deck":deck,"display_name":"Guest"}}),
                json!({"type":"SubmitTournamentDeck","data":{"code":"ABC123","player_token":"guest-token","deck":deck}}),
            ] {
                match parse_lobby_client_message(&frame.to_string()) {
                    ParsedFrame::Message(msg) => match *msg {
                        LobbyClientMessage::CreateGameWithSettings { deck, .. }
                        | LobbyClientMessage::JoinGameWithPassword { deck, .. }
                        | LobbyClientMessage::SubmitTournamentDeck { deck, .. } => {
                            assert_eq!(deck.sleeve, expected)
                        }
                        other => panic!("expected a deck carrier, got {other:?}"),
                    },
                    other => panic!("expected an admitted frame, got {other:?}"),
                }
            }
        }
    }

    #[test]
    fn a_lobby_peer_with_the_previous_deck_shape_ignores_sleeves() {
        #[derive(serde::Deserialize, serde::Serialize)]
        struct PreviousDeckData {
            main_deck: Vec<String>,
        }

        let current = engine::starter_decks::DeckData {
            main_deck: vec!["Forest".to_owned()],
            sleeve: Some(engine::types::sleeve::SleeveRef::Pattern {
                pattern: engine::types::sleeve::SleevePattern::Panel,
                color: engine::types::sleeve::SleeveColor::from_rgb(0x171e2a),
            }),
            ..Default::default()
        };
        let wire = serde_json::to_value(&current).unwrap();
        assert_eq!(wire["sleeve"]["pattern"], "Panel");
        let previous: PreviousDeckData = serde_json::from_value(wire).unwrap();
        let echoed: engine::starter_decks::DeckData =
            serde_json::from_value(serde_json::to_value(previous).unwrap()).unwrap();
        assert_eq!(echoed.main_deck, current.main_deck);
        assert_eq!(echoed.sleeve, None);
    }

    /// Phase 1d: `FormatConfig::deserialize`'s admission gate now runs
    /// through this exact wire chokepoint (`parse_lobby_client_message` ->
    /// `serde_json::from_str::<LobbyClientMessage>` -> the embedded
    /// `Option<FormatConfig>` field's own `Deserialize` impl), not just as an
    /// engine-crate unit test. A single-field-varied host-configured
    /// Commander config (max_players, starting_life,
    /// commander_damage_threshold each on its own, then all three together)
    /// must reach `ParsedFrame::Message`; a value outside the format's own
    /// registry range must still route to `ParsedFrame::Malformed`.
    fn create_game_with_settings_frame(format_config: FormatConfig) -> String {
        let message = LobbyClientMessage::CreateGameWithSettings {
            deck: DeckData::default(),
            display_name: "Host".to_string(),
            public: true,
            password: None,
            timer_seconds: None,
            player_count: 2,
            match_config: MatchConfig::default(),
            format_config: Some(format_config),
            room_name: None,
            host_peer_id: None,
            draft_metadata: None,
            start_when_full: true,
            ranked: false,
            requested_code: None,
        };
        serde_json::to_string(&message).expect("message serializes")
    }

    #[test]
    fn wire_frame_admits_a_single_field_varied_host_chosen_commander_config() {
        let mut max_players_varied = FormatConfig::commander();
        max_players_varied.max_players = 2;
        assert!(
            matches!(
                parse_lobby_client_message(&create_game_with_settings_frame(max_players_varied)),
                ParsedFrame::Message(_)
            ),
            "a Commander config with only max_players varied to 2 must parse as a message"
        );

        let mut starting_life_varied = FormatConfig::commander();
        starting_life_varied.starting_life = 25;
        assert!(
            matches!(
                parse_lobby_client_message(&create_game_with_settings_frame(starting_life_varied)),
                ParsedFrame::Message(_)
            ),
            "a Commander config with only starting_life varied to 25 must parse as a message"
        );

        let mut threshold_varied = FormatConfig::commander();
        threshold_varied.commander_damage_threshold = Some(30);
        assert!(
            matches!(
                parse_lobby_client_message(&create_game_with_settings_frame(threshold_varied)),
                ParsedFrame::Message(_)
            ),
            "a Commander config with only commander_damage_threshold varied to Some(30) must \
             parse as a message"
        );
    }

    #[test]
    fn wire_frame_admits_the_untouched_commander_config_proving_the_envelope_is_fine() {
        assert!(
            matches!(
                parse_lobby_client_message(&create_game_with_settings_frame(
                    FormatConfig::commander()
                )),
                ParsedFrame::Message(_)
            ),
            "the untouched FormatConfig::commander() must parse as a message, proving the \
             envelope itself is fine"
        );
    }

    #[test]
    fn wire_frame_admits_all_three_host_choices_combined_and_rejects_an_out_of_range_value() {
        let mut combined = FormatConfig::commander();
        combined.max_players = 2;
        combined.starting_life = 25;
        combined.commander_damage_threshold = Some(30);
        assert!(
            matches!(
                parse_lobby_client_message(&create_game_with_settings_frame(combined)),
                ParsedFrame::Message(_)
            ),
            "the realistic combined case (all three host choices at once) must parse as a message"
        );

        let mut out_of_range = FormatConfig::commander();
        out_of_range.max_players = 9;
        assert!(
            matches!(
                parse_lobby_client_message(&create_game_with_settings_frame(out_of_range)),
                ParsedFrame::Malformed(_)
            ),
            "max_players: 9 is outside Commander's registry range and must route to Malformed"
        );
    }
}

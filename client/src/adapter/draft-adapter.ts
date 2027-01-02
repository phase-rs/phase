import type * as DraftWasm from "@wasm/draft";
import type { CardPrinting, CardType, DeckPrinting, MatchConfig } from "./types";
import type {
  LlmDraftOutcome,
  LlmDraftPickRequest,
  LlmHttpRequestSpec,
} from "../services/llm/types";
import { assertNever } from "../utils/assertNever";

/** One seat's LLM reply, handed back to the engine to resolve into a pick. */
export interface LlmDraftResponsePayload {
  seat: number;
  fingerprint: string;
  provider: string;
  /** HTTP status, so the engine can refuse a non-2xx reply whatever its body
   *  looks like. */
  status: number;
  body: string;
}

// ── Types (mirror Rust serde output from draft-core) ────────────────────

/** One slot per main-deck name, with null for a virtual addable copy. */
export type DraftDeckCopySelection = ReadonlyArray<string | null>;

export interface AcceptedDraftPhysicalCopy {
  instance_id: string;
  name: string;
  printing?: CardPrinting;
}

export interface AcceptedDraftCopyPartition {
  main_slots: Array<AcceptedDraftPhysicalCopy | null>;
  sideboard: AcceptedDraftPhysicalCopy[];
  companion_index?: number;
}

/** Private result of the P2P coordinator's seat submission. Remove before publishing the view. */
export type DraftSeatDeckSubmission = DraftPlayerView & {
  accepted_deck?: {
    mainDeck: string[];
    commanders: string[];
    companion: string | null;
    printings: DeckPrinting[];
    copySelection?: DraftDeckCopySelection;
    sideboardCopyIds?: string[];
  } | null;
};

/** CR 205.4c: engine-owned land classification of a resolved card. */
export type DraftWorkspaceLandKind = "basic" | "nonbasic" | "nonland";

/** Engine-authoritative visibility state for `DraftLogView` (`draft_core::view::DraftLogVisibility`). */
export type DraftLogVisibility =
  | "OwnSeatUntilComplete"
  | "OwnSeatOnly"
  | "AllSeats";

/** One card inside a recorded pack snapshot (`draft_core::view::DraftLogPackCardView`). */
export interface DraftLogPackCardView {
  instance_id: string;
  picked: boolean;
}

/** One display-ready pick step (`draft_core::view::DraftLogPickView`). */
export interface DraftLogPickView {
  pack_number: number;
  pick_number: number;
  pack_cards: DraftLogPackCardView[];
  picked_instance_ids: string[];
}

/** One pack's picks for a seat (`draft_core::view::DraftLogPackGroupView`). */
export interface DraftLogPackGroupView {
  pack_number: number;
  picks: DraftLogPickView[];
}

/** One seat's visible pick history (`draft_core::view::SeatDraftLogView`). */
export interface SeatDraftLogView {
  seat_index: number;
  packs: DraftLogPackGroupView[];
}

/**
 * Engine-projected pick history for a player view (`draft_core::view::DraftLogView`).
 *
 * `visibility` is published by `draft_log_for_player` as the single authority:
 * - `OwnSeatUntilComplete`: only the viewer's seat is exposed until completion.
 * - `OwnSeatOnly`: only the viewer's seat is exposed because post-draft
 *   multiplayer play occurs outside the draft session (e.g. Commander Draft).
 * - `AllSeats`: every seat with recorded picks is exposed.
 * `cards` holds metadata only for instance IDs referenced by visible entries.
 */
export interface DraftLogView {
  visibility: DraftLogVisibility;
  seats: SeatDraftLogView[];
  cards: Record<string, DraftCardInstance>;
}

export interface DraftCardInstance {
  instance_id: string;
  name: string;
  set_code: string;
  collector_number: string;
  rarity: string;
  printing?: CardPrinting;
  colors: string[];
  cmc: number;
  type_line: string;
  /** CR 205.4c: engine-owned land classification carried on the drafted copy. */
  land_kind?: DraftWorkspaceLandKind;
  draft_effect?: "additional_pick";
}

export type DraftPoolGroupKind =
  | "white"
  | "blue"
  | "black"
  | "red"
  | "green"
  | "multicolor"
  | "colorless"
  | "creature"
  | "instant"
  | "sorcery"
  | "enchantment"
  | "artifact"
  | "planeswalker"
  | "land"
  | "other"
  | "mythic"
  | "rare"
  | "uncommon"
  | "common"
  | "rarity_other"
  | "mana_value0"
  | "mana_value1"
  | "mana_value2"
  | "mana_value3"
  | "mana_value4"
  | "mana_value5"
  | "mana_value6_plus";

export type DraftRarityGroupKind =
  | "mythic"
  | "rare"
  | "uncommon"
  | "common"
  | "rarity_other";

export interface DraftPoolEntry {
  card: DraftCardInstance;
  count: number;
  /** Every collapsed copy's instance id — the collapse keys on the name, so
   * same-name instances (a reprint at a different rarity) are only
   * addressable through these. */
  instance_ids: string[];
}

export interface DraftPoolGroup {
  kind: DraftPoolGroupKind;
  total: number;
  cards: DraftPoolEntry[];
}

export interface DraftPoolColorCounts {
  white: number;
  blue: number;
  black: number;
  red: number;
  green: number;
}

export interface DraftWorkspaceCapabilities {
  rarity_group_order: DraftRarityGroupKind[] | null;
}

export interface DraftWorkspaceRowClassification {
  creature_instance_ids: string[];
  noncreature_instance_ids: string[];
}

/** Secondary order key mirroring `draft_core::view::PoolOrderKey`. */
export type PoolOrderKey = "mana_value" | "color" | "type" | "rarity" | "name";

/** Primary grouping mirroring `draft_core::view::PoolGroupingKey`. */
export type PoolGroupingKey = "mana_value" | "color" | "type" | "rarity";

/** Inclusive mana-value bounds mirroring `draft_core::view::ManaValueRange`;
 * `max: null` has no upper bound. */
export interface ManaValueRange {
  min: number;
  max: number | null;
}

/** Typed filter contract mirroring `draft_core::view::PoolFilter` (#7546):
 * the display sends WHAT it asks for; the engine decides WHICH instances
 * match. Empty axis = unconstrained. `query` searches names, type lines and
 * rules text. */
export interface PoolFilter {
  query: string;
  types: DraftPoolGroupKind[];
  colors: DraftPoolGroupKind[];
  rarities: DraftPoolGroupKind[];
  mana_value?: ManaValueRange | null;
}

/** One card of a sampled deck (`draft_core::sample_hand::SampleDeckCard`). */
export interface SampleDeckCard {
  instance_id: string;
  name: string;
  set_code?: string;
  collector_number?: string;
  printing?: CardPrinting;
}

/** Engine-owned state of a sample opening hand (`draft_core::sample_hand::SampleHandState`). */
export interface SampleHandState {
  seed: number;
  mulligans: number;
  bottomed_ids: string[];
  draws: number;
}

/** Typed action dispatched against a sample opening hand (`draft_core::sample_hand::SampleHandAction`). */
export type SampleHandAction =
  | { kind: "new_hand"; seed: number }
  | { kind: "mulligan" }
  | { kind: "put_on_bottom"; instance_id: string }
  | { kind: "draw" };

/** A deck, optional prior engine state, and the typed action (`draft_core::sample_hand::SampleHandRequest`). */
export interface SampleHandRequest {
  kind: DraftKind;
  deck: SampleDeckCard[];
  commanders: string[];
  state?: SampleHandState | null;
  action: SampleHandAction;
}

/** The hand a request leaves, its updated state, and typed legal actions (`draft_core::sample_hand::SampleHand`). */
export interface SampleHand {
  state: SampleHandState;
  hand: SampleDeckCard[];
  cards_to_bottom: number;
  available_actions: SampleHandAction[];
  library_count: number;
}

/** One display request for a listing (`draft_core::view::PoolListingRequest`). */
export interface PoolListingRequest {
  distribution?: PackDistribution;
  grouping: PoolGroupingKey;
  order: PoolOrderKey | null;
  filter: PoolFilter;
}

/** One primary group of a projected listing (`draft_core::view::PoolListingGroup`). */
export interface PoolListingGroup {
  kind: DraftPoolGroupKind;
  instance_ids: string[];
}

/** The engine's final projection of a listing (`draft_core::view::PoolListingProjection`):
 * the matching copies by primary group, each group in its final order, and the
 * matching and total counts of the listing. */
export interface PoolListingProjection {
  groups: PoolListingGroup[];
  matching: number;
  total: number;
}

/** Engine-computed filter option lists (`draft_core::view::PoolFilterOptions`):
 * the stateless path for views that predate the option fields. */
export interface PoolFilterOptions {
  types: DraftPoolGroupKind[];
  colors: DraftPoolGroupKind[];
  rarities: DraftPoolGroupKind[];
}

export interface DraftPoolGroups {
  color_groups: DraftPoolGroup[];
  type_groups: DraftPoolGroup[];
  cmc_groups: DraftPoolGroup[];
  rarity_groups: DraftPoolGroup[];
  /** Engine-owned option list for a type-filter control: every type bucket
   * any pool member belongs to (multi-valued), in engine order. The exclusive
   * `type_groups` axis stays a presentation/sorting shape. */
  type_filter_options: DraftPoolGroupKind[];
  /** Engine-owned option list for a color-filter control (CR 105.2: a card
   * can be one or more colors). The exclusive `color_groups` axis stays a
   * presentation shape. */
  color_filter_options: DraftPoolGroupKind[];
  color_counts: DraftPoolColorCounts;
  workspace_capabilities: DraftWorkspaceCapabilities;
  workspace_row_classification: DraftWorkspaceRowClassification;
}

/** Empty engine-shaped pool data for a lobby before a draft session exists. */
export const EMPTY_DRAFT_POOL_GROUPS: DraftPoolGroups = {
  color_groups: [],
  type_groups: [],
  cmc_groups: [],
  rarity_groups: [],
  type_filter_options: [],
  color_filter_options: [],
  color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
  workspace_capabilities: { rarity_group_order: null },
  workspace_row_classification: {
    creature_instance_ids: [],
    noncreature_instance_ids: [],
  },
};

// @sync-with: crates/draft-core/src/view.rs
export interface SeatPublicView {
  /** FIFO-only progress metadata. Legacy views omit it entirely. */
  fifo_progress?: FifoProgressView;
  seat_index: number;
  display_name: string;
  is_bot: boolean;
  connected: boolean;
  has_submitted_deck: boolean;
  /**
   * `"Waiting"` is the shared-stack seat that is not the active seat: no seat
   * ever holds a `current_pack` under `SharedStackPiles`, so the engine cannot
   * describe that seat with the pick-and-pass pair. Engine-owned; never derive
   * it from `active_pack_count`.
   */
  pick_status: "Pending" | "Picked" | "Waiting" | "TimedOut" | "NotDrafting";
  /**
   * Engine-owned active-pack presence: exactly 0 or 1, never a card count.
   * Required by P2P draft v24 and the full WebSocket protocol v49.
   */
  active_pack_count: number;
  /**
   * How many cards this seat has drafted so far — a count, never an identity.
   * Public in every draft kind: a pick-and-pass seat's total is already implied
   * by the pick number, and at a shared stack the players watch each other's
   * drafted pile grow across the table.
   *
   * Distinct from `active_pack_count`, which answers "is this seat holding a
   * pack right now" and is 0 under `SharedStackPiles` by construction.
   */
  drafted_card_count: number;
  face_up_draft_cards: DraftCardInstance[];
}

export type DraftStatus =
  | "Lobby"
  | "Drafting"
  | "Review"
  | "Paused"
  | "Deckbuilding"
  | "Pairing"
  | "MatchInProgress"
  | "RoundComplete"
  | "Complete"
  | "Abandoned";

export { DRAFT_KINDS } from "./draftKinds";
export type { DraftKind } from "./draftKinds";
import type { DraftKind } from "./draftKinds";

/**
 * View-safe source metadata from `draft_core::view::DraftSourceView`.
 *
 * This is intentionally not the persisted DraftSource. In particular, a
 * Chaos view can name its candidate sets and the viewer's scoped information,
 * but cannot represent the host-only assignment matrix.
 */
export type DraftSourceView =
  | {
      type: "Set";
      data: { layout: DraftSetLayoutView };
    }
  | {
      type: "Cube";
      data: { id: string; name: string };
    };

/** Matches the externally tagged Rust `SetLayoutView` enum. */
export type DraftSetLayoutView =
  | { UniformByRound: { codes: string[] } }
  | {
      Chaos: {
        candidate_codes: string[];
        current_pack_code: string | null;
        completed_own_pack_codes: string[] | null;
        actual_set_codes: string[] | null;
      };
    };

/** What the engine does after every seat has submitted a deck. */
export type PostDraftPlay = "CompleteImmediately" | "TournamentPairings";
/** How the engine procedure distributes packs to seats. */
/**
 * How the engine procedure distributes packs to seats.
 *
 * `SharedStackPiles` is the externally-tagged member, mirroring the Rust
 * `PackDistribution::SharedStackPiles { pile_count }` — the same spelling
 * `DraftSetLayoutView` above uses for its data-carrying variants. The two
 * string members stay bare because their Rust counterparts are unit variants.
 *
 * Every existing `distribution === "AllAtOnce"` comparison stays both
 * type-valid and meaning-correct against this union: each asks "is this the
 * one-shot sealed shape?", whose answer for a shared stack is `false`.
 */
export type PackDistribution =
  | "PickAndPass"
  | "AllAtOnce"
  | { SharedStackPiles: { pile_count: number } };

/**
 * Is this the shared-stack distribution, and if so what is its pile count?
 *
 * THE single client-side spelling of that question. The engine no longer
 * refuses a bot seat under `PackDistribution::SharedStackPiles` — it seats and
 * drives one (`resolve_shared_stack_bot_turns`) — so this predicate is NOT a
 * refusal proxy and must never be reintroduced as one. What it still answers is
 * the only question a shared-stack pod's turn structure poses: is this the
 * one-active-seat, take-or-decline procedure, whose seats have no
 * `current_pack` at all? Both surviving consumers ask exactly that —
 * `autoPickAllPending`'s timeout sweep and `resolveBotPicks`'s bot dispatch,
 * each of which would otherwise fall through to a `current_pack` loop that is
 * null for every seat here.
 *
 * Ask the DISTRIBUTION, never the `human_seats` scalar. That scalar is a
 * per-kind constant that merely correlates, and it correlates WRONGLY: the
 * procedure table seats humans in every seat for Premier, Traditional and
 * Sealed too (`human_seats == pod_size == 8`), so a guard written on it
 * silently caught three kinds it was never about. That lesson outlived the
 * refusal it was learned on, and `p2pDraftHostBotFill.test.ts` is its
 * revert-probe.
 *
 * A narrowing predicate rather than a `boolean`, so a caller that needs
 * `pile_count` gets it from the same test instead of re-destructuring the
 * union and re-deciding what counts as a shared stack.
 *
 * `null` — the setup surfaces' "the engine has not published a procedure yet"
 * state — answers `false`, so a caller need not re-spell the question with its
 * own null test. The explicit `!== null` is load-bearing rather than defensive:
 * `typeof null === "object"` in JavaScript, so without it the `in` below throws
 * on exactly that input.
 */
export function isSharedStackDistribution(
  distribution: PackDistribution | null,
): distribution is { SharedStackPiles: { pile_count: number } } {
  return distribution !== null
    && typeof distribution === "object"
    && "SharedStackPiles" in distribution;
}

/** Engine-authorized game launch for a completed draft procedure. */
export type DraftLaunchCapability = "None" | "CommanderMultiplayer";

/**
 * The numeric kind the wasm bridge expects. Mirrors `draft_kind_wire_number`
 * in `crates/draft-wasm/src/lib.rs`, which is the single authority.
 *
 * The TOTALITY of this Record is the compile-time half of the kind boundary's
 * loudness guarantee: `Record<K, V>` requires every member of
 * `Exclude<DraftKind, "Quick">`, so widening the union without adding a wire
 * number here is a TS2741 before any bytes move. Never relax this to
 * `Partial<Record<…>>`, never `?? 0`, and never assert on the index — that
 * would trade a compile error for a draft created as the WRONG kind.
 */
// @sync-with: crates/draft-wasm/src/lib.rs
const DRAFT_KIND_WIRE_NUMBER: Record<Exclude<DraftKind, "Quick">, number> = {
  Premier: 1,
  Traditional: 2,
  Sealed: 3,
  CommanderDraft: 4,
  Winston: 5,
};

/**
 * The engine-owned per-kind procedure axes, mirroring `DraftProcedureDto` in
 * `crates/draft-wasm/src/lib.rs`. Read these; never re-derive them.
 */
// @sync-with: crates/draft-wasm/src/lib.rs
/** The discriminant of a set layout, without its payload. Mirrors the Rust
 *  `SetLayoutKind`. */
export type SetLayoutKind = "UniformByRound" | "Chaos";

// @sync-with: crates/draft-core/src/types.rs
/** Engine-derived pick-clock classification for a draft lobby or session. */
export type PickClockClassification = "Timed" | "Untimed" | "Inapplicable";

// @sync-with: crates/draft-wasm/src/lib.rs
/** Engine-owned pre-start lobby projection for a P2P pod. */
export interface DraftLobbyMetadata {
  source: DraftSourceView;
  pack_count: number;
  pack_set_codes: string[];
  pick_clock: PickClockClassification;
}

export interface DraftProcedure {
  pod_size: number;
  human_seats: number;
  min_pod_size: number;
  max_pod_size: number;
  /** Exact engine-allowed seat counts for the requested tournament format. */
  allowed_pod_sizes: number[];
  packs_per_player: number;
  cards_per_pick: number;
  /** Engine-owned interaction policy for selecting cards in one pick step. */
  pick_selection_mode: "Direct" | "Ordered";
  distribution: PackDistribution;
  /**
   * Which set-layout shapes this kind admits, published by the engine.
   *
   * Render exactly this list. Do NOT re-derive layout legality from
   * `distribution` -- that was a second authority over a rule the engine owns
   * (`DraftProcedure::allowed_set_layouts`, which `validate_source` and the
   * server's admission guard both read), correct only by coincidence and free
   * to drift the moment a distribution is added.
   */
  allowed_set_layouts: SetLayoutKind[];
  min_deck_size: number;
  /** Engine-owned minimum accepted for cube settings under this procedure. */
  cube_min_deck_size: number;
  /**
   * CR 903.3: how many commanders a deck built from this kind's pool must
   * designate. `0` for the four CR 905.1a kinds, `1` for CommanderDraft.
   * Required, not optional: a literal that forgets it must be a `tsc` error
   * rather than a silent `undefined`, which is the whole point of a mirror.
   */
  commanders_required: number;
  /** Engine-owned tournament-pairing capability for this draft kind. */
  post_draft_play: PostDraftPlay;
  /** Engine-authorized game launch for a completed draft procedure. */
  launch_capability: DraftLaunchCapability;
  match_config: MatchConfig;
}

export type TournamentFormat = "Swiss" | "SingleElimination";

export type PodPolicy = "Competitive" | "Casual";

export type PairingStatus = "Pending" | "InProgress" | "Complete";

/** Fields consumed by `DraftProgress` (shared by player and spectator views). */
export interface DraftProgressFields {
  current_pack_number: number;
  pick_number: number;
  /** Cards in the booster being drafted right now. */
  cards_per_pack: number;
  /** Cards in each booster, in pack order. Multi-set drafts mix sizes. */
  pack_sizes?: number[];
  /** The set filling each booster, in pack order. */
  pack_set_codes?: string[];
  /**
   * Safe source metadata. Optional while peers transition to the redacted
   * source contract; it never falls back to a persisted source snapshot.
   */
  source?: DraftSourceView;
  /**
   * CR 903.13b: pick STEPS in each booster, in pack order — the per-pack
   * counterpart of `pick_steps_per_pack`. A progress display measures each
   * booster against this, never against `pack_sizes`: the two differ whenever
   * a kind takes more than one card per step.
   */
  pack_pick_steps?: number[];
  /**
   * CR 903.13b: how many pick STEPS this session's pack contains —
   * `cards_per_pack.div_ceil(cards_per_pick)`, computed by the engine's
   * `DraftProcedure::pick_steps_per_pack`. `pick_number` counts steps, not
   * cards, so this is the denominator a progress bar can actually reach: a
   * 14-card Commander pack is 7 steps, not 14. Read it; never re-derive it
   * from `cards_per_pack`.
   */
  pick_steps_per_pack: number;
  pack_count: number;
  pass_direction: "Left" | "Right";
  /** The view's transport flow. Present only on a FIFO view; a legacy view omits it. */
  flow?: "FifoAsync";
  /** A player view's FIFO record or a spectator view's public FIFO state. */
  fifo?: FifoPlayerView | FifoPublicView;
  /** Every seat's public state; on a FIFO view each seat carries its own progress. */
  seats?: readonly SeatPublicView[];
}

// @sync-with: crates/draft-core/src/view.rs
export interface StandingEntry {
  seat_index: number;
  display_name: string;
  match_wins: number;
  match_losses: number;
  game_wins: number;
  game_losses: number;
}

// @sync-with: crates/draft-core/src/view.rs
export interface PairingView {
  round: number;
  table: number;
  seat_a: number;
  name_a: string;
  seat_b: number;
  name_b: string;
  match_id: string;
  status: PairingStatus;
  winner_seat: number | null;
  /** Game wins for seat A in the current match (Bo3 tracking). */
  score_a: number | null;
  /** Game wins for seat B in the current match (Bo3 tracking). */
  score_b: number | null;
}

/**
 * Take the pile, or put it back. Mirrors the Rust `SharedStackPileDecision`,
 * which is deliberately a named axis rather than a boolean so a refusal, a
 * delta and an i18n key can all key on it.
 */
// @sync-with: crates/draft-core/src/types.rs
export type SharedStackPileDecision = "Take" | "Decline";

/**
 * Every reason the engine can refuse a shared-stack decision. ONE vocabulary
 * for the reducer's refusal and the view's publication, so the display layer
 * renders the engine's reason instead of reinventing it.
 */
// @sync-with: crates/draft-core/src/types.rs
export type SharedStackRefusal = "PileNotActive" | "PileEmpty" | "NoGuaranteedCard";

/**
 * One decision and the engine's verdict on it. `refusal: null` means legal.
 *
 * The reducer converts this same value into `SharedStackDecisionRefused`, so
 * the published verdict and the enforced one cannot disagree — which is why
 * nothing in the client may compute legality from `total` or
 * `main_stack_remaining`.
 */
// @sync-with: crates/draft-core/src/view.rs
export interface SharedStackDecisionView {
  decision: SharedStackPileDecision;
  refusal: SharedStackRefusal | null;
}

/**
 * One seat's decision on one pile, and how tall that pile was when they made
 * it.
 *
 * PUBLIC INFORMATION: at a physical table everyone watches a player pick a pile
 * up, weigh it and put it back, and every pile's HEIGHT is visible across the
 * table (the same reason `SharedStackPileView.total` is published to every
 * viewer).
 *
 * WHAT IS NOT HERE, and must never be added: the pile's CONTENTS. This record
 * is the one place a future author might reach for them, and they are the
 * format's only secret. A consumer that wants to know WHICH cards a seat passed
 * reconstructs them from ITS OWN published `revealed` prefix plus `pile_size` —
 * exactly the information a player at the table has.
 */
// @sync-with: crates/draft-core/src/types.rs
export interface SharedStackDecisionRecord {
  /** The seat that decided. */
  seat: number;
  /** The pile it decided on, addressed by the engine's own pile index (the same
   * index `SharedStackPileView.index` publishes), never by a position in a
   * vector. */
  pile: number;
  decision: SharedStackPileDecision;
  /** The pile's height at the moment of the decision, captured before the
   * decision moved the pile. */
  pile_size: number;
}

/** One shared-stack pile, projected for one viewer. */
// @sync-with: crates/draft-core/src/view.rs
export interface SharedStackPileView {
  /** Position from the left, 0-based. Address a pile by this, not by its index
   * in `piles`. */
  index: number;
  /** How many cards the pile holds. A face-down pile's HEIGHT is public. */
  total: number;
  /** The prefix this viewer has looked at this turn; empty for every viewer
   * that is not the active seat. Never re-derive it from `total`. */
  revealed: DraftCardInstance[];
  /** The engine's verdict per decision. Read it; never compute legality. */
  legality: SharedStackDecisionView[];
}

/**
 * The live state of a `SharedStackPiles` turn, projected for ONE viewer.
 *
 * Counts are public (a player can count every pile across a physical table),
 * and so is `active_pile`: at a physical table an opponent watches which pile
 * you are handling, and the engine's `legality` vector reveals the cursor
 * anyway (every non-cursor pile answers `PileNotActive`). `revealed` is the ONE
 * viewer-scoped field — the pile's CONTENTS are the secret. The order of the
 * main stack is published to nobody, which is why this type carries a remaining
 * COUNT and has no representation for a main-stack card.
 */
// @sync-with: crates/draft-core/src/view.rs
export interface SharedStackView {
  main_stack_remaining: number;
  total_cards: number;
  active_seat: number;
  /**
   * The pile the active seat is deciding on. Public, and non-nullable: a live
   * pile turn always has a cursor, and a session with no live turn publishes no
   * `shared_stack` at all. NEVER read this as "is it my turn" — compare
   * `active_seat` against the viewer's own seat for that.
   */
  active_pile: number;
  piles: SharedStackPileView[];
  /**
   * Applied decisions since `StartDraft` — a monotone change detector and
   * nothing else. This is the field an acknowledging client watches, because a
   * non-final decline adds no card to any pool and therefore cannot be
   * acknowledged by pool growth.
   */
  decisions: number;
  /**
   * The applied decisions the session still retains, oldest first and bounded
   * by the engine's `SHARED_STACK_HISTORY_CAPACITY`.
   *
   * Published to EVERY viewer — every seat and both spectator visibilities —
   * for the same reason `decisions` is: it is a record of PUBLIC events. It
   * carries NO CARD; see `SharedStackDecisionRecord`.
   */
  history: SharedStackDecisionRecord[];
  /**
   * The card THIS VIEWER's most recent forced draw gave them, held until they
   * decide again; `null` for every other viewer and for a spectator.
   *
   * The only private field on this type. A final-pile decline takes the top of
   * the main stack sight unseen and drops it into the declining seat's pool, so
   * this is the engine telling that seat what it just got — the one card in the
   * format a player receives without having looked at it. Do not render it for
   * anyone but its owner; the engine already refuses to send it to anyone else.
   */
  forced_draw: DraftCardInstance | null;
}

// @sync-with: crates/draft-core/src/view.rs
/** Rust-mirrored FIFO identity, prompt, and clock metadata. Read only; never
 * manufacture these identifiers or deadlines on the client. */
export interface FifoPromptId {
  session_id: string;
  seat: number;
  generation: number;
}

/** The FIFO selection policy a session asks for, mirrored for the native
 * create's policy intent. The engine owns its meaning; no page sets it yet. */
// @sync-with: crates/draft-core/src/types.rs
export interface DraftSelectionPolicy {
  burns_per_pick: number;
  discard_threshold: number;
}

export interface MultiplayerDraftSettings {
  selection_policy?: DraftSelectionPolicy;
  review_seconds?: number;
}

// @sync-with: crates/draft-core/src/types.rs
export interface DraftSelectAction {
  type: "Select";
  data: {
    seat: number;
    prompt_id: FifoPromptId;
    picked_card_instance_ids: string[];
    burned_card_instance_ids: string[];
    effect_card_instance_ids: string[];
  };
}

// @sync-with: crates/draft-core/src/types.rs
export type PreparedDraftAction =
  | DraftSelectAction
  | {
      type: "Control";
      data: {
        control:
          | { type: "Pause"; reason: FifoPausedState["reason"] }
          | { type: "Resume" };
      };
    }
  | { type: "AdvanceClock" };

// @sync-with: crates/draft-core/src/types.rs
export type DraftDelta =
  | { type: "DraftStarted" }
  | {
      type: "SelectionAccepted";
      data: {
        prompt_id: FifoPromptId;
        seat: number;
        picked_card_instance_ids: string[];
        burned_card_instance_ids: string[];
        returned_card_instance_ids: string[];
        discarded_card_instance_ids: string[];
      };
    }
  | { type: "CardPicked"; data: { seat: number; card_instance_id: string } }
  | { type: "PackPassed" }
  | { type: "PackExhausted"; data: { new_pack_number: number } }
  | { type: "DeckSubmitted"; data: { seat: number } }
  | { type: "TransitionedTo"; data: { status: DraftStatus } }
  | { type: "PairingsGenerated"; data: { round: number } }
  | { type: "MatchResultRecorded"; data: { match_id: string; winner_seat: number | null } }
  | { type: "RoundAdvanced"; data: { new_round: number } }
  | { type: "SeatReplacedWithBot"; data: { seat: number } }
  | { type: "SeatConnectionChanged"; data: { seat: number; connected: boolean } }
  | {
      type: "SharedStackDecisionApplied";
      data: { seat: number; pile: number; decision: SharedStackPileDecision };
    };

export type FifoClockTarget =
  | { type: "Pick"; prompt_id: FifoPromptId }
  | { type: "Review"; next_round: number };

export type FifoClockState =
  | { type: "Running"; deadline_ms: number }
  | { type: "Frozen"; remaining_ms: number };

export interface FifoClock {
  target: FifoClockTarget;
  state: FifoClockState;
}

export interface FifoPausedState {
  phase: "Drafting" | "Review";
  reason: "PlayerDisconnected" | "PausedByHost" | "DisconnectGraceExpired";
}

export interface FifoPublicView {
  session_id: string;
  revision: number;
  paused: FifoPausedState | null;
  review_clock: FifoClock | null;
}

export interface FifoProgressView {
  completed_steps: number;
  round_completed_steps: number;
}

export interface FifoHeadView {
  pack_id: number;
  opening_seat: number;
  round: number;
  original_size: number;
}

export interface FifoSelectionRequirements {
  picks: number;
  burns: number;
}

/** The draft-effect cards a seat may use on its head pack, and the exact
 * picks and burns for each number of them it may use. */
export interface FifoEffectOptions {
  /** The seat's eligible draft-effect pool cards, in pool order. */
  card_instance_ids: string[];
  /** Entry `i` is the requirement when `i + 1` of those cards are used. */
  requirements: FifoSelectionRequirements[];
}

export interface FifoPlayerView {
  state: FifoPublicView;
  progress: FifoProgressView;
  queue_count: number;
  head: FifoHeadView | null;
  prompt_id: FifoPromptId | null;
  requirements: FifoSelectionRequirements;
  /** `null` when the seat is not drafting, holds no eligible card, or has a
   * head that cannot supply one additional card. */
  effects: FifoEffectOptions | null;
  clock: FifoClock | null;
}

/** Legacy views omit both transport-flow fields rather than sending a value. */
export interface LegacyDraftViewArm {
  flow?: undefined;
  fifo?: undefined;
}

/**
 * A FIFO player view carries its FIFO data: the contract the core publishes.
 * `isFifoPlayerView` stays the wire validator, and the presentation reads a
 * received view's FIFO data only after that check passes.
 */
export interface FifoPlayerDraftViewArm {
  flow: "FifoAsync";
  fifo: FifoPlayerView;
}

export interface FifoSpectatorDraftViewArm {
  flow: "FifoAsync";
  fifo: FifoPublicView;
}

/**
 * The owner draft-wasm issues to the local FIFO runtime's session on a local
 * start or import. Only an engine answer mints one; every local FIFO export
 * refuses any other.
 */
export type LocalFifoOwner = number & { readonly __brand: "LocalFifoOwner" };

/**
 * What a local start (`start_quick_draft`, `start_quick_cube_draft`) or
 * `import_local_fifo_session` returns: the issued owner and seat 0's view.
 */
export interface LocalFifoSession {
  owner: LocalFifoOwner;
  view: DraftPlayerView;
}

/**
 * The owner draft-wasm issues to a multiplayer session it owns, on a create
 * with a context or on `import_multiplayer_session`. Only an engine answer
 * mints one; `export_multiplayer_session` refuses any other.
 */
export type MultiplayerDraftOwner = number & { readonly __brand: "MultiplayerDraftOwner" };

/**
 * What an owned multiplayer create or `import_multiplayer_session` returns:
 * the issued owner and seat 0's view.
 */
export interface MultiplayerDraftSession {
  owner: MultiplayerDraftOwner;
  view: DraftPlayerView;
}

// @sync-with: crates/draft-wasm/src/lib.rs
/**
 * The local human's composed selection on one prompt, exactly the four fields
 * the engine accepts. It names no seat: the seat is the owner's.
 */
export interface LocalFifoSelection {
  prompt_id: FifoPromptId;
  picked_card_instance_ids: string[];
  burned_card_instance_ids: string[];
  effect_card_instance_ids: string[];
}

// @sync-with: crates/draft-wasm/src/lib.rs
/** Whether the local runtime's bot seats are LLM drafters, as declared to the engine. */
export type LocalFifoLlmDrafting = "EngineBots" | "LlmSeats";

// @sync-with: crates/draft-wasm/src/lib.rs
/**
 * One head an LLM seat's drafter is answering: the engine-built request, or
 * the engine's reason it could not build one. Every held head is listed.
 */
export type LocalFifoLlmPickRequest =
  | {
      kind: "request";
      seat: number;
      promptId: FifoPromptId;
      fingerprint: string;
      optionCount: number;
      requiredPickCount: number;
      /** Characters of prompt the request carries (system + user). */
      promptChars: number;
      request: LlmHttpRequestSpec;
    }
  | { kind: "unbuildable"; seat: number; promptId: FifoPromptId; error: string };

// @sync-with: crates/draft-wasm/src/lib.rs
/**
 * One LLM seat's reply, bound to the prompt its request carried. It names no
 * seat: the seat is the prompt's. `reply` is `null` when no reply came back.
 */
export interface LocalFifoLlmPickResolution {
  promptId: FifoPromptId;
  reply: { fingerprint: string; provider: string; status: number; body: string } | null;
}

/**
 * Which draft-wasm runtime holds the Quick route's session: the legacy
 * runtime, or the local FIFO runtime under the owner it issued.
 */
export type LocalDraftRuntime =
  | { readonly kind: "legacy" }
  | { readonly kind: "local-fifo"; readonly owner: LocalFifoOwner };

/**
 * The session operations both Quick runtimes serve, bound to one runtime by
 * `DraftEngineOperationLease.quickSession`. `nowMs` is read by the local FIFO
 * runtime only.
 */
export interface QuickDraftSession {
  exportSession(): string;
  boosterPackPoolForGame(): string[] | null;
  botDeck(botSeat: number): SuggestedDeck;
  suggestDeck(): SuggestedDeck;
  suggestLands(spells: string[]): Record<string, number>;
  submitDeck(
    mainDeck: string[],
    commanders: string[],
    nowMs: number,
    companion?: string | null,
    copySelection?: DraftDeckCopySelection,
  ): DraftPlayerView;
}

export type DraftViewPodPhase =
  | "lobby"
  | "drafting"
  | "review"
  | "deckbuilding"
  | "pairing"
  | "matchInProgress"
  | "roundComplete"
  | "complete"
  | "error";

export interface DraftViewPresentation {
  podPhase: DraftViewPodPhase;
  isReadOnly: boolean;
}

/** Where a view stands in the current round, read from what the engine publishes. */
export type DraftProgressPresentation =
  /** A legacy view: `pick_number`, the steps every seat has completed together. */
  | { kind: "pod"; completedSteps: number }
  /** A FIFO player view: the seat's own steps this round, its queued packs, and whether it holds a pack. */
  | { kind: "seat"; completedSteps: number; queuedPacks: number; holdsHead: boolean }
  /** A FIFO spectator view: each seat's own steps this round. */
  | { kind: "seats"; seats: readonly { seatIndex: number; completedSteps: number }[] }
  /** A view that claims FIFO and fails the wire check: it publishes no position. */
  | { kind: "unavailable" };

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object";
}

function isCount(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0;
}

function isFifoPromptId(value: unknown): value is FifoPromptId {
  return isRecord(value)
    && typeof value.session_id === "string"
    && isCount(value.seat)
    && isCount(value.generation);
}

function isFifoClock(value: unknown): value is FifoClock {
  if (!isRecord(value) || !isRecord(value.target) || !isRecord(value.state)) return false;
  const target = value.target;
  const state = value.state;
  const validTarget = (target.type === "Pick" && isFifoPromptId(target.prompt_id))
    || (target.type === "Review" && isCount(target.next_round));
  const validState = (state.type === "Running" && isCount(state.deadline_ms))
    || (state.type === "Frozen" && isCount(state.remaining_ms));
  return validTarget && validState;
}

/** The public FIFO state a player view nests and a spectator view publishes directly. */
function isFifoPublicState(value: unknown): value is FifoPublicView {
  if (!isRecord(value)) return false;
  const paused = value.paused;
  const validPause = paused === null || (isRecord(paused)
    && (paused.phase === "Drafting" || paused.phase === "Review")
    && typeof paused.reason === "string");
  return typeof value.session_id === "string"
    && isCount(value.revision)
    && validPause
    && (value.review_clock === null || isFifoClock(value.review_clock));
}

/** A player view's FIFO record: its seat's progress, queue, head, prompt and options. */
function isFifoPlayerData(value: unknown): value is FifoPlayerView {
  if (!isRecord(value)) return false;
  const validHead = value.head === null || (isRecord(value.head)
    && isCount(value.head.pack_id)
    && isCount(value.head.opening_seat)
    && isCount(value.head.round)
    && isCount(value.head.original_size));
  const effects = value.effects;
  const validEffects = effects === null || (isRecord(effects)
    && Array.isArray(effects.card_instance_ids)
    && effects.card_instance_ids.every((id) => typeof id === "string")
    && Array.isArray(effects.requirements)
    && effects.requirements.every((entry) => isRecord(entry)
      && isCount(entry.picks)
      && isCount(entry.burns)));
  return isFifoPublicState(value.state)
    && isRecord(value.progress)
    && isCount(value.progress.completed_steps)
    && isCount(value.progress.round_completed_steps)
    && isCount(value.queue_count)
    && validHead
    && (value.prompt_id === null || isFifoPromptId(value.prompt_id))
    && isRecord(value.requirements)
    && isCount(value.requirements.picks)
    && isCount(value.requirements.burns)
    && validEffects
    && (value.clock === null || isFifoClock(value.clock));
}

export function isFifoPlayerView(view: DraftPlayerView): view is DraftPlayerViewFields & FifoPlayerDraftViewArm {
  return view.flow === "FifoAsync" && isFifoPlayerData(view.fifo);
}

/**
 * The sole received-view presentation decision. It represents FIFO metadata
 * already emitted by Rust but never activates a transport or fabricates a
 * missing FIFO identity, revision, clock, or paused effective phase.
 */
export function draftViewPresentation(view: DraftPlayerView): DraftViewPresentation {
  switch (view.status) {
    case "Lobby":
      return { podPhase: "lobby", isReadOnly: false };
    case "Drafting": {
      const legacy = view.flow === undefined && view.fifo === undefined;
      return { podPhase: "drafting", isReadOnly: !legacy && !isFifoPlayerView(view) };
    }
    case "Review":
      return { podPhase: "review", isReadOnly: true };
    case "Paused": {
      if (isFifoPlayerView(view) && view.fifo.state.paused?.phase === "Review") {
        return { podPhase: "review", isReadOnly: true };
      }
      // Legacy or incomplete FIFO pause data deliberately keeps the prior safe
      // drafting composition locked instead of guessing an effective phase.
      return { podPhase: "drafting", isReadOnly: true };
    }
    case "Deckbuilding":
      return { podPhase: "deckbuilding", isReadOnly: false };
    case "Pairing":
      return { podPhase: "pairing", isReadOnly: false };
    case "MatchInProgress":
      return { podPhase: "matchInProgress", isReadOnly: false };
    case "RoundComplete":
      return { podPhase: "roundComplete", isReadOnly: false };
    case "Complete":
      return { podPhase: "complete", isReadOnly: false };
    case "Abandoned":
      return { podPhase: "error", isReadOnly: true };
  }
}

/** The prompt a FIFO view publishes for its seat; `null` for every other view. */
export function draftViewPrompt(view: DraftPlayerView): FifoPromptId | null {
  return isFifoPlayerView(view) ? view.fifo.prompt_id : null;
}

/** The engine-issued session id of a FIFO view; `null` for every other view. */
export function draftViewSessionId(view: DraftPlayerView): string | null {
  return isFifoPlayerView(view) ? view.fifo.state.session_id : null;
}

/** Whether two engine prompt identities are the same prompt (both absent included). */
export function sameDraftPrompt(left: FifoPromptId | null, right: FifoPromptId | null): boolean {
  if (left === null || right === null) return left === right;
  return left.session_id === right.session_id
    && left.seat === right.seat
    && left.generation === right.generation;
}

/**
 * CR 905.1a + CR 905.2: the legacy reducer takes exactly two cards for its one
 * face-up draft-effect card, Cogwork Librarian ("As you draft a card, you may
 * draft an additional card from that booster pack."). Restored legacy sessions
 * keep that rule; a FIFO view publishes its own count.
 */
// @sync-with: crates/draft-core/src/pick_pass.rs
const LEGACY_DRAFT_EFFECT_PICKS = 2;

/**
 * The draft-effect cards a selection may use on this view, in the engine's
 * order: a legacy view's `draft_effects`, or the pool cards a FIFO view
 * publishes as eligible on its head. Empty when the view offers none.
 */
export function draftSelectionEffectCards(view: DraftPlayerView): DraftCardInstance[] {
  if (view.flow === undefined && view.fifo === undefined) return view.draft_effects;
  if (!isFifoPlayerView(view)) return [];
  const effects = view.fifo.effects;
  if (effects === null || effects.requirements.length === 0) return [];
  return effects.card_instance_ids.flatMap((instanceId) => {
    const card = view.pool.find((candidate) => candidate.instance_id === instanceId);
    return card === undefined ? [] : [card];
  });
}

/**
 * How many cards one selection takes on this view, with no draft-effect card
 * or with `effectCardInstanceId`. `null` when the view offers no such
 * selection: a FIFO view that fails the wire check, or an effect card a
 * FIFO view does not publish. A legacy view answers its reducer's two for
 * any effect card; the engine checks the card.
 */
export function draftSelectionPickCount(
  view: DraftPlayerView,
  effectCardInstanceId: string | null,
): number | null {
  if (view.flow === undefined && view.fifo === undefined) {
    return effectCardInstanceId === null
      ? Math.max(1, view.required_pick_count)
      : LEGACY_DRAFT_EFFECT_PICKS;
  }
  if (!isFifoPlayerView(view)) return null;
  if (effectCardInstanceId === null) return view.fifo.requirements.picks;
  const effects = view.fifo.effects;
  if (effects === null || !effects.card_instance_ids.includes(effectCardInstanceId)) return null;
  return effects.requirements[0]?.picks ?? null;
}

/** Whether a seat publishes its FIFO progress: a record whose two fields are counts. */
export function hasFifoProgress(seat: SeatPublicView): seat is SeatPublicView & { fifo_progress: FifoProgressView } {
  return isRecord(seat.fifo_progress)
    && isCount(seat.fifo_progress.completed_steps)
    && isCount(seat.fifo_progress.round_completed_steps);
}

/**
 * The engine's reading of where the draft stands, for the progress bar and the
 * pack's position label. A legacy view's `pick_number` counts the steps every
 * seat has completed together. CR 905.2a: during a draft there is no active player or
 * system of priority, so on a FIFO view no one step number describes every
 * seat: each seat publishes its own completed steps this round and its queue.
 * A view that claims FIFO and cannot be read publishes no position; it never
 * falls back to the legacy counter.
 */
export function draftProgressPresentation(view: DraftProgressFields): DraftProgressPresentation {
  if (view.flow === undefined && view.fifo === undefined) {
    return { kind: "pod", completedSteps: view.pick_number };
  }
  if (view.flow !== "FifoAsync") return { kind: "unavailable" };
  if (isFifoPlayerData(view.fifo)) {
    return {
      kind: "seat",
      completedSteps: view.fifo.progress.round_completed_steps,
      queuedPacks: view.fifo.queue_count,
      holdsHead: view.fifo.head !== null,
    };
  }
  const seats: readonly SeatPublicView[] = view.seats ?? [];
  if (isFifoPublicState(view.fifo) && seats.length > 0 && seats.every(hasFifoProgress)) {
    return {
      kind: "seats",
      seats: seats.map((seat) => ({
        seatIndex: seat.seat_index,
        completedSteps: seat.fifo_progress.round_completed_steps,
      })),
    };
  }
  return { kind: "unavailable" };
}

export interface SpectatorDraftViewFields {
  status: DraftStatus;
  kind: DraftKind;
  /** Candidate intent only for Chaos; no seat assignment is present. */
  source?: DraftSourceView;
  current_pack_number: number;
  pick_number: number;
  pass_direction: "Left" | "Right";
  seats: SeatPublicView[];
  /** Cards in the booster being drafted right now, not a session-wide size. */
  cards_per_pack: number;
  /** Cards in each booster, in pack order. Multi-set drafts mix sizes. */
  pack_sizes?: number[];
  /** The set filling each booster, in pack order. */
  pack_set_codes?: string[];
  /**
   * CR 903.13b: pick STEPS in each booster, in pack order — the per-pack
   * counterpart of `pick_steps_per_pack`. A progress display measures each
   * booster against this, never against `pack_sizes`: the two differ whenever
   * a kind takes more than one card per step.
   */
  pack_pick_steps?: number[];
  /** CR 903.13b: mirrors `DraftPlayerView.pick_steps_per_pack`; see that one. */
  pick_steps_per_pack: number;
  pack_count: number;
  min_deck_size: number;
  addable_cards: string[];
  standings: StandingEntry[];
  current_round: number;
  tournament_format: TournamentFormat;
  pod_policy: PodPolicy;
  pairings: PairingView[];
  match_config: MatchConfig;
  /** Present only for non-Chaos drafts when the host enabled omniscient visibility. */
  pools?: DraftCardInstance[][];
  current_packs?: (DraftCardInstance[] | null)[];
  /**
   * The live shared-stack turn, with no pile CONTENTS for a spectator. The
   * counts and `active_pile` are published to spectators in both
   * visibilities, exactly as to players; only `revealed` is withheld.
   *
   * OPTIONAL because the Rust field is
   * `#[serde(default, skip_serializing_if = "Option::is_none")]`: it is
   * genuinely absent from every non-Winston frame and from every frame outside
   * `Drafting`, so `shared_stack != null` means exactly "a pile turn is live".
   */
  shared_stack?: SharedStackView | null;
}

// @sync-with: crates/engine/src/game/deck_validation.rs
/**
 * CR 903.13e: the commander filler this draft's booster set lets a player add
 * to their card pool, and the cap on the ADDED copies. Engine-derived; the
 * client never learns which sets grant what.
 */
export interface GrantableCommanderFiller {
  card_name: string;
  max_copies: number;
}

// @sync-with: crates/draft-core/src/view.rs
export type SpectatorDraftView = SpectatorDraftViewFields
  & (LegacyDraftViewArm | FifoSpectatorDraftViewArm);

export interface DraftPlayerViewFields {
  status: DraftStatus;
  kind: DraftKind;
  /** Candidate intent plus the viewer-scoped Chaos metadata from the engine. */
  source?: DraftSourceView;
  /** Engine-owned completed-pod launch capability; never infer this from kind. */
  launch_capability: DraftLaunchCapability;
  /**
   * How this procedure delivers boosters to seats. Published for the same
   * reason `launch_capability` is: a procedure fact a display layer needs and
   * must never infer from the kind label.
   *
   * NOT status-gated, unlike `shared_stack` — which is why a surface that
   * outlives the drafting phase (a pod-status dialog, the standings) asks THIS
   * rather than `shared_stack !== null`. Pair it with
   * `isSharedStackDistribution`.
   */
  distribution: PackDistribution;
  /**
   * CR 903.3 / CR 903.13f: exact number of commanders this procedure requires.
   * This remains a count because valid Commander construction can designate
   * multiple cards; never infer designation capability from `kind`.
   */
  commanders_required: number;
  current_pack_number: number;
  pick_number: number;
  pass_direction: "Left" | "Right";
  current_pack: DraftCardInstance[] | null;
  /**
   * CR 903.13b: how many cards this seat's next pick step takes —
   * `min(cards_per_pick, remaining pack size)`, computed by the engine's
   * `pick_pass::required_pick_count` and enforced by `apply_pick_inner`.
   * 0 when there is no pending pack. Read it; never re-derive it from `kind`.
   */
  required_pick_count: number;
  /** Engine-owned selection interaction, independent of the current count. */
  pick_selection_mode: "Direct" | "Ordered";
  pool: DraftCardInstance[];
  /**
   * CR 702.139a: the companion the viewer's host-ACCEPTED deck submission
   * designated. Engine-published on the viewer's own view only; absent when
   * nothing is accepted or the accepted deck designated none.
   */
  submitted_companion?: string;
  submitted_main_deck?: string[];
  submitted_main_printings?: DeckPrinting[];
  /** Compatibility route for a restored Cube with unsupported exact additions. */
  p2p_deck_submission?: "NamesOnly";
  draft_effects: DraftCardInstance[];
  /** Engine-owned grouping, ordering, and duplicate counts for the pool. */
  pool_groups: DraftPoolGroups;
  /** Engine-provided sealed packs in opening order. Absent for draft events. */
  sealed_packs?: DraftCardInstance[][] | null;
  seats: SeatPublicView[];
  /** Cards in the booster being drafted right now, not a session-wide size. */
  cards_per_pack: number;
  /** Cards in each booster, in pack order. Multi-set drafts mix sizes. */
  pack_sizes?: number[];
  /** The set filling each booster, in pack order. */
  pack_set_codes?: string[];
  /**
   * CR 903.13b: pick STEPS in each booster, in pack order — the per-pack
   * counterpart of `pick_steps_per_pack`. A progress display measures each
   * booster against this, never against `pack_sizes`: the two differ whenever
   * a kind takes more than one card per step.
   */
  pack_pick_steps?: number[];
  /**
   * CR 903.13b: how many pick STEPS this session's pack contains —
   * `cards_per_pack.div_ceil(cards_per_pick)`, computed by the engine's
   * `DraftProcedure::pick_steps_per_pack`. `pick_number` counts steps, not
   * cards, so this is the denominator a progress bar can actually reach: a
   * 14-card Commander pack is 7 steps, not 14. Read it; never re-derive it
   * from `cards_per_pack`.
   */
  pick_steps_per_pack: number;
  pack_count: number;
  min_deck_size: number;
  addable_cards: string[];
  /**
   * CR 903.13e: every granted commander filler, or absent/empty when no set the
   * draft contained grants one. Plural because CR 903.13e states its grants per
   * contained set — a draft that opened Commander Masters and Battle for
   * Baldur's Gate boosters concedes both cards. Deliberately NOT folded into
   * `addable_cards`, whose contract is *unlimited quantity* — the exact
   * property CR 903.13e denies. The caps and the commander-only condition are
   * enforced by the engine at submission, never here.
   */
  grantable_commander_fillers?: GrantableCommanderFiller[] | null;
  /**
   * CR 903.13f(3): OPAQUE courier tokens for `commanderPartnerCandidates`.
   * Pass them through; never interpret them, and never reconstruct them from a
   * pool card's `set_code`. Plural for the same reason as
   * `grantable_commander_fillers`: the rule asks what the draft CONTAINED, and
   * a mixed-set draft contained all of them.
   */
  draft_set_codes?: string[] | null;
  timer_remaining_ms: number | null;
  standings: StandingEntry[];
  current_round: number;
  /**
   * Engine-derived round that pairings may next be generated for. Always >= 1.
   * Published unconditionally, so on a `Complete` pod it names a round that can
   * never be generated — read `current_round` there instead.
   */
  next_pairing_round: number;
  tournament_format: TournamentFormat;
  pod_policy: PodPolicy;
  /**
   * Engine-published effective pick-clock classification. Absent on views from
   * older peers or legacy-barrier views without an attached host clock.
   */
  pick_clock?: PickClockClassification;
  /**
   * Engine-published procedure fact: whether a submitted deck faces in-session
   * rounds (`TournamentPairings`) or the pod completes after deckbuilding
   * (`CompleteImmediately`, Commander Draft). Optional because hosts predating
   * the field omit it; absent is read as "unknown", which the submit
   * confirmation words as a final deck — the wording that promises no later
   * change the pod may not offer.
   */
  post_draft_play?: PostDraftPlay;
  /**
   * Whether the viewer may submit (or revise) a deck now. Engine-derived from
   * `DraftSession::deck_submission_open` so clients never re-derive it from
   * `status` + `pod_policy`. Defaulted for views from hosts predating it:
   * absent is false.
   */
  deck_submission_open?: boolean;
  pairings: PairingView[];
  match_config: MatchConfig;
  /**
   * The live shared-stack turn, projected for this viewer.
   *
   * OPTIONAL because the Rust field is
   * `#[serde(default, skip_serializing_if = "Option::is_none")]`: it is
   * genuinely absent from every non-Winston frame and from every frame outside
   * `Drafting`, so `shared_stack != null` is the engine-published
   * discriminator for "render the pile table", and no kind check is needed.
   */
  shared_stack?: SharedStackView | null;
  /**
   * The seat that chooses who plays first in the games after the draft, from
   * the engine's latched starting seat. `null`/absent for pods larger than two
   * seats and for every kind with no shared stack. Deliberately NOT status
   * gated — the choice is exercised after the draft.
   *
   * ADVISORY: the engine does not enforce it, so this is rendered as an
   * instruction to the players and never as a control.
   */
  play_first_chooser?: number | null;
  /**
   * Pick-by-pick draft log visible to this player (`draft_core::view::DraftLogView`).
   *
   * Before `DraftStatus::Complete`, `seats` contains only the viewer's own
   * seat. Once `DraftStatus::Complete`, `seats` contains every seat with
   * recorded picks, except in Commander Draft, where it still contains only the
   * viewer's.
   * Absent when no visible picks exist (Lobby, Sealed, Winston, before Pick 1,
   * or older hosts).
   */
  draft_log?: DraftLogView | null;
}

export type DraftPlayerView = DraftPlayerViewFields
  & (LegacyDraftViewArm | FifoPlayerDraftViewArm);

export type MultiplayerSeatDescriptor =
  | { type: "Human"; player_id: number; display_name: string }
  | { type: "Bot"; name: string };

/**
 * Pool source for multiplayer draft creation. Mirrors the Rust `PoolInput`
 * enum in draft-wasm. Snake_case fields match the existing `CubeDraftSettings`
 * TS↔Rust mirror convention (no `rename_all` machinery on the Rust side).
 *
 * A Set pod carries the same `SetPackSequence` a local draft does, so both
 * boundaries describe a pack sequence identically and a pod can mix sets.
 * Hosts that predate multi-set pods persisted `{ set_pool_json }` instead;
 * draft-wasm still accepts that spelling, so an in-flight pod survives the
 * upgrade — nothing new should ever write it.
 */
export type PoolInput =
  | { type: "Set"; data: SetPackSequence | { set_pool_json: string } }
  | {
      /**
       * Host-local Chaos Draft input. The host provides candidate pools only;
       * draft-wasm derives the persisted seat-by-round assignments from its
       * private seed, so this shape can never carry assignments to a guest.
       */
      type: "Chaos";
      data: { pools: unknown[]; candidate_codes: string[] };
    }
  | {
      type: "Cube";
      data: {
        cube_list_text: string;
        cube_name: string;
        cube_draft_settings: CubeDraftSettings;
      };
    };

/**
 * The sets backing a local draft and the order their boosters open in. Mirrors
 * the Rust `SetPackSequence` in draft-wasm.
 *
 * `pools` carries each distinct set's `draft-pools.json` entry once; `sequence`
 * names which set fills each booster, in pack order, so a set may be drafted
 * more than once without shipping its pool data twice. The sequence length is
 * the draft's pack count.
 */
export interface SetPackSequence {
  pools: unknown[];
  sequence: string[];
}

/**
 * Join the distinct entries of a pack sequence for display, in first-appearance
 * order. Mirrors the engine's own source label (`DraftSource::set_code`), which
 * dedupes the same way, so a mixed draft reads as "ISD+DKA+AVR" on both sides
 * of the boundary. Codes join with `+`; names read better with `" · "`.
 */
export function distinctJoined(values: string[], separator: string): string {
  return [...new Set(values)].join(separator);
}

/**
 * Pair an ordered pack list with the `draft-pools.json` entry for each distinct
 * set it names — the payload every set-backed entry point takes, local and pod
 * alike.
 *
 * One pool per DISTINCT set: a set drafted in several packs still crosses the
 * boundary once, and `sequence` is what repeats. Throws on the first set with
 * no pool data rather than shipping a sequence draft-wasm will refuse by name.
 */
export function setPackSequence(
  packs: readonly { code: string }[],
  allPools: Record<string, unknown>,
): SetPackSequence {
  const sequence = packs.map((pack) => pack.code);
  const pools = [...new Set(sequence)].map((code) => {
    const pool = allPools[code.toLowerCase()] ?? allPools[code.toUpperCase()];
    if (!pool) throw new Error(`No pool data for set: ${code}`);
    return pool;
  });
  return { pools, sequence };
}

export interface SuggestedDeck {
  main_deck: string[];
  main_copy_ids?: string[];
  main_printings?: DeckPrinting[];
  lands: Record<string, number>;
  /**
   * CR 903.3 + CR 903.5a: the designated commander(s). Every name here is also
   * a member of `main_deck` — a designation is a label on a deck card, never an
   * extra card beside the deck. Empty for the four CR 905.1a kinds.
   */
  commander: string[];
}

export type DeckAddableCardPolicy =
  | "StandardBasics"
  | "CustomOnly"
  | "StandardBasicsPlusCustom";

export interface CubeDraftSettings {
  pod_size: number;
  pack_count: number;
  cards_per_pack: number;
  min_deck_size: number;
  addable_cards: {
    policy: DeckAddableCardPolicy;
    custom: string[];
  };
}

/**
 * The draft engine's verdict on a saved session, from
 * `check_restorable_draft_session`: admitted or refused by its multiplayer
 * admission, or unreadable as a draft session.
 */
export type RestorableDraftSessionVerdict =
  | { type: "Admitted" }
  | { type: "Incompatible" }
  | { type: "Unreadable" };

// ── Deck workspace policy and analysis ──────────────────────────────────

// @sync-with: crates/draft-core/src/workspace.rs
/** Where a virtual addition sits: the Deck, the Pool (sideboard), or a saved
 *  copy whose placement is missing. */
export type DraftWorkspaceZone = "deck" | "pool" | "unplaced";

export interface DraftWorkspaceVirtualCopy {
  instance_id: string;
  name: string;
  zone: DraftWorkspaceZone;
}

export interface DraftWorkspacePolicyRequest {
  addable_cards: string[];
  grantable_commander_fillers: GrantableCommanderFiller[];
  virtual_copies: DraftWorkspaceVirtualCopy[];
  /** The names of the drafted copies in the Deck, one entry per copy. */
  drafted_deck: string[];
  /**
   * CR 205.4c: the Deck's drafted names whose engine-owned `land_kind` is
   * `"basic"`, forwarded from the drafted copies on the view so a P2P guest or
   * offline workspace recognizes importable basics before loading card data.
   */
  deck_basic_lands?: string[];
}

export interface DraftWorkspaceAdditionCapacity {
  name: string;
  /** Already bounded by `remaining_materialization`. */
  remaining: number;
}

/** The Deck's copies of one name, drafted and added together. */
export interface DraftWorkspaceDeckCount {
  name: string;
  count: number;
  /** CR 205.4c: `"basic"` when classified by the drafted copy's `land_kind`,
   *  the installed card database's off-stack card type, or the printed basic
   *  fallback; otherwise `null`. */
  land_kind: DraftWorkspaceLandKind | null;
}

/**
 * The engine's addition capabilities for one workspace, measured after the
 * repair it names. The display reads these and applies `remove_virtual_ids`;
 * it never counts copies against a cap itself.
 */
export interface DraftWorkspacePolicy {
  addable: DraftWorkspaceAdditionCapacity[];
  remaining_materialization: number;
  virtual_deck_only_ids: string[];
  remove_virtual_ids: string[];
  /** Every name in the Deck, in name order, whatever the event lets a player add. */
  deck_counts: DraftWorkspaceDeckCount[];
}

export type DraftWorkspaceSuggestionMode = "FullDeck" | "AutoLands";

export interface DraftWorkspaceSuggestionRequest {
  policy: DraftWorkspacePolicyRequest;
  mode: DraftWorkspaceSuggestionMode;
  requested: Record<string, number>;
}

export interface DraftWorkspaceAdditionQuantity {
  name: string;
  count: number;
}

export interface DraftWorkspaceSuggestionPlan {
  remove_virtual_ids: string[];
  additions: DraftWorkspaceAdditionQuantity[];
}

/** How a deck submission registers its main deck: by exact drafted copy, or by name. */
export type DeckRegistrationRoute = "exact-copies" | "names";

export interface DraftRegistrationCopy {
  instance_id: string;
  name: string;
}

export type DraftRegistrationSlot =
  | { kind: "drafted"; instance_id: string }
  | { kind: "added"; instance_id: string; name: string }
  | { kind: "named"; name: string };

export interface DraftRegistrationRequest {
  route: DeckRegistrationRoute;
  pool: DraftRegistrationCopy[];
  main_deck: DraftRegistrationSlot[];
}

export interface DraftRegistrationStandIn {
  added_instance_id: string;
  drafted_instance_id: string;
}

/** The deck a submission registers (CR 100.4b: its sideboard is the drafted copies outside it). */
export interface DraftRegistration {
  main_deck: string[];
  sideboard: string[];
  sideboard_instance_ids: string[];
  /** Names route only: the drafted copy each added main-deck copy registers as. */
  stand_ins: DraftRegistrationStandIn[];
}

export interface DraftWorkspaceDeckRequest {
  physical_deck: DraftCardInstance[];
  deck_columns?: Record<string, number>;
  virtual_deck: DraftWorkspaceVirtualCopy[];
  authorized_addition_names: string[];
}

/** An authorized addition's engine classification; `null` throughout when the
 *  card database does not know the name. */
export interface DraftWorkspaceAddition {
  name: string;
  card_type: CardType | null;
  basic_land: boolean | null;
  land: boolean | null;
  snow: boolean | null;
  /** Colored mana this land can produce as far as the card alone tells, WUBRG
   *  (the scope of `color_sources`); `null` when unresolved. */
  mana_colors: boolean[] | null;
  spell_stack: { row: number; column: number } | null;
}

export type DraftWorkspaceTypeRowKind =
  | "Land"
  | "Sorcery"
  | "Creature"
  | "Planeswalker"
  | "Artifact"
  | "Enchantment"
  | "Instant";

export interface DraftWorkspaceTypeRow {
  core_type: DraftWorkspaceTypeRowKind;
  count: number;
}

export interface DraftWorkspaceDeckStatistics {
  lands: number;
  spells: number;
  basic_lands: number;
  /** Nonland cards by mana value 0, 1, 2, 3, 4, 5 and 6+. */
  curve: number[];
  mean_mana_value: number;
  type_rows: DraftWorkspaceTypeRow[];
  /** Mana symbols per color, WUBRG. */
  color_pips: number[];
  /**
   * Lands able to produce each color of mana as far as each card alone tells,
   * WUBRG. A color the card names under a condition counts (River of Tears).
   * Mana from a triggered ability (Crumbling Vestige) and a color the card
   * leaves to other cards, a commander or other game state (Reflecting Pool,
   * Command Tower) do not, so a display states that scope beside the counts.
   */
  color_sources: number[];
  /** Cards of each color across the analyzed set (multicolor counts once per color). */
  color_counts?: DraftPoolColorCounts;
}

export interface DraftWorkspaceDeckAnalysis {
  additions: DraftWorkspaceAddition[];
  total: number;
  basic_land_ids: string[];
  basic_land_count: number;
  stack_counts: [number, number][];
  virtual_spells: DraftCardInstance[];
  sample_deck: SampleDeckCard[];
  nonbasic_physical_deck_ids: string[];
  removable_virtual_ids: string[];
  unresolved_ids: string[];
  /** Absent whenever a Deck card is unresolved. */
  statistics: DraftWorkspaceDeckStatistics | null;
  /** The Deck's sections in display order (`draft_core::workspace::DraftWorkspaceDeckSection`). */
  sections: DraftWorkspaceDeckSection[];
  /** Every Deck copy that is a land, whatever its other card types (CR 205.2b). */
  land_ids: string[];
}

/** Signed card-count delta per WUBRG color (`draft_core::workspace::DraftPoolColorDeltas`). */
export interface DraftPoolColorDeltas {
  white: number;
  blue: number;
  black: number;
  red: number;
  green: number;
}

/** Signed count delta for one workspace section (`draft_core::workspace::DraftWorkspaceSectionDelta`). */
export interface DraftWorkspaceSectionDelta {
  kind: DraftWorkspaceDeckSectionKind;
  delta: number;
}

/** Engine-computed signed impact of committing a candidate pick (`draft_core::workspace::DraftPickPreviewImpact`). */
export interface DraftPickPreviewImpact {
  curve_deltas: number[];
  section_deltas: DraftWorkspaceSectionDelta[];
  color_deltas: DraftPoolColorDeltas;
  mean_mana_value: number;
  mean_mana_value_delta: number;
}

/** Request to project a candidate pick onto a pool (`draft_core::workspace::DraftPickPreviewRequest`). */
export interface DraftPickPreviewRequest {
  pool: DraftCardInstance[];
  candidate_cards: DraftCardInstance[];
  activated_effect_ids: string[];
}

/** Engine projection of a candidate pick against the current pool (`draft_core::workspace::DraftPickPreviewAnalysis`). */
export interface DraftPickPreviewAnalysis {
  projected: DraftWorkspaceDeckAnalysis | null;
  impact: DraftPickPreviewImpact | null;
}

/** Mirrors `draft_core::workspace::DraftWorkspaceDeckSectionKind`. */
export type DraftWorkspaceDeckSectionKind = "creatures" | "noncreature_spells" | "lands" | "unresolved";

/** Every copy of one name in one Deck section (`draft_core::workspace::DraftWorkspaceDeckRow`). */
export interface DraftWorkspaceDeckRow {
  name: string;
  /** Physical copies in request order, then virtual ones. */
  instance_ids: string[];
  count: number;
  mana_value: number | null;
  colors: string[];
  land_kind: "basic" | "nonbasic" | "nonland" | null;
  /** As `DraftWorkspaceAddition.mana_colors`. */
  mana_colors: boolean[] | null;
}

/** One Deck section, its rows in order (`draft_core::workspace::DraftWorkspaceDeckSection`). */
export interface DraftWorkspaceDeckSection {
  kind: DraftWorkspaceDeckSectionKind;
  rows: DraftWorkspaceDeckRow[];
  count: number;
}

// ── Lazy WASM singleton ─────────────────────────────────────────────────

let wasmModule: typeof DraftWasm | null = null;

async function ensureDraftWasm(): Promise<typeof DraftWasm> {
  if (!wasmModule) {
    const mod = await import("@wasm/draft");
    await mod.default();
    wasmModule = mod;
  }
  return wasmModule;
}

declare const draftSessionOwnerBrand: unique symbol;

export interface DraftEngineSessionOwner {
  readonly [draftSessionOwnerBrand]: true;
}

type DraftEngineRuntime =
  | { type: "legacy"; difficulty: number }
  | { type: "multiplayer"; owner: MultiplayerDraftOwner; difficulty: number }
  | {
      type: "local-fifo";
      owner: LocalFifoOwner;
      /** The owner callers were issued; it keeps naming this session after a restore re-issues `owner`. */
      issuedOwner: LocalFifoOwner;
      difficulty: number;
      /** The drafting the engine was last told for this session. */
      drafting: LocalFifoLlmDrafting;
    };

type DraftEngineCheckpoint =
  | { type: "none" }
  | { type: "session"; json: string; runtime: DraftEngineRuntime };

export interface DraftEngineInstallation {
  assertReady(): void;
  commit(): void;
  restore(): DraftEngineSessionOwner | null;
  block(): void;
}

let engineSession: { owner: DraftEngineSessionOwner; runtime: DraftEngineRuntime } | null = null;
let engineBlocked = false;
const engineRetirements = new WeakMap<DraftEngineSessionOwner, () => void>();

function mintEngineSessionOwner(): DraftEngineSessionOwner {
  return Object.freeze({}) as DraftEngineSessionOwner;
}

function encodeDraftTime(nowMs: number): bigint {
  if (!Number.isSafeInteger(nowMs) || nowMs < 0) {
    throw new Error("Invalid draft time");
  }
  return BigInt(nowMs);
}

/**
 * The context of a multiplayer create the engine owns: the time its start is
 * applied at, under `encodeDraftTime`'s rule.
 */
function encodeMultiplayerDraftContext(nowMs: number): string {
  encodeDraftTime(nowMs);
  return JSON.stringify({ now_ms: nowMs });
}

function encodeDraftSeat(seat: number): number {
  if (!Number.isInteger(seat) || seat < 0 || seat > 255) {
    throw new Error("Invalid draft seat");
  }
  return seat;
}

/**
 * Load the draft engine before any workspace is delivered, so the workspace
 * policy (`resolveWorkspacePolicy`, `planWorkspaceSuggestion`) can answer
 * synchronously wherever a workspace is reconciled.
 */
export async function prepareWorkspacePolicy(): Promise<void> {
  await ensureDraftWasm();
}

/** Whether `prepareWorkspacePolicy` has completed, so a caller can skip awaiting it. */
export function workspacePolicyPrepared(): boolean {
  return wasmModule !== null;
}

/**
 * Resolve workspace policy synchronously. Returns `null` until draft WASM is
 * prepared. Basic-land classification uses the installed card database when
 * available.
 */
export function resolveWorkspacePolicy(
  request: DraftWorkspacePolicyRequest,
): DraftWorkspacePolicy | null {
  const wasm = wasmModule;
  if (wasm === null || typeof wasm.resolve_workspace_policy !== "function") return null;
  return wasm.resolve_workspace_policy(JSON.stringify(request)) as DraftWorkspacePolicy;
}

/**
 * The deck a submission registers (`draft_core::workspace::resolve_deck_registration`),
 * or `null` while the draft engine is not prepared. Stateless: the P2P host
 * launches with it, and every export, saved deck and Bo3 sideboarding seed
 * reads it.
 */
export function resolveDeckRegistration(request: DraftRegistrationRequest): DraftRegistration | null {
  const wasm = wasmModule;
  if (wasm === null || typeof wasm.resolve_deck_registration !== "function") return null;
  return wasm.resolve_deck_registration(JSON.stringify(request)) as DraftRegistration;
}

/** The engine's edit applying a suggestion, or `null` while it is not prepared. */
export function planWorkspaceSuggestion(
  request: DraftWorkspaceSuggestionRequest,
): DraftWorkspaceSuggestionPlan | null {
  const wasm = wasmModule;
  if (wasm === null || typeof wasm.plan_workspace_suggestion !== "function") return null;
  return wasm.plan_workspace_suggestion(JSON.stringify(request)) as DraftWorkspaceSuggestionPlan;
}

let cardDatabaseFetch: Promise<Uint8Array> | null = null;

/**
 * The card export's bytes for the draft engine. Concurrent callers share one
 * fetch; nothing is retained once it settles, so a failure is retried by the
 * next caller and the bytes are not held after they are loaded.
 */
export function fetchDraftCardDatabase(): Promise<Uint8Array> {
  if (cardDatabaseFetch === null) {
    const fetching = (async () => {
      const response = await fetch(__CARD_DATA_URL__);
      return new Uint8Array(await response.arrayBuffer());
    })();
    cardDatabaseFetch = fetching;
    const release = () => {
      if (cardDatabaseFetch === fetching) cardDatabaseFetch = null;
    };
    fetching.then(release, release);
  }
  return cardDatabaseFetch;
}

/**
 * One operation that needs the card database. Loads the card export into the
 * draft engine first when none is installed; the fetch happens outside the
 * operation queue and readiness is re-checked inside it.
 */
async function withDraftCardDatabase<T>(
  work: (lease: DraftEngineOperationLease) => T,
): Promise<T> {
  const loaded = await withDraftEngineOperation((lease) => lease.cardDatabaseLoaded());
  const database = loaded ? null : await fetchDraftCardDatabase();
  return withDraftEngineOperation((lease) => {
    if (!lease.cardDatabaseLoaded()) {
      if (database === null) throw new Error("Card database is not loaded");
      lease.loadCardDatabase(database);
    }
    return work(lease);
  });
}

/** The engine's classification and statistics for a workspace's Deck. */
export function analyzeWorkspaceDeck(
  request: DraftWorkspaceDeckRequest,
): Promise<DraftWorkspaceDeckAnalysis> {
  return withDraftCardDatabase((lease) => lease.analyzeWorkspaceDeck(request));
}

/** A sample opening hand for a deck under construction. Needs no draft session. */
export function drawSampleHand(request: SampleHandRequest): Promise<SampleHand> {
  return withDraftEngineOperation((lease) => lease.sampleHand(request));
}

/**
 * Project committing candidate pack card(s) (and any activated draft-effect
 * cards their abilities return to the pack) onto the drafter's pool, returning
 * the projected analysis and engine-computed signed deltas.
 */
export function analyzePickPreview(
  request: DraftPickPreviewRequest,
): Promise<DraftPickPreviewAnalysis> {
  return withDraftCardDatabase((lease) => lease.analyzePickPreview(request));
}

export class DraftEngineOperationLease {
  private active = true;
  private installation: DraftEngineInstallation | null = null;
  private installationMutated = false;
  private latestInstallation: DraftEngineInstallation | null = null;

  constructor(private readonly wasm: typeof DraftWasm) {}

  assertActive(): void {
    if (!this.active) {
      throw new Error("Draft engine lease expired");
    }
  }

  close(): void {
    this.active = false;
  }

  private assertNotBlocked(): void {
    if (engineBlocked) {
      throw new Error("Draft engine authority blocked");
    }
  }

  private engineOwner(owner: LocalFifoOwner): LocalFifoOwner {
    const runtime = engineSession?.runtime;
    return runtime?.type === "local-fifo" && runtime.issuedOwner === owner ? runtime.owner : owner;
  }

  currentOwner(): DraftEngineSessionOwner | null {
    this.assertActive();
    this.assertNotBlocked();
    return engineSession?.owner ?? null;
  }

  private exportRuntimeSession(runtime: DraftEngineRuntime): string {
    switch (runtime.type) {
      case "local-fifo":
        return this.wasm.export_local_fifo_session(runtime.owner);
      case "multiplayer":
        return this.wasm.export_multiplayer_session(runtime.owner);
      case "legacy":
        return this.wasm.export_draft_session();
      default:
        return assertNever(runtime);
    }
  }

  private checkpoint(): DraftEngineCheckpoint {
    this.assertActive();
    this.assertNotBlocked();
    if (!engineSession) return { type: "none" };
    return {
      type: "session",
      runtime: engineSession.runtime,
      json: this.exportRuntimeSession(engineSession.runtime),
    };
  }

  private restoreCheckpoint(checkpoint: DraftEngineCheckpoint): DraftEngineSessionOwner | null {
    this.assertActive();
    if (checkpoint.type === "none") {
      engineSession = null;
      engineBlocked = false;
      return null;
    }
    if (checkpoint.runtime.type === "local-fifo") {
      const restored = this.wasm.import_local_fifo_session(
        checkpoint.json,
        checkpoint.runtime.difficulty,
      ) as LocalFifoSession;
      this.wasm.local_fifo_set_llm_drafting(
        restored.owner,
        JSON.stringify(checkpoint.runtime.drafting),
        BigInt(Date.now()),
      );
      const owner = mintEngineSessionOwner();
      engineSession = {
        owner,
        runtime: {
          type: "local-fifo",
          owner: restored.owner,
          issuedOwner: checkpoint.runtime.issuedOwner,
          difficulty: checkpoint.runtime.difficulty,
          drafting: checkpoint.runtime.drafting,
        },
      };
      engineBlocked = false;
      return owner;
    }
    if (checkpoint.runtime.type === "multiplayer") {
      const restored = this.wasm.import_multiplayer_session(
        checkpoint.json,
        checkpoint.runtime.difficulty,
      ) as MultiplayerDraftSession;
      const owner = mintEngineSessionOwner();
      engineSession = {
        owner,
        runtime: {
          type: "multiplayer",
          owner: restored.owner,
          difficulty: checkpoint.runtime.difficulty,
        },
      };
      engineBlocked = false;
      return owner;
    }
    this.wasm.import_draft_session(checkpoint.json, checkpoint.runtime.difficulty);
    const owner = mintEngineSessionOwner();
    engineSession = { owner, runtime: checkpoint.runtime };
    engineBlocked = false;
    return owner;
  }

  beginInstallation(): DraftEngineInstallation {
    this.assertActive();
    if (this.installation) {
      throw new Error("Draft engine installation already entered");
    }
    const checkpoint = this.checkpoint();
    const previous = engineSession?.owner ?? null;
    let settled = false;
    this.installationMutated = false;

    const installation: DraftEngineInstallation = Object.freeze({
      assertReady: () => {
        this.assertActive();
        if (settled || engineBlocked) {
          throw new Error("Draft engine installation is not ready");
        }
      },
      commit: () => {
        installation.assertReady();
        settled = true;
        const mutated = this.installationMutated;
        this.installation = null;
        this.installationMutated = false;
        if (!mutated) {
          engineSession = null;
          if (previous) engineRetirements.get(previous)?.();
        } else if (previous && previous !== engineSession?.owner) {
          engineRetirements.get(previous)?.();
        }
      },
      restore: () => {
        this.assertActive();
        if (settled) {
          throw new Error("Draft engine installation settled");
        }
        const mutated = this.installationMutated;
        try {
          const owner = mutated ? this.restoreCheckpoint(checkpoint) : previous;
          settled = true;
          this.installation = null;
          this.installationMutated = false;
          return owner;
        } catch (error) {
          engineBlocked = true;
          settled = true;
          this.installation = null;
          this.installationMutated = false;
          throw error;
        }
      },
      block: () => {
        this.assertActive();
        if (this.latestInstallation !== installation) {
          throw new Error("Draft engine installation superseded");
        }
        engineBlocked = true;
        settled = true;
        this.installation = null;
        this.installationMutated = false;
      },
    });
    this.installation = installation;
    this.latestInstallation = installation;
    return installation;
  }

  private replace<T>(
    runtimeForResult: (result: T) => DraftEngineRuntime,
    operation: () => T,
  ): T {
    this.assertActive();
    this.assertNotBlocked();
    const previous = engineSession?.owner ?? null;
    const checkpoint = !this.installation && previous !== null && engineRetirements.has(previous)
      ? this.checkpoint()
      : null;
    if (this.installation) {
      this.installationMutated = true;
    }
    try {
      const result = operation();
      engineSession = {
        owner: mintEngineSessionOwner(),
        runtime: runtimeForResult(result),
      };
      if (!this.installation && previous) {
        engineRetirements.get(previous)?.();
      }
      return result;
    } catch (error) {
      if (!this.installation && checkpoint && checkpoint.type === "session") {
        let unchanged = false;
        try {
          unchanged = this.exportRuntimeSession(checkpoint.runtime) === checkpoint.json;
        } catch {
          unchanged = false;
        }
        if (!unchanged) {
          try {
            this.restoreCheckpoint(checkpoint);
          } catch {
            engineBlocked = true;
          }
          if (previous) {
            engineRetirements.get(previous)?.();
          }
        }
      }
      throw error;
    }
  }

  cardDatabaseLoaded(): boolean {
    this.assertActive();
    return this.wasm.card_database_loaded();
  }

  analyzeWorkspaceDeck(request: DraftWorkspaceDeckRequest): DraftWorkspaceDeckAnalysis {
    this.assertActive();
    return this.wasm.analyze_workspace_deck(JSON.stringify(request)) as DraftWorkspaceDeckAnalysis;
  }

  analyzePickPreview(request: DraftPickPreviewRequest): DraftPickPreviewAnalysis {
    this.assertActive();
    return this.wasm.analyze_pick_preview(JSON.stringify(request)) as DraftPickPreviewAnalysis;
  }

  /** Opt the draft bots in or out of the built-in draft-guide pick enhancements. */
  setPickEnhancements(enabled: boolean): void {
    this.assertActive();
    this.wasm.set_draft_pick_enhancements(enabled);
  }

  /** Start a Quick set draft on the local FIFO runtime with `drafting`, at `nowMs`. */
  initialize(
    setPoolJson: string,
    difficulty: number,
    seed: number,
    drafting: LocalFifoLlmDrafting,
    nowMs: number,
  ): LocalFifoSession {
    return this.replace(
      (result) => ({
        type: "local-fifo",
        owner: result.owner,
        issuedOwner: result.owner,
        difficulty,
        drafting,
      }),
      () => this.wasm.start_quick_draft(
        setPoolJson,
        difficulty,
        seed,
        JSON.stringify(drafting),
        BigInt(nowMs),
      ) as LocalFifoSession,
    );
  }

  projectPoolListing(listing: readonly DraftCardInstance[], request: PoolListingRequest): PoolListingProjection {
    this.assertActive();
    return this.wasm.project_pool_listing(
      JSON.stringify(listing),
      JSON.stringify(request),
    ) as PoolListingProjection;
  }

  sampleHand(request: SampleHandRequest): SampleHand {
    this.assertActive();
    return this.wasm.sample_hand(JSON.stringify(request)) as SampleHand;
  }

  poolFilterOptions(pool: readonly DraftCardInstance[]): PoolFilterOptions {
    this.assertActive();
    return this.wasm.pool_filter_options(JSON.stringify(pool)) as PoolFilterOptions;
  }

  companionHasDraftedCopyOutsideDeck(
    poolNames: readonly string[],
    mainDeck: readonly string[],
    companion: string,
  ): boolean {
    this.assertActive();
    return this.wasm.companion_has_drafted_copy_outside_deck(
      JSON.stringify(poolNames),
      JSON.stringify(mainDeck),
      companion,
    );
  }

  checkRestorableSession(json: string): RestorableDraftSessionVerdict {
    this.assertActive();
    return this.wasm.check_restorable_draft_session(json) as RestorableDraftSessionVerdict;
  }

  initializeSealed(setPoolJson: string, difficulty: number, seed: number): DraftPlayerView {
    return this.replace(
      () => ({ type: "legacy", difficulty }),
      () => this.wasm.start_sealed_draft(setPoolJson, difficulty, seed) as DraftPlayerView,
    );
  }

  /** Start a Quick cube draft on the local FIFO runtime with `drafting`, at `nowMs`. */
  initializeCube(
    cubeListText: string,
    cubeName: string,
    settings: CubeDraftSettings,
    difficulty: number,
    seed: number,
    drafting: LocalFifoLlmDrafting,
    nowMs: number,
  ): LocalFifoSession {
    return this.replace(
      (result) => ({
        type: "local-fifo",
        owner: result.owner,
        issuedOwner: result.owner,
        difficulty,
        drafting,
      }),
      () => this.wasm.start_quick_cube_draft(
        cubeListText,
        cubeName,
        JSON.stringify(settings),
        difficulty,
        seed,
        JSON.stringify(drafting),
        BigInt(nowMs),
      ) as LocalFifoSession,
    );
  }

  submitPick(cardInstanceId: string): DraftPlayerView {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.submit_pick(cardInstanceId) as DraftPlayerView;
  }

  /**
   * Engine-authored LLM pick requests for this pod's eligible bot seats.
   *
   * Takes no seat list: which seats an LLM may draft for is decided by the
   * draft engine from its own roster, so the display layer never names one.
   * Read-only — no pick is applied and no session state changes.
   */
  buildLlmDraftPickRequests(
    endpointJson: string,
    setNames: Record<string, string>,
  ): LlmDraftPickRequest[] {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.buildLlmDraftPickRequests(
      endpointJson,
      JSON.stringify(setNames),
    ) as LlmDraftPickRequest[];
  }

  /**
   * Apply the human's pick, resolving each LLM seat's pick from its response.
   *
   * Per-seat fallback is the engine's: a response it cannot decode, or one
   * whose pack has moved on, leaves that seat to the heuristic bot in the same
   * pass. The pick always completes.
   */
  submitPickWithLlmBotPicks(
    cardInstanceId: string,
    responses: LlmDraftResponsePayload[],
  ): { view: DraftPlayerView; llmOutcomes: LlmDraftOutcome[] } {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.submitPickWithLlmBotPicks(
      cardInstanceId,
      JSON.stringify(responses),
    ) as { view: DraftPlayerView; llmOutcomes: LlmDraftOutcome[] };
  }

  submitPickWithDraftEffect(
    effectCardInstanceId: string,
    cardInstanceIds: string[],
  ): DraftPlayerView {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.submit_pick_with_draft_effect(
      effectCardInstanceId,
      JSON.stringify(cardInstanceIds),
    ) as DraftPlayerView;
  }

  autoPick(): DraftPlayerView {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.auto_pick() as DraftPlayerView;
  }

  getView(): DraftPlayerView {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.get_view() as DraftPlayerView;
  }

  submitDeck(
    mainDeck: string[],
    commanders: string[] = [],
    companion?: string | null,
    copySelection?: DraftDeckCopySelection,
  ): DraftPlayerView {
    this.assertActive();
    this.assertNotBlocked();
    if (copySelection !== undefined) {
      return this.wasm.submit_deck(
        JSON.stringify(mainDeck),
        JSON.stringify(commanders),
        companion,
        JSON.stringify(copySelection),
      ) as DraftPlayerView;
    }
    if (companion !== undefined && companion !== null) {
      return this.wasm.submit_deck(
        JSON.stringify(mainDeck),
        JSON.stringify(commanders),
        companion,
      ) as DraftPlayerView;
    }
    return this.wasm.submit_deck(
      JSON.stringify(mainDeck),
      JSON.stringify(commanders),
    ) as DraftPlayerView;
  }

  suggestDeck(): SuggestedDeck {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.suggest_deck() as SuggestedDeck;
  }

  suggestLands(spells: string[]): Record<string, number> {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.suggest_lands(JSON.stringify(spells)) as Record<string, number>;
  }

  suggestLandsForSeat(seat: number, spells: string[]): Record<string, number> {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.suggest_lands_for_seat(
      seat,
      JSON.stringify(spells),
    ) as Record<string, number>;
  }

  getBotDeck(botSeat: number): SuggestedDeck {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.get_bot_deck(botSeat) as SuggestedDeck;
  }

  prepareBotDeck(seat: number, mainDeck: string[], selection: DraftDeckCopySelection): AcceptedDraftCopyPartition {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.prepare_bot_deck(
      seat, JSON.stringify(mainDeck), JSON.stringify(selection),
    ) as AcceptedDraftCopyPartition;
  }

  loadCardDatabase(cardData: Uint8Array): number {
    this.assertActive();
    return this.wasm.load_card_database(cardData);
  }

  /**
   * The eight required base arguments end with `difficulty`, followed by
   * optional `draftSettings`, then the context the lease supplies, mirroring
   * the wasm export positionally. With the context, the engine owns the
   * session it installs and issues its owner, which the lease records.
   *
   * `difficulty` is the strength this pod's bot seats play at
   * (`map_difficulty`, 0..=4), and passing it stops a pod inheriting the
   * difficulty of whatever draft this tab ran before it — `DIFFICULTY` is
   * a per-thread cell in the engine with no reset.
   */
  createMultiplayerDraft(
    poolInput: PoolInput,
    seats: MultiplayerSeatDescriptor[],
    kind: Exclude<DraftKind, "Quick">,
    seed: number,
    draftCode: string,
    tournamentFormat: TournamentFormat,
    podPolicy: PodPolicy,
    difficulty: number,
    draftSettings?: MultiplayerDraftSettings,
  ): DraftPlayerView {
    const context = encodeMultiplayerDraftContext(Date.now());
    return this.replace(
      (created) => ({ type: "multiplayer", owner: created.owner, difficulty }),
      () => this.wasm.create_multiplayer_draft(
        JSON.stringify(poolInput),
        JSON.stringify(seats),
        DRAFT_KIND_WIRE_NUMBER[kind],
        seed,
        draftCode,
        tournamentFormat,
        podPolicy,
        difficulty,
        draftSettings === undefined ? undefined : JSON.stringify(draftSettings),
        context,
      ) as MultiplayerDraftSession,
    ).view;
  }

  submitPickForSeat(seat: number, cardInstanceIds: string[]): DraftPlayerView {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.submit_pick_for_seat(
      seat,
      JSON.stringify(cardInstanceIds),
    ) as DraftPlayerView;
  }

  submitPickWithDraftEffectForSeat(
    seat: number,
    effectCardInstanceId: string,
    cardInstanceIds: string[],
  ): DraftPlayerView {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.submit_pick_with_draft_effect_for_seat(
      seat,
      effectCardInstanceId,
      JSON.stringify(cardInstanceIds),
    ) as DraftPlayerView;
  }

  /**
   * One whole shared-stack turn decision for `seat`.
   *
   * Routed through `apply_draft_action` rather than a dedicated wasm export,
   * because `DraftAction::SharedStackDecision` is what the reducer accepts and
   * there is no pick-shaped export for it. `pile` is an optimistic-concurrency
   * check, not a selector: the cursor is the ENGINE's, and a second frame that
   * names a stale pile is refused `PileNotActive` instead of silently applying
   * to the next pile. Nothing here decides legality.
   *
   * Returns the filtered view for THAT seat, the same contract
   * `submit_pick_for_seat` has — not the host view. `revealed` prefixes are
   * viewer-scoped, so acknowledging a guest with seat 0's projection would hand
   * it somebody else's turn.
   */
  submitSharedStackDecisionForSeat(
    seat: number,
    pile: number,
    decision: SharedStackPileDecision,
  ): DraftPlayerView {
    this.assertActive();
    this.assertNotBlocked();
    this.wasm.apply_draft_action(
      JSON.stringify({ type: "SharedStackDecision", data: { seat, pile, decision } }),
    );
    return this.wasm.get_view_for_seat(seat) as DraftPlayerView;
  }

  /**
   * Resolve every consecutive shared-stack turn a BOT seat owns, and report
   * how many decisions the engine made.
   *
   * The loop, its bound and its termination proof are the engine's
   * (`resolve_shared_stack_bot_turns_inner`); this boundary only forwards the
   * call. It is deliberately NOT a decision-shaped method: the host cannot
   * name a pile or a decision here, so there is no second authority over what
   * a bot seat does.
   *
   * Returns the engine's `DraftDelta` list VERBATIM and untyped. There is no
   * TypeScript spelling of `DraftDelta` in this client and this method does not
   * introduce one: nothing here reads a delta's contents, and the host uses
   * only the LENGTH — empty means the engine moved nothing (the active seat is
   * human, the draft is over, or the session has no shared stack), so no
   * persistence fence is owed.
   */
  resolveSharedStackBotTurns(): unknown[] {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.resolve_shared_stack_bot_turns() as unknown[];
  }

  /**
   * The decision the ENGINE would apply for a seat whose turn must be resolved
   * without that seat choosing. `null` when there is no shared stack or the
   * seat has no legal move.
   *
   * The host asks this instead of scanning the published `legality` vector for
   * the first entry with no refusal. Same algorithm, but the engine folds
   * `SharedStackPileDecision::ALL` in declaration order while the client folded
   * whatever order the view happened to serialize -- agreement by coincidence
   * rather than by construction. Choosing a rules outcome is the reducer's job.
   */
  sharedStackForcedDecision(seat: number): SharedStackPileDecision | null {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.shared_stack_forced_decision(seat) as SharedStackPileDecision | null;
  }

  submitDeckForSeat(
    seat: number,
    mainDeck: string[],
    commanders: string[] = [],
    companion?: string | null,
    copySelection?: DraftDeckCopySelection,
    printings?: readonly DeckPrinting[],
  ): DraftSeatDeckSubmission {
    this.assertActive();
    this.assertNotBlocked();
    if (copySelection !== undefined || printings !== undefined) {
      return this.wasm.submit_deck_for_seat(
        seat, JSON.stringify(mainDeck), JSON.stringify(commanders), companion,
        copySelection === undefined ? undefined : JSON.stringify(copySelection),
        printings === undefined ? undefined : JSON.stringify(printings),
      ) as DraftSeatDeckSubmission;
    }
    if (companion !== undefined && companion !== null) {
      return this.wasm.submit_deck_for_seat(
        seat,
        JSON.stringify(mainDeck),
        JSON.stringify(commanders),
        companion,
      ) as DraftSeatDeckSubmission;
    }
    return this.wasm.submit_deck_for_seat(
      seat,
      JSON.stringify(mainDeck),
      JSON.stringify(commanders),
    ) as DraftSeatDeckSubmission;
  }

  getViewForSeat(seat: number): DraftPlayerView {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.get_view_for_seat(seat) as DraftPlayerView;
  }

  setSeatConnected(seat: number, connected: boolean): DraftPlayerView {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.set_seat_connected(seat, connected) as DraftPlayerView;
  }

  exportSession(): string {
    this.assertActive();
    this.assertNotBlocked();
    const runtime = engineSession?.runtime;
    return runtime?.type === "multiplayer"
      ? this.wasm.export_multiplayer_session(runtime.owner)
      : this.wasm.export_draft_session();
  }

  /**
   * Host-only original cube multiset for the next game launch. This is never
   * projected onto a participant or spectator draft view.
   */
  boosterPackPoolForGame(): string[] | null {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.booster_pack_pool_for_game() as string[] | null;
  }

  importSession(json: string, difficulty: number): DraftPlayerView {
    return this.replace(
      () => ({ type: "legacy", difficulty }),
      () => this.wasm.import_draft_session(json, difficulty) as DraftPlayerView,
    );
  }

  /** Restore a multiplayer draft from its export; the engine issues a new owner. */
  importMultiplayerSession(json: string, difficulty: number): DraftPlayerView {
    return this.replace(
      (restored) => ({ type: "multiplayer", owner: restored.owner, difficulty }),
      () => this.wasm.import_multiplayer_session(json, difficulty) as MultiplayerDraftSession,
    ).view;
  }

  /** Restore a local FIFO draft from its export; the engine issues a new owner. */
  importLocalFifoSession(json: string, difficulty: number): LocalFifoSession {
    return this.replace(
      (result) => ({
        type: "local-fifo",
        owner: result.owner,
        issuedOwner: result.owner,
        difficulty,
        drafting: "EngineBots",
      }),
      () => this.wasm.import_local_fifo_session(json, difficulty) as LocalFifoSession,
    );
  }

  /** Apply the local human's selection on its prompt at `nowMs`. */
  localFifoSelect(owner: LocalFifoOwner, selection: LocalFifoSelection, nowMs: number): DraftPlayerView {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.local_fifo_select(
      this.engineOwner(owner),
      JSON.stringify(selection),
      BigInt(nowMs),
    ) as DraftPlayerView;
  }

  /** Let the engine make the local human's selection on `promptId` at `nowMs`. */
  localFifoAutoSelect(owner: LocalFifoOwner, promptId: FifoPromptId, nowMs: number): DraftPlayerView {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.local_fifo_auto_select(
      this.engineOwner(owner),
      JSON.stringify(promptId),
      BigInt(nowMs),
    ) as DraftPlayerView;
  }

  /** The local draft's current view: seat 0's projection. */
  localFifoView(owner: LocalFifoOwner): DraftPlayerView {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.local_fifo_view(this.engineOwner(owner)) as DraftPlayerView;
  }

  /** Declare whether the bot seats are LLM drafters at `nowMs`; the engine runs the bots it leaves to itself. */
  localFifoSetLlmDrafting(
    owner: LocalFifoOwner,
    drafting: LocalFifoLlmDrafting,
    nowMs: number,
  ): DraftPlayerView {
    this.assertActive();
    this.assertNotBlocked();
    const view = this.wasm.local_fifo_set_llm_drafting(
      this.engineOwner(owner),
      JSON.stringify(drafting),
      BigInt(nowMs),
    ) as DraftPlayerView;
    const session = engineSession;
    if (session?.runtime.type === "local-fifo" && session.runtime.issuedOwner === owner) {
      engineSession = { ...session, runtime: { ...session.runtime, drafting } };
    }
    return view;
  }

  /** Engine-built LLM requests for every head an LLM seat's drafter is answering. Read-only. */
  localFifoBuildLlmRequests(
    owner: LocalFifoOwner,
    endpointJson: string,
    setNames: Record<string, string>,
  ): LocalFifoLlmPickRequest[] {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.local_fifo_build_llm_requests(
      this.engineOwner(owner),
      endpointJson,
      JSON.stringify(setNames),
    ) as LocalFifoLlmPickRequest[];
  }

  /** Hand one LLM seat's reply to the engine at `nowMs`; the engine uses it or falls back for that seat. */
  localFifoResolveLlmPick(
    owner: LocalFifoOwner,
    resolution: LocalFifoLlmPickResolution,
    nowMs: number,
  ): { view: DraftPlayerView; llmOutcome: LlmDraftOutcome } {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.local_fifo_resolve_llm_pick(
      this.engineOwner(owner),
      JSON.stringify(resolution),
      BigInt(nowMs),
    ) as { view: DraftPlayerView; llmOutcome: LlmDraftOutcome };
  }

  localFifoSubmitDeck(
    owner: LocalFifoOwner,
    mainDeck: string[],
    commanders: string[],
    nowMs: number,
    companion?: string | null,
    copySelection?: DraftDeckCopySelection,
  ): DraftPlayerView {
    this.assertActive();
    this.assertNotBlocked();
    if (copySelection !== undefined) {
      return this.wasm.local_fifo_submit_deck(
        this.engineOwner(owner),
        JSON.stringify(mainDeck),
        JSON.stringify(commanders),
        BigInt(nowMs),
        companion,
        JSON.stringify(copySelection),
      ) as DraftPlayerView;
    }
    if (companion !== undefined && companion !== null) {
      return this.wasm.local_fifo_submit_deck(
        this.engineOwner(owner),
        JSON.stringify(mainDeck),
        JSON.stringify(commanders),
        BigInt(nowMs),
        companion,
      ) as DraftPlayerView;
    }
    return this.wasm.local_fifo_submit_deck(
      this.engineOwner(owner),
      JSON.stringify(mainDeck),
      JSON.stringify(commanders),
      BigInt(nowMs),
    ) as DraftPlayerView;
  }

  localFifoSuggestDeck(owner: LocalFifoOwner): SuggestedDeck {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.local_fifo_suggest_deck(this.engineOwner(owner)) as SuggestedDeck;
  }

  localFifoSuggestLands(owner: LocalFifoOwner, spells: string[]): Record<string, number> {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.local_fifo_suggest_lands(
      this.engineOwner(owner),
      JSON.stringify(spells),
    ) as Record<string, number>;
  }

  localFifoBotDeck(owner: LocalFifoOwner, botSeat: number): SuggestedDeck {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.local_fifo_bot_deck(this.engineOwner(owner), botSeat) as SuggestedDeck;
  }

  localFifoBoosterPackPoolForGame(owner: LocalFifoOwner): string[] | null {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.local_fifo_booster_pack_pool_for_game(this.engineOwner(owner)) as string[] | null;
  }

  exportLocalFifoSession(owner: LocalFifoOwner): string {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.export_local_fifo_session(this.engineOwner(owner));
  }

  /**
   * Apply an explicit-time FIFO action (`Select`, `Control`, or `AdvanceClock`) at `nowMs`.
   * The returned deltas include the selections the engine's bot seats committed after it.
   */
  applyDraftActionAt(
    owner: LocalFifoOwner,
    action: PreparedDraftAction,
    nowMs: number,
  ): DraftDelta[] {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.apply_draft_action_at(
      this.engineOwner(owner),
      JSON.stringify(action),
      encodeDraftTime(nowMs),
    ) as DraftDelta[];
  }

  /**
   * Advance the active local FIFO session's core clock to `nowMs`.
   * The returned deltas include the selections the engine's bot seats committed after it.
   */
  advanceDraftClock(owner: LocalFifoOwner, nowMs: number): DraftDelta[] {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.advance_draft_clock(
      this.engineOwner(owner),
      encodeDraftTime(nowMs),
    ) as DraftDelta[];
  }

  /** Freeze the active local FIFO session's core clock at `nowMs`. */
  freezeDraftClock(
    owner: LocalFifoOwner,
    reason: FifoPausedState["reason"],
    nowMs: number,
  ): DraftDelta[] {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.freeze_draft_clock(
      this.engineOwner(owner),
      JSON.stringify(reason),
      encodeDraftTime(nowMs),
    ) as DraftDelta[];
  }

  /**
   * Resume the active local FIFO session's core clock at `nowMs`.
   * The returned deltas include the selections the engine's bot seats committed after it.
   */
  resumeDraftClock(owner: LocalFifoOwner, nowMs: number): DraftDelta[] {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.resume_draft_clock(
      this.engineOwner(owner),
      encodeDraftTime(nowMs),
    ) as DraftDelta[];
  }

  /** Read the clock-checked deterministic legal auto-selection for `seat` at `nowMs`. */
  legalDraftAutoSelection(
    owner: LocalFifoOwner,
    seat: number,
    nowMs: number,
  ): DraftSelectAction | null {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.legal_draft_auto_selection(
      this.engineOwner(owner),
      encodeDraftSeat(seat),
      encodeDraftTime(nowMs),
    ) as DraftSelectAction | null;
  }

  /** The session operations of the runtime that holds the Quick route's session. */
  quickSession(runtime: LocalDraftRuntime): QuickDraftSession {
    this.assertActive();
    this.assertNotBlocked();
    switch (runtime.kind) {
      case "legacy":
        return {
          exportSession: () => this.exportSession(),
          boosterPackPoolForGame: () => this.boosterPackPoolForGame(),
          botDeck: (botSeat) => this.getBotDeck(botSeat),
          suggestDeck: () => this.suggestDeck(),
          suggestLands: (spells) => this.suggestLands(spells),
          submitDeck: (mainDeck, commanders, _nowMs, companion, copySelection) =>
            this.submitDeck(mainDeck, commanders, companion, copySelection),
        };
      case "local-fifo": {
        const owner = runtime.owner;
        return {
          exportSession: () => this.exportLocalFifoSession(owner),
          boosterPackPoolForGame: () => this.localFifoBoosterPackPoolForGame(owner),
          botDeck: (botSeat) => this.localFifoBotDeck(owner, botSeat),
          suggestDeck: () => this.localFifoSuggestDeck(owner),
          suggestLands: (spells) => this.localFifoSuggestLands(owner, spells),
          submitDeck: (mainDeck, commanders, nowMs, companion, copySelection) =>
            this.localFifoSubmitDeck(owner, mainDeck, commanders, nowMs, companion, copySelection),
        };
      }
    }
  }

  allPicksSubmitted(): boolean {
    this.assertActive();
    this.assertNotBlocked();
    return this.wasm.all_picks_submitted();
  }

  draftProcedure(
    kind: Exclude<DraftKind, "Quick">,
    tournamentFormat: TournamentFormat,
  ): DraftProcedure {
    this.assertActive();
    return this.wasm.draft_procedure(
      DRAFT_KIND_WIRE_NUMBER[kind],
      tournamentFormat,
    ) as DraftProcedure;
  }

  draftLobbyMetadata(
    poolInput: PoolInput,
    kind: Exclude<DraftKind, "Quick">,
    podPolicy: PodPolicy,
  ): DraftLobbyMetadata {
    this.assertActive();
    return this.wasm.draft_lobby_metadata(
      JSON.stringify(poolInput),
      DRAFT_KIND_WIRE_NUMBER[kind],
      podPolicy,
    ) as DraftLobbyMetadata;
  }

  applyActionAndGetHostView(actionJson: string): DraftPlayerView {
    this.assertActive();
    this.assertNotBlocked();
    this.wasm.apply_draft_action(actionJson);
    return this.wasm.get_view_for_seat(0) as DraftPlayerView;
  }
}

let draftEngineOperationTail: Promise<void> = Promise.resolve();

export function withDraftEngineOperation<T>(
  work: (lease: DraftEngineOperationLease) => Promise<T> | T,
): Promise<T> {
  const operation = draftEngineOperationTail.then(async () => {
    const wasm = await ensureDraftWasm();
    const lease = new DraftEngineOperationLease(wasm);
    try {
      return await work(lease);
    } finally {
      lease.close();
    }
  });
  draftEngineOperationTail = operation.then(
    () => undefined,
    () => undefined,
  );
  return operation;
}

export async function drainDraftEngineOperations(): Promise<void> {
  await draftEngineOperationTail;
}

// ── DraftAdapter ────────────────────────────────────────────────────────

/**
 * Wraps draft-wasm exports with lazy loading and typed return values.
 *
 * Follows the WasmAdapter singleton pattern: WASM is loaded on first use,
 * then all subsequent calls are synchronous behind the async interface.
 * Per D-08: separate from engine-wasm, lazy-loaded only when entering draft.
 */
export class DraftAdapter {
  private binding: {
    owner: DraftEngineSessionOwner | null;
    retired: boolean;
    onInvalidated: () => void;
  } | null;
  private scopedLease: DraftEngineOperationLease | null = null;

  constructor(options?: { onInvalidated: () => void }) {
    this.binding = options
      ? { owner: null, retired: false, onInvalidated: options.onInvalidated }
      : null;
  }

  static forLease(lease: DraftEngineOperationLease, binding: DraftAdapter): DraftAdapter {
    lease.assertActive();
    const scoped = new DraftAdapter();
    scoped.binding = binding.binding;
    scoped.scopedLease = lease;
    return scoped;
  }

  rebind(owner: DraftEngineSessionOwner | null): void {
    if (!this.binding || this.binding.retired) {
      throw new Error("Stale draft engine binding");
    }
    const binding = this.binding;
    binding.owner = owner;
    if (owner !== null) {
      engineRetirements.set(owner, () => {
        if (!binding.retired && binding.owner === owner) {
          binding.retired = true;
          binding.owner = null;
          binding.onInvalidated();
        }
      });
    }
  }

  retire(): void {
    if (!this.binding) return;
    this.binding.retired = true;
    this.binding.owner = null;
  }

  isCurrent(): boolean {
    return (
      !this.binding
      || (
        !this.binding.retired
        && !engineBlocked
        && (this.binding.owner === null || this.binding.owner === engineSession?.owner)
      )
    );
  }

  private execute<T>(
    work: (lease: DraftEngineOperationLease) => T,
    mode: "stateful" | "stateless" | "replace" = "stateful",
  ): Promise<T> {
    const run = (lease: DraftEngineOperationLease): T => {
      lease.assertActive();
      if (mode !== "stateless") {
        if (engineBlocked) {
          throw new Error("Draft engine authority blocked");
        }
        if (
          this.binding
          && (
            this.binding.retired
            || (this.binding.owner !== null && this.binding.owner !== lease.currentOwner())
            || (mode === "stateful" && this.binding.owner === null)
          )
        ) {
          throw new Error("Stale draft engine binding");
        }
      }
      if (mode === "replace" && this.binding) {
        const replacing = this.binding;
        const previousBinding = replacing.owner;
        const previousEngineOwner = engineSession?.owner ?? null;
        replacing.owner = null;
        try {
          const result = work(lease);
          this.rebind(lease.currentOwner());
          return result;
        } catch (error) {
          if (!replacing.retired) {
            const unchanged = !engineBlocked && (engineSession?.owner ?? null) === previousEngineOwner;
            if (unchanged) {
              this.rebind(previousBinding);
            } else {
              replacing.retired = true;
              replacing.onInvalidated();
            }
          }
          throw error;
        }
      }
      return work(lease);
    };

    if (this.scopedLease) {
      const lease = this.scopedLease;
      try {
        return Promise.resolve(run(lease));
      } catch (error) {
        return Promise.reject(error);
      }
    }
    return withDraftEngineOperation(run);
  }

  async initialize(
    selection: SetPackSequence,
    difficulty: number,
    seed: number,
    drafting: LocalFifoLlmDrafting,
    nowMs: number,
  ): Promise<LocalFifoSession> {
    return this.execute(
      (lease) => lease.initialize(JSON.stringify(selection), difficulty, seed, drafting, nowMs),
      "replace",
    );
  }

  /**
   * The engine's final projection of physical copies for one display request
   * (`draft_core::view::project_pool_listing`): the copies the filter keeps by
   * primary group, each group in its final order, with the listing's matching
   * and total counts. Stateless — usable by P2P guests; no draft session is
   * required.
   *
   * A query searches rules text, which only the card database holds, so one is
   * loaded first. If it cannot be, the engine searches names and type lines.
   */
  async projectPoolListing(
    listing: readonly DraftCardInstance[],
    request: PoolListingRequest,
  ): Promise<PoolListingProjection> {
    if (request.filter.query.trim() !== "") {
      await withDraftCardDatabase(() => undefined).catch(() => undefined);
    }
    return this.execute((lease) => lease.projectPoolListing(listing, request), "stateless");
  }

  /**
   * The engine-owned filter option lists, computed from the pool instances
   * alone — for views whose delivered groups predate the option fields
   * (review round 5). Never reconstructed in the display layer.
   */
  async poolFilterOptions(pool: readonly DraftCardInstance[]): Promise<PoolFilterOptions> {
    return this.execute((lease) => lease.poolFilterOptions(pool), "stateless");
  }

  /**
   * CR 702.139a + CR 100.4b: whether a companion designation is backed by a
   * drafted pool copy outside the main deck. The engine's one rule (the same
   * one submission enforces); stateless, so P2P guests can ask it too.
   */
  async companionHasDraftedCopyOutsideDeck(
    poolNames: readonly string[],
    mainDeck: readonly string[],
    companion: string,
  ): Promise<boolean> {
    return this.execute(
      (lease) => lease.companionHasDraftedCopyOutsideDeck(poolNames, mainDeck, companion),
      "stateless",
    );
  }

  /**
   * Ask the draft engine whether a saved session passes its multiplayer
   * admission, without restoring it. Stateless: no draft session is
   * installed, read or changed.
   */
  async checkRestorableSession(json: string): Promise<RestorableDraftSessionVerdict> {
    return this.execute((lease) => lease.checkRestorableSession(json), "stateless");
  }

  async initializeSealed(
    selection: SetPackSequence,
    difficulty: number,
    seed: number,
  ): Promise<DraftPlayerView> {
    return this.execute(
      (lease) => lease.initializeSealed(JSON.stringify(selection), difficulty, seed),
      "replace",
    );
  }

  async initializeCube(
    cubeListText: string,
    cubeName: string,
    settings: CubeDraftSettings,
    difficulty: number,
    seed: number,
    drafting: LocalFifoLlmDrafting,
    nowMs: number,
  ): Promise<LocalFifoSession> {
    return this.execute(
      (lease) => lease.initializeCube(cubeListText, cubeName, settings, difficulty, seed, drafting, nowMs),
      "replace",
    );
  }

  async submitPick(cardInstanceId: string): Promise<DraftPlayerView> {
    return this.execute((lease) => lease.submitPick(cardInstanceId));
  }

  async submitPickWithDraftEffect(
    effectCardInstanceId: string,
    cardInstanceIds: string[],
  ): Promise<DraftPlayerView> {
    return this.execute((lease) =>
      lease.submitPickWithDraftEffect(effectCardInstanceId, cardInstanceIds),
    );
  }

  /** Let the bot AI pick the best card from the current pack for the player. */
  async autoPick(): Promise<DraftPlayerView> {
    return this.execute((lease) => lease.autoPick());
  }

  async getView(): Promise<DraftPlayerView> {
    return this.execute((lease) => lease.getView());
  }

  async submitDeck(
    mainDeck: string[],
    commanders: string[],
    companion?: string | null,
    copySelection?: DraftDeckCopySelection,
  ): Promise<DraftPlayerView> {
    return this.execute((lease) => lease.submitDeck(mainDeck, commanders, companion, copySelection));
  }

  async suggestDeck(): Promise<SuggestedDeck> {
    return this.execute((lease) => lease.suggestDeck());
  }

  async suggestLands(spells: string[]): Promise<Record<string, number>> {
    return this.execute((lease) => lease.suggestLands(spells));
  }

  async suggestLandsForSeat(seat: number, spells: string[]): Promise<Record<string, number>> {
    return this.execute((lease) => lease.suggestLandsForSeat(seat, spells));
  }

  async getBotDeck(botSeat: number): Promise<SuggestedDeck> {
    return this.execute((lease) => lease.getBotDeck(botSeat));
  }

  async prepareBotDeck(seat: number, mainDeck: string[], selection: DraftDeckCopySelection): Promise<AcceptedDraftCopyPartition> {
    return this.execute((lease) => lease.prepareBotDeck(seat, mainDeck, selection));
  }

  async boosterPackPoolForGame(): Promise<string[] | null> {
    return this.execute((lease) => lease.boosterPackPoolForGame());
  }

  async loadCardDatabase(cardData: Uint8Array): Promise<number> {
    return this.execute((lease) => lease.loadCardDatabase(cardData), "stateless");
  }

  // ── Multi-seat API (P2P Tournament Host) ─────────────────────────────

  /** See the lease method for the positional parameter order ending in `difficulty` and optional `draftSettings`. */
  async createMultiplayerDraft(
    poolInput: PoolInput,
    seats: MultiplayerSeatDescriptor[],
    kind: Exclude<DraftKind, "Quick">,
    seed: number,
    draftCode: string,
    tournamentFormat: TournamentFormat,
    podPolicy: PodPolicy,
    difficulty: number,
    draftSettings?: MultiplayerDraftSettings,
  ): Promise<DraftPlayerView> {
    return this.execute(
      (lease) => lease.createMultiplayerDraft(
        poolInput,
        seats,
        kind,
        seed,
        draftCode,
        tournamentFormat,
        podPolicy,
        difficulty,
        ...(draftSettings === undefined ? [] : [draftSettings]),
      ),
      "replace",
    );
  }

  async applyDraftActionAt(
    owner: LocalFifoOwner,
    action: PreparedDraftAction,
    nowMs: number,
  ): Promise<DraftDelta[]> {
    return this.execute((lease) => lease.applyDraftActionAt(owner, action, nowMs));
  }

  async advanceDraftClock(owner: LocalFifoOwner, nowMs: number): Promise<DraftDelta[]> {
    return this.execute((lease) => lease.advanceDraftClock(owner, nowMs));
  }

  async freezeDraftClock(
    owner: LocalFifoOwner,
    reason: FifoPausedState["reason"],
    nowMs: number,
  ): Promise<DraftDelta[]> {
    return this.execute((lease) => lease.freezeDraftClock(owner, reason, nowMs));
  }

  async resumeDraftClock(owner: LocalFifoOwner, nowMs: number): Promise<DraftDelta[]> {
    return this.execute((lease) => lease.resumeDraftClock(owner, nowMs));
  }

  async legalDraftAutoSelection(
    owner: LocalFifoOwner,
    seat: number,
    nowMs: number,
  ): Promise<DraftSelectAction | null> {
    return this.execute((lease) => lease.legalDraftAutoSelection(owner, seat, nowMs));
  }

  /**
   * Submit one whole CR 903.13b pick step for a seat. The engine owns the
   * session-specific cardinality; this boundary serializes the full step.
   */
  async submitPickForSeat(seat: number, cardInstanceIds: string[]): Promise<DraftPlayerView> {
    return this.execute((lease) => lease.submitPickForSeat(seat, cardInstanceIds));
  }

  /**
   * One whole shared-stack turn decision for `seat`. See the lease method for
   * why `pile` travels with the decision and why legality is not asked here.
   */
  async submitSharedStackDecisionForSeat(
    seat: number,
    pile: number,
    decision: SharedStackPileDecision,
  ): Promise<DraftPlayerView> {
    return this.execute((lease) =>
      lease.submitSharedStackDecisionForSeat(seat, pile, decision));
  }

  /**
   * Drive every consecutive bot-owned shared-stack turn. See the lease method
   * for why the engine owns the loop and why the deltas are returned untyped.
   */
  async resolveSharedStackBotTurns(): Promise<unknown[]> {
    return this.execute((lease) => lease.resolveSharedStackBotTurns());
  }

  async sharedStackForcedDecision(seat: number): Promise<SharedStackPileDecision | null> {
    return this.execute((lease) => lease.sharedStackForcedDecision(seat));
  }

  /** The engine-owned per-kind procedure axes; never re-derived by the UI. */
  async draftProcedure(
    kind: Exclude<DraftKind, "Quick">,
    tournamentFormat: TournamentFormat,
  ): Promise<DraftProcedure> {
    return this.execute((lease) => lease.draftProcedure(kind, tournamentFormat), "stateless");
  }

  /** Engine-owned pre-start lobby projection for a P2P pod. */
  async draftLobbyMetadata(
    poolInput: PoolInput,
    kind: Exclude<DraftKind, "Quick">,
    podPolicy: PodPolicy,
  ): Promise<DraftLobbyMetadata> {
    return this.execute(
      (lease) => lease.draftLobbyMetadata(poolInput, kind, podPolicy),
      "stateless",
    );
  }

  async submitPickWithDraftEffectForSeat(
    seat: number,
    effectCardInstanceId: string,
    cardInstanceIds: string[],
  ): Promise<DraftPlayerView> {
    return this.execute((lease) =>
      lease.submitPickWithDraftEffectForSeat(seat, effectCardInstanceId, cardInstanceIds),
    );
  }

  async submitDeckForSeat(
    seat: number,
    mainDeck: string[],
    commanders: string[],
    companion?: string | null,
    copySelection?: DraftDeckCopySelection,
    printings?: readonly DeckPrinting[],
  ): Promise<DraftSeatDeckSubmission> {
    return this.execute((lease) => lease.submitDeckForSeat(seat, mainDeck, commanders, companion, copySelection, printings));
  }

  async getViewForSeat(seat: number): Promise<DraftPlayerView> {
    return this.execute((lease) => lease.getViewForSeat(seat));
  }

  /**
   * Mark a human seat as connected or disconnected. Drives the
   * `seats[*].connected` field on subsequent views.
   */
  async setSeatConnected(seat: number, connected: boolean): Promise<DraftPlayerView> {
    return this.execute((lease) => lease.setSeatConnected(seat, connected));
  }

  async exportSession(): Promise<string> {
    return this.execute((lease) => lease.exportSession());
  }

  async importSession(json: string, difficulty: number): Promise<DraftPlayerView> {
    return this.execute((lease) => lease.importMultiplayerSession(json, difficulty), "replace");
  }

  async allPicksSubmitted(): Promise<boolean> {
    return this.execute((lease) => lease.allPicksSubmitted());
  }

  // ── Tournament actions (route through apply_draft_action → get host view) ──

  private async applyActionAndGetHostView(actionJson: string): Promise<DraftPlayerView> {
    return this.execute((lease) => lease.applyActionAndGetHostView(actionJson));
  }

  async generatePairings(): Promise<DraftPlayerView> {
    return this.applyActionAndGetHostView(
      JSON.stringify({ type: "GeneratePairings" }),
    );
  }

  async reportMatchResult(matchId: string, winnerSeat: number | null): Promise<DraftPlayerView> {
    return this.applyActionAndGetHostView(
      JSON.stringify({ type: "ReportMatchResult", data: { match_id: matchId, winner_seat: winnerSeat } }),
    );
  }

  async advanceRound(): Promise<DraftPlayerView> {
    return this.applyActionAndGetHostView(
      JSON.stringify({ type: "AdvanceRound" }),
    );
  }

  async replaceSeatWithBot(seat: number, name?: string): Promise<DraftPlayerView> {
    return this.applyActionAndGetHostView(
      JSON.stringify({ type: "ReplaceSeatWithBot", data: { seat, name } }),
    );
  }
}

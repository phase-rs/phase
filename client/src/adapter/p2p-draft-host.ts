import { workspaceStatesEqual } from "../components/draft/workspace/types";
/**
 * P2P Draft Tournament Host.
 *
 * Runs the authoritative DraftSession via draft-wasm and coordinates
 * an 8-player draft pod over PeerJS DataChannels. Follows the same
 * hub-and-spoke topology as `P2PHostAdapter` (game host), but speaks
 * the `DraftP2PMessage` protocol instead of `P2PMessage`.
 *
 * Requirements: P2P-01, P2P-03, P2P-05, P2P-06, P2P-07.
 */

import { DraftAdapter, draftViewPresentation, EMPTY_DRAFT_POOL_GROUPS, isSharedStackDistribution, prepareWorkspacePolicy, resolveDeckRegistration, workspacePolicyPrepared } from "./draft-adapter";
import type { AcceptedDraftCopyPartition, DraftCardInstance, DraftEngineOperationLease, DraftEngineSessionOwner, DraftLobbyMetadata, DraftPlayerView, MultiplayerSeatDescriptor, PairingView, PoolInput, SeatPublicView, SharedStackPileDecision } from "./draft-adapter";
import type { DraftKind, DraftProcedure, MultiplayerDraftSettings, PackDistribution, PodPolicy, TournamentFormat } from "./draft-adapter";
import { Draft27IncompatibilityError, requireDraft27HostValue } from "./draft-compatibility";
import {
  createDraftPeerSession,
  type DraftPeerSession,
} from "../network/draftPeerSession";
import { submitDeckList } from "../services/deckSubmission";
import { parseRoomCode, peerIdForRoom, type BufferedGuestFrame } from "../network/connection";
import type { TransportConnection, TransportPeer } from "../network/transport";
import {
  deckPayloadFingerprint,
  draftRoomCredentialVerifier,
  hasExactDraftDeckIntent,
  normalizeDraftPlayerView,
  ownerArtRows,
  DRAFT_PROTOCOL_VERSION,
  DraftPauseReason,
  FIFO_UNSUPPORTED_BY_RUNTIME,
  isDraftFifoMessage,
} from "../network/draftProtocol";
import type {
  AcceptedDraftDeckOwner,
  DraftDeckExactIntent,
  CommanderSeatDecks,
  DraftCommanderLaunch,
  DraftDeckPayload,
  DraftMatchBinding,
  DraftMatchDeckPayload,
  DraftMatchLaunch,
  DraftMatchSettlement,
  DraftRoomBinding,
  DraftFifoMessage,
  DraftP2PMessage,
  DraftReceivedMessage,
  DraftReconnectRejectionKind,
} from "../network/draftProtocol";
import type { DeckCardCount, DeckPrinting, MatchConfig, MatchScore } from "./types";
import {
  clearDraftHostSession,
  clearOwnedDraftHostSession,
  isDraftRoomLaunchForSeat,
  releaseDraftHostSession,
  releaseDraftHostSessionAfterSave,
  saveDraftHostSession,
  saveOwnedDraftHostSession,
  type DraftHostSessionOwner,
  type DraftHostSessionTransfer,
  type PersistedDraftHostSession,
} from "../services/draftPersistence";
import {
  MAX_MATERIALIZED_VIRTUAL_BASICS,
  validateWorkspaceState,
  type DraftWorkspaceState,
} from "../components/draft/workspace/types";
import { reconcileDraftWorkspace } from "../components/draft/workspace/workspacePlacement";
import { projectWorkspaceMainDeck } from "../components/draft/workspace/workspaceProjection";
import { assertNever } from "../utils/assertNever";

export function ordinaryP2PDraftRoute(kind: DraftKind, matchConfig: MatchConfig): boolean {
  return (kind === "Premier" || kind === "Sealed") && matchConfig?.match_type === "Bo1";
}

export function usesExactP2PDraftDecks(view: DraftPlayerView, kind = view.kind): boolean {
  return view.p2p_deck_submission !== "NamesOnly" && ordinaryP2PDraftRoute(kind, view.match_config);
}

function matchConfigForView(view: DraftPlayerView): MatchConfig {
  return view.match_config;
}
import {
  commandAcknowledgement,
  draftIntergameDigest,
  IntergameCommandController,
  matchesCommandAcknowledgement,
  type DraftIntergameCommand,
  type DraftIntergameCommandAck,
} from "../services/intergameCommandLedger";
import { assignAvatarForSeat } from "../services/playerAvatars";

/**
 * Prepare a host snapshot for the publicly retrievable P2P backup endpoint.
 *
 * IndexedDB keeps the full host snapshot and is the only durable location from
 * which a host can resume. The HTTP backup is reachable by a derivable host
 * peer id, so it is a public projection, never an authority. The server
 * repeats this redaction at its trust boundary.
 *
 * That includes a shared-stack draft's `shared_stack`, whose `main_stack` is
 * the draw order every pile is derived from: publishing it would solve the only
 * decision that format contains. The engine deliberately refuses to restore a
 * drafting shared-stack snapshot that has had it removed, so the public backup
 * is non-resumable for a live shared-stack pod by design — IndexedDB stays the
 * resumable copy.
 */
function sanitizePublicBackup(
  snapshot: PersistedDraftHostSession,
): Omit<PersistedDraftHostSession, "seatTokens" | "kickedTokens"> {
  // Never mutate the IndexedDB authority while preparing an upload. JSON is
  // appropriate here because PersistedDraftHostSession is deliberately a JSON
  // wire shape; unlike a shallow spread it also isolates nested poolInput and
  // match launch records.
  const publicSnapshot = JSON.parse(JSON.stringify(snapshot)) as PersistedDraftHostSession;
  const rawPublicSnapshot = publicSnapshot as unknown as Record<string, unknown>;
  delete rawPublicSnapshot.seatTokens;
  delete rawPublicSnapshot.kickedTokens;
  delete rawPublicSnapshot.booster_pack_pool;
  // DECK COPIES. Another seat's submitted deck is private until its match
  // launches it, and the backup row is readable by any pod guest who can derive
  // the host peer id. `payloadFingerprint` is the submitted card-name/count JSON
  // itself, not a one-way hash, and a workspace snapshot is the seat's
  // main/sideboard partition. IndexedDB keeps both for recovery. Mirrors
  // `P2P_BACKUP_SECRET_KEYS` in `server-core::p2p_backup_guard`.
  delete rawPublicSnapshot.deckSubmissionReceipts;
  delete rawPublicSnapshot.perSeatWorkspaceSnapshots;
  delete publicSnapshot.acceptedDeckOwners;
  delete publicSnapshot.matchBindings;
  delete publicSnapshot.settlementOutbox;
  delete publicSnapshot.settlementReceipts;
  // DIGESTS OF DECK-BEARING PAYLOADS. `draftIntergameDigest` is an unsalted,
  // deterministic 32-bit checksum: a pod member who already knows a candidate
  // deck or partition can test guesses against it offline, so a retained digest
  // is a verification oracle for the very contents removed above.
  delete rawPublicSnapshot.launchDigests;
  // STORAGE GENERATION. The committed generation is a local compare-and-write
  // token stamped by IndexedDB persistence; it is not part of the public
  // projection. A client-side entry only: it is absent from the server list.
  delete rawPublicSnapshot.generation;

  redactPoolInputCubeList(publicSnapshot.poolInput);
  redactMatchLaunchPools(rawPublicSnapshot.matchLaunches);
  redactIntergameCommandLaunchPools(rawPublicSnapshot.intergameCommands);
  redactBo3StateDecks(rawPublicSnapshot.bo3State);
  redactDraftSessionPoolAndChaos(rawPublicSnapshot);
  return publicSnapshot;
}

function redactPoolInputCubeList(poolInput: unknown): void {
  if (!isJsonRecord(poolInput) || !isJsonRecord(poolInput.data)) return;
  delete poolInput.data.cube_list_text;
}

/** A launch descriptor's decks (`deckPayload` for host/bot launches,
 * `localDeck` for a guest launch) are another seat's private contents. The whole
 * payload goes, which also removes the booster pool it carries. */
function redactLaunchDecks(launch: Record<string, unknown>): void {
  delete launch.deckPayload;
  delete launch.localDeck;
  delete launch.roomAdmission;
  delete launch.binding;
}

function redactMatchLaunchPools(matchLaunches: unknown): void {
  if (!Array.isArray(matchLaunches)) return;
  for (const matchLaunch of matchLaunches) {
    if (!isJsonRecord(matchLaunch) || !isJsonRecord(matchLaunch.launch)) continue;
    redactLaunchDecks(matchLaunch.launch);
  }
}

/** Bo3 phase data keeps its phase but not each seat's main/sideboard partition. */
function redactBo3StateDecks(bo3State: unknown): void {
  if (!Array.isArray(bo3State)) return;
  for (const match of bo3State) {
    if (isJsonRecord(match)) delete match.decks;
  }
}

/** Held Bo3 commands retain their original launch payload for recovery, and a
 * `SubmitSideboard` command carries the submitted partition itself. Both are
 * just as public in an HTTP backup as an ordinary match launch. */
function redactIntergameCommandLaunchPools(intergameCommands: unknown): void {
  if (!Array.isArray(intergameCommands)) return;
  for (const command of intergameCommands) {
    if (!isJsonRecord(command)) continue;
    if (isJsonRecord(command.launchPayload)) redactLaunchDecks(command.launchPayload);
    if (isJsonRecord(command.payload)) {
      delete command.payload.main;
      delete command.payload.sideboard;
    }
    // Checksums of the launch / sideboard payload just redacted (see the
    // `launchDigests` note in `sanitizePublicBackup`).
    delete command.launchDigest;
    delete command.payloadDigest;
    delete command.receiptId;
  }
}

function redactDraftSessionPoolAndChaos(snapshot: Record<string, unknown>): void {
  const draftSessionJson = snapshot.draftSessionJson;
  if (typeof draftSessionJson === "string") {
    try {
      const session: unknown = JSON.parse(draftSessionJson);
      if (!isJsonRecord(session)) {
        delete snapshot.draftSessionJson;
        return;
      }
      redactDraftSessionObject(session);
      snapshot.draftSessionJson = JSON.stringify(session);
    } catch {
      // An opaque string cannot be safely redacted, so it cannot appear in the
      // public backup projection.
      delete snapshot.draftSessionJson;
    }
  } else if (isJsonRecord(draftSessionJson)) {
    redactDraftSessionObject(draftSessionJson);
  } else if (draftSessionJson !== null) {
    delete snapshot.draftSessionJson;
  }
}

function redactDraftSessionObject(session: Record<string, unknown>): void {
  delete session.booster_pack_pool;
  delete session.shared_stack;
  // EVERY SEAT'S DRAFTED CARDS, and the booster a seat is mid-pick on. A pool is
  // private in every draft kind, and under a shared stack it is the format's
  // central secret — guessing the opponent's pool is most of what a Winston
  // player is doing. The backup row is reachable by anyone who can derive the
  // host peer id, which a guest in the pod can, so this must not travel.
  //
  // Mirrors `NESTED_DRAFT_SECRET_KEYS` in `server-core::p2p_backup_guard`, which
  // strips the same fields again on store and on echo. Two redactors rather than
  // one because this side is what a host uploads and that side is what any
  // caller reads back; neither is allowed to rely on the other having run.
  delete session.pools;
  delete session.current_pack;
  // THE BOOSTERS A SEAT HAS NOT OPENED YET. Not a shared-stack field — a
  // pick-and-pass pod's undealt packs are just as private, and knowing them is
  // knowing every card still to come. Listed last but redacted on the same
  // terms: the mirror above is only true if it is complete.
  delete session.packs_by_seat;
  // EVERY SEAT'S ACCEPTED DECK. Private until the match launches it to the
  // opponent. Mirrors `submitted_decks` in `NESTED_DRAFT_SECRET_KEYS`.
  delete session.submitted_decks;
  // EVERY SEAT'S PICK LOG AND REMOVED LOG CARDS. Reveals other seats' picks
  // during play. Mirrors `pick_log` / `removed_pick_log_cards` in
  // `NESTED_DRAFT_SECRET_KEYS`.
  delete session.pick_log;
  delete session.removed_pick_log_cards;
  if (isJsonRecord(session.config)) {
    // THE SEED IS THE DRAW ORDER. `main_stack`'s order "is the `rng_seed`'s
    // secret" (`draft_core::types`), so shipping the seed while stripping the
    // stack hands back exactly what stripping the stack protected: every pile,
    // predictable. Zeroed rather than deleted, to match the Rust guard's
    // `config.insert("rng_seed", 0)` — the public copy stays shaped like a
    // config and stays deliberately non-resumable.
    session.config.rng_seed = 0;
    redactChaosAssignmentsFromSource(session.config.source);
  }
}

function redactChaosAssignmentsFromSource(source: unknown): boolean {
  if (!isJsonRecord(source)) return false;

  let redacted = false;
  const redactSetLayout = (layout: unknown): void => {
    if (!isJsonRecord(layout) || !("candidate_codes" in layout) || !("assignments" in layout)) {
      return;
    }
    delete layout.assignments;
    redacted = true;
  };

  // `DraftSource`'s canonical serde output is adjacent-tagged. The older
  // externally tagged form is accepted too so a legacy transport shape cannot
  // bypass this client defense before the server applies its matching redaction.
  redactSetLayout(source.Set);
  if (source.type === "Set") redactSetLayout(source.data);
  redactSetLayout(source);
  return redacted;
}

function isJsonRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

// ── Types ──────────────────────────────────────────────────────────────

/** Tracks Bo3 match state between games for a single pairing. */
interface Bo3MatchState {
  seatA: number;
  seatB: number;
  submittedA: boolean;
  submittedB: boolean;
  loserSeat: number | null;
  gameNumber: number;
  score: MatchScore;
  decks: Array<{ seat: number; main: DeckCardCount[]; sideboard: DeckCardCount[] }>;
}

interface GuestLandSuggestionReservation {
  readonly session: DraftPeerSession;
  readonly requestId: string;
}

/**
 * How the end of a draft came out: its record `deleted`; `kept`, because every
 * try to delete it failed; or `takenOver` by another tab, which it now belongs to.
 */
export type DraftHostTerminalOutcome = "deleted" | "kept" | "takenOver";

export type DraftHostEvent =
  | { type: "seatJoined"; seatIndex: number; displayName: string }
  | { type: "seatReconnected"; seatIndex: number }
  | { type: "seatDisconnected"; seatIndex: number }
  | { type: "seatKicked"; seatIndex: number; reason: DraftPauseReason | string }
  | { type: "lobbyUpdate"; seats: SeatPublicView[]; joined: number; total: number }
  | { type: "lobbyFull" }
  | { type: "draftStarted"; view: DraftPlayerView }
  /** `cardInstanceIds` = the cards this seat drafted in this step, on both the normal and the draft-effect path. */
  | { type: "pickReceived"; seatIndex: number; cardInstanceIds: string[] }
  | { type: "roundComplete" }
  | { type: "draftComplete" }
  | { type: "deckSubmitted"; seatIndex: number }
  | { type: "allDecksSubmitted" }
  | { type: "draftPaused"; reason: DraftPauseReason }
  | { type: "draftResumed" }
  | { type: "error"; message: string }
  | { type: "viewUpdated"; view: DraftPlayerView; acceptedDeckOwner?: AcceptedDraftDeckOwner }
  | { type: "deckOwnerAccepted"; view: DraftPlayerView; acceptedDeckOwner: AcceptedDraftDeckOwner }
  | { type: "pairingsGenerated"; round: number; pairings: PairingView[] }
  | { type: "matchStart"; launch: DraftMatchLaunch }
  /**
   * CR 903.13a: a completed Commander pod's launch into ONE shared N-seat game.
   * The host is always pod seat 0, so this is how the HOST receives its own
   * launch — `sendCommanderLaunches` includes the local seat in the recipient
   * set and `sendToSeat`'s seat-0 arm turns that send into this event.
   */
  | { type: "commanderLaunch"; launch: DraftCommanderLaunch }
  | { type: "matchResultReceived"; matchId: string; winnerSeat: number | null }
  | { type: "roundAdvanced" }
  | { type: "timerExpired" }
  /**
   * The pick clock's current reading, for the HOST'S OWN store.
   *
   * The clock lives entirely on the host: `draft-core` publishes
   * `timer_remaining_ms: None` on every view, and the countdown reaches guests
   * only through the `draft_timer_sync` broadcast — which by construction does
   * not reach the host. So without this the one player who owns the clock is
   * the one player who cannot see it, in every draft kind. That is tolerable
   * where a timeout picks a card out of a pack the player is already staring
   * at; it is not tolerable under a shared stack, where expiry TAKES THE PILE,
   * and the host is half the pod in a two-seat game and all of it against bots.
   */
  | { type: "timerTick"; remainingMs: number }
  | {
      type: "bo3SideboardPrompt";
      matchId: string;
      gameNumber: number;
      score: MatchScore;
      loserSeat: number | null;
      timerMs: number;
    }
  | {
      type: "bo3ChoosePlayDraw";
      matchId: string;
      gameNumber: number;
      score: MatchScore;
      timerMs: number;
    }
  | { type: "bo3GameStart"; matchId: string; gameNumber: number; firstPlayerSeat: number }
  | { type: "bo3SideboardPromptSent"; matchId: string }
  | { type: "bo3BothSideboardsSubmitted"; matchId: string }
  | { type: "bo3GameStarted"; matchId: string; gameNumber: number }
  | { type: "bo3AuthorizedCommand"; command: DraftIntergameCommand; acknowledgement: DraftIntergameCommandAck };

type DraftHostEventListener = (event: DraftHostEvent) => void;

/** The host events that no later view carries, so a dropped one stays owed. */
type OwedEventPayload = Extract<
  DraftHostEvent,
  { type: "draftStarted" | "roundComplete" | "roundAdvanced" }
>;

/**
 * A publication that a committed result owes the guests or the host's own
 * consumers. It is memory only: it is never persisted and never on the wire.
 * Each entry records the engine epoch it was made in, so an entry that
 * outlives its installation is never delivered.
 */
type OwedPublication =
  | { kind: "views"; epoch: number; recipients: Map<number, string | null> }
  | { kind: "lobby"; epoch: number }
  | { kind: "pause"; epoch: number }
  | { kind: "graceExpired"; epoch: number; seat: number; token: string | null; reduced: boolean }
  | {
      kind: "kick";
      epoch: number;
      seat: number;
      token: string | null;
      session: DraftPeerSession | undefined;
      reason: string;
    }
  | {
      kind: "disconnect";
      epoch: number;
      seat: number;
      token: string | null;
      session: DraftPeerSession;
      reduced: boolean;
    }
  | { kind: "event"; epoch: number; event: OwedEventPayload }
  | {
      kind: "seatMessage";
      epoch: number;
      seat: number;
      token: string | null;
      key: string;
      message: SeatMessage;
      revision: number;
      inFlight: Map<DraftPeerSession, number>;
      /** Accepted on a session the seat did not hold at settlement; discharged without a send if that session is the seat's again. */
      acceptedBy: { session: DraftPeerSession; revision: number } | null;
    }
  | {
      kind: "matchTail";
      epoch: number;
      phase: "sideboard" | "playDraw" | "gameStart";
      matchId: string;
      gameNumber: number;
      timerMs: number;
    }
  | { kind: "backupCleanup"; epoch: number };

/** The messages `sendToSeat` carries: one seat's share of a committed result. */
type SeatMessage = Extract<
  DraftP2PMessage,
  {
    type:
      | "draft_match_start"
      | "draft_commander_launch"
      | "draft_bo3_sideboard_prompt"
      | "draft_bo3_play_draw_prompt"
      | "draft_bo3_game_start"
      | "draft_bo3_intergame_authorized"
      | "draft_bo3_score_update"
      | "draft_paused"
      | "draft_error";
  }
>;

type OwedEventEntry = Extract<OwedPublication, { kind: "event" }>;
type SeatMessageEntry = Extract<OwedPublication, { kind: "seatMessage" }>;
type MatchTailEntry = Extract<OwedPublication, { kind: "matchTail" }>;

type GraceExpiredEntry = Extract<OwedPublication, { kind: "graceExpired" }>;
type KickEntry = Extract<OwedPublication, { kind: "kick" }>;
type DisconnectEntry = Extract<OwedPublication, { kind: "disconnect" }>;

/**
 * `delivered` and `dropped` leave the ledger; `kept` waits for the gate;
 * `handed` stays in the ledger until the session that took it accepts it.
 */
type OwedOutcome = "delivered" | "kept" | "dropped" | "handed";

/**
 * What `sendToSeat` did with a message: `accepted` by the seat (seat 0's
 * emit, or a send its session already accepted); `handed` to the session with
 * its acceptance pending, or unkeyed; `inFlight` when the same entry is
 * already queued on that session; `owed` when the seat cannot take it now.
 */
type SeatSendOutcome = "accepted" | "handed" | "inFlight" | "owed";

/** Whether two wire messages carry the same content, ignoring absent fields. */
function sameWireContent(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (Array.isArray(a)) {
    return Array.isArray(b) && a.length === b.length && a.every((item, index) => sameWireContent(item, b[index]));
  }
  if (a === null || b === null || typeof a !== "object" || typeof b !== "object" || Array.isArray(b)) return false;
  const left = Object.entries(a as Record<string, unknown>).filter(([, v]) => v !== undefined);
  const right = b as Record<string, unknown>;
  const rightKeys = Object.keys(right).filter((k) => right[k] !== undefined);
  return left.length === rightKeys.length && left.every(([k, v]) => sameWireContent(v, right[k]));
}

function owedKey(entry: OwedPublication): string {
  switch (entry.kind) {
    case "views":
    case "lobby":
    case "pause":
    case "backupCleanup":
      return entry.kind;
    case "graceExpired":
    case "kick":
    case "disconnect":
      return `${entry.kind}:${entry.seat}`;
    case "event":
      return `event:${entry.event.type}`;
    case "seatMessage":
      return `seatMessage:${entry.seat}:${entry.key}`;
    case "matchTail":
      return `matchTail:${entry.phase}:${entry.matchId}:${entry.gameNumber}`;
    default:
      return assertNever(entry);
  }
}

/**
 * The identity of a seat message within the owed ledger, or null for one the
 * requester retries itself and the ledger never holds. A new `SeatMessage`
 * member does not compile until it is keyed here.
 */
function owedSeatMessageKey(msg: SeatMessage): string | null {
  switch (msg.type) {
    case "draft_bo3_sideboard_prompt":
      return `sideboard:${msg.matchId}:${msg.gameNumber}`;
    case "draft_bo3_play_draw_prompt":
      return `playDraw:${msg.matchId}:${msg.gameNumber}`;
    case "draft_bo3_game_start":
      return `gameStart:${msg.matchId}:${msg.gameNumber}`;
    case "draft_bo3_intergame_authorized":
      return `intergame:${msg.command.commandId}`;
    case "draft_match_start":
      return `matchStart:${msg.launch.matchId}`;
    case "draft_bo3_score_update":
      return `score:${msg.matchId}`;
    case "draft_paused":
      return "pause";
    case "draft_error":
    case "draft_commander_launch":
      return null;
    default:
      return assertNever(msg);
  }
}

/**
 * A continuation a committed transition owes once its failed save heals: the
 * engine-state predicate, the success path's own function, and whether it
 * waits out an effective pause (a draft turn never moves while paused).
 */
type HealContinuation = {
  owes: (view: DraftPlayerView) => boolean;
  run: (view: DraftPlayerView) => Promise<void>;
  whilePaused: "defer" | "run";
};

/**
 * The bot turns a committed pick or replacement still owes, for the pick step
 * its own drive would run in: the remainder of a timed-out pick sweep, or the
 * bot drive with the event option its success path passes.
 */
type OwedBotTurns =
  | { step: string; kind: "sweep" }
  | { step: string; kind: "drive"; emit: boolean };

/** Where a heal continuation stands: none owed, owed at the next heal, or held for the next resume. */
type HealContinuationState = "settled" | "owed" | "awaitingResume";

type CommittedStateOwes = "pairings" | "launches" | "draftTurns" | null;

/**
 * What a committed draft status still owes, read off the engine's view alone.
 * `Pairing` is written by the last deck submission and by a round advance, and
 * neither generates the pairings the window exists for; `MatchInProgress`
 * owes the launches of its open pairings; `Drafting` may owe its bots' turns.
 */
function committedStateOwes(view: DraftPlayerView): CommittedStateOwes {
  switch (view.status) {
    case "Pairing":
      return "pairings";
    case "MatchInProgress":
      return "launches";
    case "Drafting":
      return "draftTurns";
    default:
      return null;
  }
}

/**
 * Whether a bot holds the shared stack's turn in the engine's view. Every
 * success path that hands the turn to a bot drives it, so a bot holds the turn
 * at rest only when that drive did not run.
 */
function botHoldsSharedStackTurn(view: DraftPlayerView): boolean {
  if (!view.shared_stack) return false;
  const active = view.shared_stack.active_seat;
  return view.seats.some((seat) => seat.seat_index === active && seat.is_bot);
}

/** A pairing of the current round that is still to be played or being played. */
function isOpenPairing(view: DraftPlayerView, pairing: PairingView): boolean {
  return (
    pairing.round === view.current_round
    && (pairing.status === "Pending" || pairing.status === "InProgress")
  );
}

function findOpenPairing(view: DraftPlayerView, matchId: string): PairingView | undefined {
  return view.pairings.find((pairing) => pairing.match_id === matchId && isOpenPairing(view, pairing));
}

/** The seats an entry is owed to, each with the token the entry was made for. */
function owedScope(entry: OwedPublication): ReadonlyMap<number, string | null> {
  switch (entry.kind) {
    case "views":
      return entry.recipients;
    case "graceExpired":
    case "kick":
    case "disconnect":
    case "seatMessage":
      return new Map([[entry.seat, entry.token]]);
    case "lobby":
    case "pause":
    case "event":
    case "matchTail":
    case "backupCleanup":
      return new Map();
    default:
      return assertNever(entry);
  }
}

/**
 * What the publish gate does with each host event it drops. A new event type
 * does not compile until it is dispositioned here.
 */
type EventDisposition =
  | "owedViews"
  | "owedEvent"
  | "senderOwed"
  | "rebuilt"
  | "ephemeral"
  | "noop"
  | "seatAddressed"
  | "exempt";

const EVENT_DISPOSITION = {
  seatJoined: "noop",
  seatReconnected: "noop",
  seatDisconnected: "noop",
  seatKicked: "noop",
  lobbyUpdate: "senderOwed",
  lobbyFull: "noop",
  draftStarted: "owedEvent",
  pickReceived: "noop",
  roundComplete: "owedEvent",
  draftComplete: "rebuilt",
  deckSubmitted: "noop",
  allDecksSubmitted: "noop",
  draftPaused: "senderOwed",
  draftResumed: "senderOwed",
  error: "exempt",
  viewUpdated: "owedViews",
  deckOwnerAccepted: "owedViews",
  pairingsGenerated: "rebuilt",
  matchStart: "seatAddressed",
  commanderLaunch: "seatAddressed",
  matchResultReceived: "noop",
  roundAdvanced: "owedEvent",
  timerExpired: "ephemeral",
  timerTick: "ephemeral",
  bo3SideboardPrompt: "seatAddressed",
  bo3ChoosePlayDraw: "seatAddressed",
  bo3GameStart: "seatAddressed",
  bo3SideboardPromptSent: "seatAddressed",
  bo3BothSideboardsSubmitted: "seatAddressed",
  bo3GameStarted: "seatAddressed",
  bo3AuthorizedCommand: "seatAddressed",
} as const satisfies Record<DraftHostEvent["type"], EventDisposition>;

function isOwedEventPayload(event: DraftHostEvent): event is OwedEventPayload {
  return event.type === "draftStarted" || event.type === "roundComplete" || event.type === "roundAdvanced";
}

/**
 * The deck funnel's two callers.  An inbound wire command names the connection
 * that delivered it; the public host-local API has no wire recipient at all,
 * so a seat-zero peer can never become a synthetic recipient for a host-local
 * reducer failure.
 */
type DeckSubmissionOrigin =
  | { kind: "network"; deliverySession: DraftPeerSession | undefined }
  | { kind: "hostLocal" };

/** Default grace window for guest reconnect during draft. */
const DRAFT_GRACE_PERIOD_MS = 60_000;

/**
 * Booster size the lobby view advertises before any pack is opened. A POOL
 * property, not a `DraftProcedure` axis — the host has no session to read one
 * from, and the authoritative view replaces it the moment the draft starts.
 * Named so `cards_per_pack` and the `pack_sizes` array it fills cannot drift
 * apart. See `buildLobbyView`.
 */
const LOBBY_PLACEHOLDER_CARDS_PER_PACK = 14;

/** Arena-style escalating pick timer durations (ms). Index = pick number (0-based). */
const PICK_TIMER_DURATIONS_MS: readonly number[] = [
  75_000, 70_000, 65_000, 58_000, 52_000, 46_000,
  40_000, 34_000, 28_000, 23_000, 20_000, 18_000, 16_000, 15_000,
];

function pickTimerDurationMs(pickNumber: number): number {
  return PICK_TIMER_DURATIONS_MS[Math.min(pickNumber, PICK_TIMER_DURATIONS_MS.length - 1)];
}

/** A host seed controls both card collation and private Chaos assignments. */
function hostDraftSeed(): number {
  const values = new Uint32Array(1);
  crypto.getRandomValues(values);
  return values[0]!;
}

// The backup server accepts exactly six uppercase ASCII alphanumerics as a
// `draft_code` (`is_valid_draft_code`, crates/phase-server/src/admin.rs) and
// answers 400 to anything else. Reduced modulo 36^6 from one 32-bit draw; the
// code is a public row key, so the slight modulo bias is not a secrecy concern.
const DRAFT_CODE_LENGTH = 6;
const DRAFT_CODE_SPACE = 36 ** DRAFT_CODE_LENGTH;

/**
 * A public draft code, drawn from its OWN randomness.
 *
 * DELIBERATELY NOT DERIVED FROM `hostDraftSeed()`. The code is public in the
 * strongest sense available here: it keys the backup row in the URL
 * (`/p2p-draft-backup/<code>`) and travels inside the backup body. The host
 * seed is the opposite -- it orders the shared stack, and `main_stack`'s order
 * "is the `rng_seed`'s secret" (`draft_core::types`), which is why
 * `redactDraftSessionObject` zeroes `config.rng_seed` out of that very payload.
 *
 * A code built as `seed.toString(16)` handed that secret straight back in the
 * row's own key: `parseInt(code.slice(6), 16)` recovers the seed, and the seed
 * regenerates every pile. Zeroing the field while publishing a reversible
 * encoding of it protected nothing. Two independent draws, so the public
 * identifier carries no information about the private one.
 */
function hostDraftCode(): string {
  const values = new Uint32Array(1);
  crypto.getRandomValues(values);
  return (values[0]! % DRAFT_CODE_SPACE).toString(36).toUpperCase().padStart(DRAFT_CODE_LENGTH, "0");
}

/**
 * `count` distinct random cards from `pack`, or the whole pack if it is shorter.
 * Distinctness is required: `apply_pick_inner` refuses a repeated id with
 * `DuplicatePickCardId`.
 *
 * D-02: random selection in TypeScript is a display-layer violation and is
 * PRE-EXISTING here. This generalises it from one card to N so a Commander pod
 * does not deadlock; it does not fix it.
 *
 * `count` comes from `DraftPlayerView.required_pick_count`, a REQUIRED field that
 * production always publishes. The shape guard below exists because
 * `slice(0, count)` with an `undefined` count returns the WHOLE pack: a future
 * hand-built stub view that omits the field would silently submit every card in
 * the pack instead of failing loudly. It gates on the SHAPE only — a legitimate
 * `0` (an emptied pack) still returns `[]`, which the engine refuses on its own
 * terms with `WrongPickCardCount`.
 */
function randomDistinctCards(pack: DraftCardInstance[], count: number): string[] {
  if (!Number.isInteger(count)) {
    throw new Error(`randomDistinctCards: required_pick_count must be an integer, got ${count}`);
  }
  const indices = pack.map((_, i) => i);
  for (let i = indices.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [indices[i], indices[j]] = [indices[j], indices[i]];
  }
  return indices.slice(0, count).map((i) => pack[i].instance_id);
}

interface PickOptions {
  acknowledge?: boolean;
  emit?: boolean;
  persist?: boolean;
  resolveBots?: boolean;
}

interface ExportedDraftSession {
  pools?: Array<Array<{ instance_id: string; name: string }>>;
  submitted_decks?: Record<
    string,
    {
      seat: number;
      main_deck: string[];
      /**
       * CR 903.3: the seat's designated commander(s). Optional because the Rust
       * field carries `#[serde(default)]` and a session exported before the
       * plural-submission wire landed has none.
       */
      commanders?: string[];
      companion?: string | null;
      printings?: DeckPrinting[];
      accepted_copy_partition?: AcceptedDraftCopyPartition;
    }
  >;
}

function acceptedRegistration(partition: AcceptedDraftCopyPartition): DraftDeckPayload["acceptedRegistration"] {
  return {
    main_slots: partition.main_slots.map((copy) => copy ? {
      kind: "physical", name: copy.name, printing: copy.printing,
    } : { kind: "virtual" }),
    sideboard: partition.sideboard.map(({ name, printing }) => ({ name, printing })),
    companion_index: partition.companion_index,
  };
}

/**
 * The single constructor of a `DraftDeckPayload`.
 *
 * `commander` defaults to `[]`, so every existing caller is byte-identical in
 * behaviour and the four CR 905.1a kinds are untouched.
 */
function deckPayload(
  mainDeck: string[],
  sideboard: string[],
  commander: string[] = [],
  companion: string[] = [],
): DraftDeckPayload {
  // An absent companion keeps the pre-companion payload shape.
  return { main_deck: mainDeck, sideboard, commander, ...(companion.length > 0 ? { companion } : {}) };
}

function deckCardCounts(cards: readonly string[]): DeckCardCount[] {
  const counts = new Map<string, number>();
  for (const card of cards) counts.set(card, (counts.get(card) ?? 0) + 1);
  return [...counts].map(([name, count]) => ({ name, count }));
}

function deckSubmission(deck: DraftDeckPayload): { main: DeckCardCount[]; sideboard: DeckCardCount[] } {
  return {
    main: deckCardCounts(deck.main_deck),
    sideboard: deckCardCounts(deck.sideboard),
  };
}

/** Sideboarding may move cards between zones, but cannot change a player's pool. */
function preservesDeckPool(
  deck: DraftDeckPayload,
  main: readonly DeckCardCount[],
  sideboard: readonly DeckCardCount[],
): boolean {
  const submitted = new Map<string, number>();
  for (const card of [...main, ...sideboard]) {
    if (!Number.isSafeInteger(card.count) || card.count < 0) return false;
    submitted.set(card.name, (submitted.get(card.name) ?? 0) + card.count);
  }
  const original = new Map<string, number>();
  for (const name of [...deck.main_deck, ...deck.sideboard]) {
    original.set(name, (original.get(name) ?? 0) + 1);
  }
  return submitted.size === original.size
    && [...submitted].every(([name, count]) => original.get(name) === count);
}

function hashStringToSeed(value: string): number {
  let hash = 5381;
  for (let i = 0; i < value.length; i++) {
    hash = ((hash * 33) ^ value.charCodeAt(i)) | 0;
  }
  return hash >>> 0;
}

/**
 * CR 100.4b: a names-only registration's sideboard, as the draft engine
 * resolves it (`resolveDeckRegistration` on the names route) -- the same
 * registration every names-only export, saved deck and Bo3 seed reads. The
 * host runs the draft engine, so it is always prepared here.
 */
function sideboardFromPool(
  session: ExportedDraftSession,
  seat: number,
  mainDeck: string[],
): string[] {
  const registration = resolveDeckRegistration({
    route: "names",
    pool: (session.pools?.[seat] ?? []).map(({ instance_id, name }) => ({ instance_id, name })),
    main_deck: mainDeck.map((name) => ({ kind: "named" as const, name })),
  });
  if (registration === null) throw new Error("The draft engine is not ready to register this deck");
  return registration.sideboard;
}

// ── P2PDraftHost ───────────────────────────────────────────────────────

type DraftHostLifecycle =
  | "standalone"
  | "provisional"
  | "installed"
  | "quiescing"
  | "quiesced"
  | "retired"
  | "blocked"
  | "closed";

/** A first-contact join or reconnect frame is a few hundred bytes; anything larger is not one. */
const MAX_HELD_FIRST_FRAME_BYTES = 16 * 1024;

interface HeldGuestConnection {
  readonly conn: TransportConnection;
  frame: BufferedGuestFrame | undefined;
  /** Stop listening on the connection; the entry keeps no listener afterwards. */
  readonly detach: () => void;
}

type HostStorageBinding =
  | { type: "owned"; owner: DraftHostSessionOwner }
  | { type: "transfer"; transfer: DraftHostSessionTransfer }
  | null;

function sameStorageBinding(a: HostStorageBinding, b: HostStorageBinding): boolean {
  if (a === b) return true;
  if (a === null || b === null) return false;
  if (a.type === "owned" && b.type === "owned") {
    return a.owner === b.owner;
  }
  if (a.type === "transfer" && b.type === "transfer") {
    return a.transfer === b.transfer;
  }
  return false;
}

interface HostResultBinding {
  generation: number;
  storage: HostStorageBinding;
  persistenceId: string;
  engineEpoch: number;
  forceBackupUpload: boolean;
}

type HostResultState =
  | { kind: "clean"; generation: number }
  | (HostResultBinding & {
      kind: "dirty";
      localSnapshot?: PersistedDraftHostSession;
      deckRevision?: number;
    })
  | (HostResultBinding & {
      kind: "captured";
      snapshot: PersistedDraftHostSession;
      deckRevision?: number;
    })
  | (HostResultBinding & {
      kind: "blocked";
      reason: string;
      snapshot?: PersistedDraftHostSession;
    });

export class P2PDraftHost {
  private readonly boundAdapter = new DraftAdapter({
    onInvalidated: () => this.retireInstallation(),
  });
  private adapter: DraftAdapter = this.boundAdapter;
  private lifecycle: DraftHostLifecycle = "standalone";
  private installedViaTransaction = false;
  private storage: HostStorageBinding = null;
  private engineEpoch = 0;
  private timerGeneration = 0;
  private preparedEvents: DraftHostEvent[] = [];
  private preparedConnections: HeldGuestConnection[] = [];
  private activeReads = new Set<Promise<unknown>>();
  private detachedContinuations = new Set<Promise<void>>();
  private deferredDisconnects = new Map<
    number,
    { session: DraftPeerSession; token: string | undefined }
  >();
  private terminalOwner: DraftHostSessionOwner | null = null;
  private terminalRetryStep = 0;
  private terminalRetryTimer: ReturnType<typeof setTimeout> | null = null;
  private settleTerminalOutcome!: (outcome: DraftHostTerminalOutcome) => void;
  /** How this draft's end came out, once no try can change it any more. A try that fails and is made again settles nothing. */
  readonly terminalOutcome = new Promise<DraftHostTerminalOutcome>((resolve) => {
    this.settleTerminalOutcome = resolve;
  });

  /**
   * The engine-owned per-kind axes, fetched once in `initialize()`. Snapshotted
   * rather than read live, and correctly so: `procedure()` is a pure function
   * of the kind, and the kind is immutable for this host's lifetime, so a live
   * read could not differ.
   */
  private procedure: DraftProcedure | null = null;
  /** Engine-owned pre-start lobby metadata projected via `draft-wasm`. */
  private lobbyMetadata: DraftLobbyMetadata | null = null;
  private listeners: DraftHostEventListener[] = [];

  private guestSessions = new Map<number, DraftPeerSession>();
  private seatTokens = new Map<number, string>();
  private seatNames = new Map<number, string>();
  private kickedTokens = new Set<string>();
  /**
   * The absolute end of a guest's current reconnect episode. It survives a
   * successful tentative reconnect so a later drop cannot grant a new window.
   */
  private reconnectDeadlines = new Map<number, number>();
  private disconnectedSeats = new Map<
    number,
    { deadlineAt: number; timer: ReturnType<typeof setTimeout> | null }
  >();
  private expiredDisconnectedSeats = new Set<number>();
  private picksThisRound = new Set<number>();

  private draftStarted = false;
  // Admission and every later launch bind to the same pod, including after a
  // failed start. Generate its public identity before the lobby admits guests.
  private draftCode = hostDraftCode();
  private draftSeed: number | null = null;
  private activePodSize: number;
  private hostConnectionUnsub: (() => void) | null = null;
  /** Explicit host intent, independent from transient disconnected seats. */
  private manualPause = false;
  private paused = false;
  /** What guests and the host's consumers were last told: `null` means running. */
  private publishedPause: DraftPauseReason | null = null;
  private timerInterval: ReturnType<typeof setInterval> | null = null;
  private timerRemainingMs = 0;
  private timerEndAt = 0;
  private timerContext: "pick" | "sideboard" | "playdraw" | null = null;
  private timerTargetMatchId: string | null = null;
  private frozenTimer: { context: "pick" | "sideboard" | "playdraw"; remainingMs: number; matchId: string | null } | null = null;
  private bo3State = new Map<string, Bo3MatchState>();
  /** Registered decks are captured at match launch and become the first
   * authority-owned default for an unchanged sideboard submission. */
  private matchDecks = new Map<string, Map<number, DraftDeckPayload>>();
  /** Full launch records let the host mint a timeout command under the same
   * immutable launch digest the participant originally received. */
  private matchLaunches = new Map<string, Map<number, DraftMatchLaunch>>();
  /** Private issuer for the durable Pending → Authorized → Executing → Receipted ledger. */
  private intergameCommands = new IntergameCommandController();
  private launchDigests = new Map<string, Map<number, string>>();
  /** Durable pod-issued authority records, keyed by match ID. */
  private matchBindings = new Map<string, DraftMatchBinding>();
  /** Write-ahead settlement records; retained until the reducer accepts them. */
  private settlementOutbox = new Map<string, DraftMatchSettlement>();
  /** Immutable receipt per match makes retries idempotent. */
  private settlementReceipts = new Map<string, { receiptId: string; revision: number }>();
  /** Submission id → immutable payload receipt. Persisted before its acknowledgement. */
  private deckSubmissionReceipts = new Map<string, { seat: number; payloadFingerprint: string; acceptedRevision?: number }>();
  private acceptedDeckOwners = new Map<number, AcceptedDraftDeckOwner>();
  /** A reducer result awaiting its authoritative write, including before export succeeds. */
  private deckAcceptanceRevision = 0;
  private persistedDeckAcceptanceRevision = 0;
  /** Prevent duplicate local visibility while a connected guest retries its receipt. */
  private publishedDeckSubmissions = new Set<string>();

  // Server backup upload state (D-08)
  private backupEndpoint: string | null = null;
  private picksSinceLastBackup = 0;
  private persistQueue = Promise.resolve();
  /** Durable state of the current host result until committed or rolled back. */
  private resultState: HostResultState = { kind: "clean", generation: 0 };
  private resultGeneration = 0;
  /**
   * The result generation at which a heal pass last failed. A flush that finds
   * nothing newer to save does not ask for the pass again, so a failing pass and
   * a failing drain cannot keep requesting each other.
   */
  private failedHealGeneration: number | null = null;
  private pendingPersistRequests = 0;
  private ownedReducerCount = 0;
  private pickTimerExpired = false;
  private pickTimerSweepGeneration: number | null = null;
  private durabilityRetryTimer: ReturnType<typeof setTimeout> | null = null;
  private durabilityRetryInFlight = false;
  private durabilityRetryStep = 0;
  private pickStep: { key: string; drafting: boolean } | null = null;
  private bo3TimerSweepGeneration: number | null = null;
  private pendingSharedStackPostSave = false;
  /**
   * The bot turns a committed pick or replacement still owes: set before that
   * transition's save, cleared when a bot drive completes.
   */
  private pendingBotTurnsPostSave: OwedBotTurns | null = null;
  private dispatchedIntergameCommands = new Set<string>();
  private emittedBothSideboards = new Set<string>();
  /**
   * The receipted intergame commands whose continuation (play/draw or game
   * start) a committed receipt still owes: set before the receipt's save,
   * cleared when the continuation runs.
   */
  private pendingReceiptContinuationsPostSave = new Set<string>();
  /**
   * The publications a committed result still owes, keyed by `owedKey`. A
   * delivery removes what it delivers; a gate that drops one leaves it here.
   */
  private owed = new Map<string, OwedPublication>();
  private owedDrain: Promise<void> | null = null;
  private owedDrainAgain = false;
  /**
   * `owed` when a transient owner-write failure left a committed transition's
   * continuation unrun; read once when durability returns.
   */
  private healContinuation: HealContinuationState = "settled";
  /** Counts the failed owner writes that left a continuation owed; a pass discharges only if none landed during it. */
  private healFailuresNoted = 0;
  private healPass: Promise<void> | null = null;
  private healPassAgain = false;
  /** Authoritative guest actions cannot race a snapshot/export boundary. */
  private mutationQueue = Promise.resolve();
  private pendingMutations = 0;
  /** One connected guest may have one queued or in-flight land suggestion. */
  private guestLandSuggestionReservations = new Map<number, GuestLandSuggestionReservation>();
  /** Admissions mutate token state before their durability fence, so serialize them. */
  private admissionQueue = Promise.resolve();
  private perSeatWorkspaceSnapshots = new Map<number, DraftWorkspaceState>();
  private persistenceClosed = false;
  private disposal: Promise<void> | null = null;
  private terminalSettlement: Promise<void> | null = null;
  /**
   * The strength this pod's BOT seats play at, as `map_difficulty`'s 0..=4
   * index — `2` is Medium, the same default (and the same indexing) as
   * `draftStore`'s `difficulty: 2` and its `DIFFICULTY_NAMES`.
   *
   * It is a field rather than a literal at the call site because the engine's
   * `DIFFICULTY` cell is per-thread and sticky: whatever a pod does NOT say, it
   * inherits from the last draft this tab ran. One named place to set it is
   * what a lobby control will need, and that control is a follow-up — until it
   * exists, every pod deliberately gets Medium rather than a leftover.
   */
  private readonly botDifficulty = 2;

  /** Has this host already fetched the card database for its bot seats? See
   *  `loadCardDatabaseForSharedStackBots`, which owns the reason. */
  private cardDatabaseLoaded = false;
  private draftSettings: MultiplayerDraftSettings | undefined;
  private static readonly BACKUP_INTERVAL_PICKS = 5;
  /** Long enough for a full snapshot on a slow uplink; the requests are best-effort. */
  private static readonly BACKUP_REQUEST_TIMEOUT_MS = 30_000;
  /** The upload in flight and the one waiting behind it; it never rejects. */
  private backupUploads: Promise<void> = Promise.resolve();
  /** The snapshot of the waiting upload; a newer one takes its place. */
  private waitingBackup: PersistedDraftHostSession | null = null;
  /** Set once the backup's delete was first asked for. No upload is sent from then on, whatever came of the delete. */
  private backupEnded = false;
  /** The backup delete that is open or succeeded, shared by everything that ends the draft. It never rejects. */
  private backupDelete: Promise<void> | null = null;
  /** The id the room is registered under. The peer has none while it reconnects, or once it is destroyed. */
  private readonly hostPeerId: string;

  constructor(
    private readonly hostPeer: TransportPeer,
    private readonly onGuestConnected: (
      handler: (conn: TransportConnection, firstFrame?: BufferedGuestFrame) => void,
    ) => () => void,
    private readonly poolInput: PoolInput,
    private readonly kind: Exclude<DraftKind, "Quick">,
    private readonly podSize: number,
    private readonly hostDisplayName: string,
    private readonly tournamentFormat: TournamentFormat,
    private readonly podPolicy: PodPolicy,
    private readonly gracePeriodMs: number = DRAFT_GRACE_PERIOD_MS,
    private readonly persistenceId?: string,
    private readonly roomCode?: string,
    backupEndpoint?: string,
    draftSettings?: MultiplayerDraftSettings,
  ) {
    if (persistenceId && (!roomCode || parseRoomCode(roomCode) !== roomCode)) {
      throw new Error("Persistent draft hosts require a canonical room code");
    }
    this.hostPeerId = roomCode ? peerIdForRoom(roomCode) : hostPeer.id;
    // Host is always seat 0
    this.seatNames.set(0, hostDisplayName);
    this.activePodSize = podSize;
    this.backupEndpoint = backupEndpoint ?? null;
    this.draftSettings = draftSettings === undefined ? undefined : structuredClone(draftSettings);
  }

  // ── Event emitter ──────────────────────────────────────────────────

  onEvent(listener: DraftHostEventListener): () => void {
    this.listeners.push(listener);
    return () => {
      this.listeners = this.listeners.filter((l) => l !== listener);
    };
  }

  private ownerProjection(seat: number): { acceptedDeckOwner?: AcceptedDraftDeckOwner } {
    const acceptedDeckOwner = this.acceptedDeckOwners.get(seat);
    return acceptedDeckOwner ? { acceptedDeckOwner } : {};
  }

  private assertInstallationHeld(): void {
    if (this.lifecycle === "retired") {
      throw new Error("Stale draft host installation");
    }
    if (this.lifecycle === "blocked") {
      throw new Error("Blocked draft host installation");
    }
  }

  private assertActiveReadAccess(allowClosingMutation = false): void {
    this.assertInstallationHeld();
    if (this.resultState.kind === "blocked") {
      throw new Error(this.resultState.reason);
    }
    if (this.lifecycle === "quiesced") {
      throw new Error("Draft host installation is quiesced");
    }
    if (
      (this.persistenceClosed || this.lifecycle === "closed")
      && !(allowClosingMutation && !this.installedViaTransaction && this.pendingMutations > 0)
    ) {
      throw new Error("Draft host is closed");
    }
  }

  private assertInstallationAccess(): void {
    this.assertActiveReadAccess(false);
  }

  private assertSynchronousDurableRead(): void {
    if (this.resultState.kind === "blocked") {
      throw new Error(this.resultState.reason);
    }
    if (
      this.persistenceId
      && (
        this.resultState.kind !== "clean"
        || this.pendingPersistRequests > 0
        || this.pendingMutations > 0
      )
    ) {
      throw new Error("Draft host state is awaiting durability");
    }
  }

  private assertCleanDurableState(
    expected?: { generation: number; storage: HostStorageBinding; engineEpoch: number },
  ): { generation: number; storage: HostStorageBinding; engineEpoch: number } {
    this.assertInstallationAccess();
    if (
      this.persistenceId
      && (this.resultState.kind !== "clean" || this.pendingPersistRequests > 0)
    ) {
      throw new Error("Draft host state is awaiting durability");
    }
    const current = {
      generation: this.resultState.generation,
      storage: this.storage,
      engineEpoch: this.engineEpoch,
    };
    if (
      expected
      && (
        current.generation !== expected.generation
        || !sameStorageBinding(current.storage, expected.storage)
        || current.engineEpoch !== expected.engineEpoch
      )
    ) {
      throw new Error("Draft host state changed while reading durable snapshot");
    }
    return current;
  }

  private canPublish(): boolean {
    return (
      !this.persistenceClosed
      && this.resultState.kind === "clean"
      && this.pendingPersistRequests === 0
      && (
        this.lifecycle === "standalone"
        || this.lifecycle === "installed"
        || this.lifecycle === "quiescing"
      )
    );
  }

  private static readonly DURABILITY_RETRY_DELAYS_MS = [1_000, 2_000, 4_000, 8_000, 16_000, 30_000];

  private canRetryDurability(): boolean {
    return (
      !this.persistenceClosed
      && (this.lifecycle === "standalone" || this.lifecycle === "installed")
      && (this.resultState.kind === "dirty" || this.resultState.kind === "captured")
    );
  }

  private requestDurabilityRetry(): void {
    if (this.durabilityRetryTimer !== null || this.durabilityRetryInFlight) return;
    if (!this.canRetryDurability()) return;
    const delays = P2PDraftHost.DURABILITY_RETRY_DELAYS_MS;
    const delay = delays[Math.min(this.durabilityRetryStep, delays.length - 1)];
    this.durabilityRetryStep++;
    this.durabilityRetryTimer = setTimeout(() => {
      this.durabilityRetryTimer = null;
      void this.attemptDurabilityRetry();
    }, delay);
  }

  private cancelDurabilityRetry(): void {
    if (this.durabilityRetryTimer !== null) {
      clearTimeout(this.durabilityRetryTimer);
      this.durabilityRetryTimer = null;
    }
  }

  private async attemptDurabilityRetry(): Promise<void> {
    if (!this.canRetryDurability()) {
      this.durabilityRetryStep = 0;
      return;
    }
    this.durabilityRetryInFlight = true;
    try {
      // The queue's pre-flush is the heal; what the healed transitions still
      // owe runs in the heal continuation pass it requests.
      await this.enqueueAuthoritativeMutation(async () => {});
    } catch {
      // The persist funnel already classified the failure.
    } finally {
      this.durabilityRetryInFlight = false;
    }
    if (this.resultState.kind === "clean" || this.resultState.kind === "blocked") {
      this.durabilityRetryStep = 0;
      return;
    }
    this.requestDurabilityRetry();
  }

  /**
   * Reads a failed owner write. A lost owner race and a write against an
   * already blocked storage lane can never succeed later, so they are
   * "blocked"; every other failure may be a transient storage outage. The
   * conflict class is recognised by its own name because a value import would
   * break every suite that substitutes the persistence module.
   */
  private classifyOwnerWriteFailure(error: unknown): "blocked" | "transient" {
    if (
      error instanceof Error
      && (error.name === "DraftHostRecordConflictError"
        || error.message === "Blocked draft host storage authority")
    ) {
      return "blocked";
    }
    return "transient";
  }

  /** Blocks the host on a failure that can never heal; returns whether it did. */
  private blockOnOwnerWriteFailure(error: unknown): boolean {
    if (this.classifyOwnerWriteFailure(error) !== "blocked") return false;
    if (this.resultState.kind !== "blocked") {
      this.blockUncompensatedResult(error instanceof Error ? error.message : String(error));
    }
    return true;
  }

  private noteOwnerWriteFailure(error: unknown): void {
    if (this.blockOnOwnerWriteFailure(error)) return;
    this.healContinuation = "owed";
    this.healFailuresNoted++;
    this.requestDurabilityRetry();
  }

  private timerCallbackMayRun(): boolean {
    if (this.canArmTimers()) return true;
    if (this.pendingPersistRequests === 0) this.requestDurabilityRetry();
    return false;
  }

  private canArmTimers(): boolean {
    return this.canPublish() && this.lifecycle !== "quiescing";
  }

  private emit(event: DraftHostEvent): void {
    if (event.type === "viewUpdated") event = { ...event, ...this.ownerProjection(0) };
    if (this.lifecycle === "provisional") {
      this.preparedEvents.push(event);
      return;
    }
    const disposition: EventDisposition = EVENT_DISPOSITION[event.type];
    if (!this.canPublish() && disposition !== "exempt") {
      this.recordDroppedEvent(event, disposition);
      return;
    }
    if (disposition === "owedEvent") this.owed.delete(`event:${event.type}`);
    for (const listener of this.listeners) {
      listener(event);
    }
  }

  private recordDroppedEvent(event: DraftHostEvent, disposition: EventDisposition): void {
    if (disposition === "owedViews") {
      this.recordViews([0]);
    } else if (disposition === "owedEvent" && isOwedEventPayload(event)) {
      this.recordOwed({ kind: "event", epoch: this.engineEpoch, event });
    }
  }

  private restoredDeckSubmission: DraftPlayerView["p2p_deck_submission"];

  /**
   * Keep every reducer-return seam on one raw admission boundary.  A caller
   * must use the value returned here; a later `getViewForSeat` cannot bless an
   * already refused mutation result. Carry the restored pod's compatibility
   * route with every admitted view.
   */
  private admitHostView(view: DraftPlayerView): DraftPlayerView {
    const admitted = requireDraft27HostValue(view);
    return this.restoredDeckSubmission
      ? { ...admitted, p2p_deck_submission: this.restoredDeckSubmission } : admitted;
  }

  private async readInstalled<T>(operation: () => Promise<T>): Promise<T> {
    this.assertInstallationAccess();
    const read = (async () => {
      while (
        this.pendingMutations > 0
        || this.resultState.kind !== "clean"
        || this.pendingPersistRequests > 0
      ) {
        if (this.pendingMutations > 0) {
          await this.mutationQueue;
        }
        this.assertInstallationAccess();
        if (this.resultState.kind !== "clean" || this.pendingPersistRequests > 0) {
          await this.flushPendingResult();
        }
        this.assertInstallationAccess();
      }
      const value = await operation();
      this.assertInstallationAccess();
      return value;
    })();
    this.activeReads.add(read);
    try {
      return await read;
    } finally {
      this.activeReads.delete(read);
    }
  }

  private async awaitAdmittedHostView(
    producer: () => Promise<DraftPlayerView>,
  ): Promise<DraftPlayerView> {
    this.assertActiveReadAccess(true);
    const task = producer();
    this.activeReads.add(task);
    try {
      const value = await task;
      this.assertActiveReadAccess(true);
      return this.admitHostView(value);
    } finally {
      this.activeReads.delete(task);
    }
  }

  private async awaitEngineMutation(
    producer: () => Promise<DraftPlayerView>,
  ): Promise<DraftPlayerView> {
    this.assertActiveReadAccess(true);
    const task = producer();
    this.activeReads.add(task);
    try {
      const value = await task;
      this.ownedReducerCount++;
      this.markResultDirty();
      this.assertActiveReadAccess(true);
      return this.admitHostView(value);
    } finally {
      this.activeReads.delete(task);
    }
  }

  private beforeIndependentReducer(): Promise<void> | undefined {
    if (this.resultState.kind === "blocked") {
      return Promise.reject(new Error(this.resultState.reason));
    }
    if (
      this.ownedReducerCount > 0
      || this.resultState.kind !== "clean"
      || this.pendingPersistRequests > 0
    ) {
      return this.flushPendingResult();
    }
    return undefined;
  }

  private admittedLobbyView(): DraftPlayerView {
    // Enforce the guest wire contract before any admission or publication so an
    // invalid saved lobby can never be accepted and then dropped by peers.
    return normalizeDraftPlayerView(this.admitHostView(this.buildLobbyView()), "LegacyBarrier");
  }

  /**
   * One host owns one reducer and one durable timeline.  Guest DataChannels
   * may deliver concurrently, but their authoritative operations may not
   * interleave between reducer application, immutable snapshot capture, and
   * the visibility fence that follows it.
   */
  private enqueueAuthoritativeMutation<T>(
    operation: () => Promise<T>,
    options?: { deferPreFlush?: boolean },
  ): Promise<T> {
    if (
      this.persistenceClosed
      || (this.lifecycle !== "standalone" && this.lifecycle !== "installed")
    ) {
      return Promise.reject(new Error("Draft host is closed"));
    }
    if (this.resultState.kind === "blocked" && !options?.deferPreFlush) {
      return Promise.reject(new Error(this.resultState.reason));
    }
    // Start the first mutation synchronously.  Timer expiry is observable at
    // the same tick it reaches zero, while later DataChannel messages still
    // serialize behind its durable fence.
    if (
      this.pendingMutations === 0
      && (
        options?.deferPreFlush
        || (this.resultState.kind === "clean" && this.pendingPersistRequests === 0)
      )
    ) {
      this.pendingMutations++;
      this.ownedReducerCount = 0;
      let task: Promise<T>;
      try {
        task = operation();
      } catch (error) {
        task = Promise.reject(error);
      }
      this.mutationQueue = task.then(() => undefined, () => undefined).finally(() => {
        this.pendingMutations--;
      });
      return task;
    }
    this.pendingMutations++;
    const task = this.mutationQueue.then(async () => {
      if (
        this.persistenceClosed
        || (this.lifecycle !== "standalone" && this.lifecycle !== "installed")
      ) {
        throw new Error("Draft host is closed");
      }
      if (!options?.deferPreFlush) {
        await this.flushPendingResult();
        if (
          this.persistenceClosed
          || (this.lifecycle !== "standalone" && this.lifecycle !== "installed")
        ) {
          throw new Error("Draft host is closed");
        }
      }
      this.ownedReducerCount = 0;
      return operation();
    });
    this.mutationQueue = task.then(() => undefined, () => undefined).finally(() => {
      this.pendingMutations--;
    });
    return task;
  }

  /** Reports a failed detached mutation instead of leaking an unhandled rejection. */
  private reportDetachedMutationFailure(label: string, error: unknown): void {
    const message = error instanceof Error ? error.message : String(error);
    console.error(`[P2PDraftHost] ${label} failed:`, error);
    this.emit({ type: "error", message: `${label} did not commit: ${message}` });
  }

  private runDetachedMutation(
    label: string,
    operation: () => Promise<unknown>,
    options?: { deferPreFlush?: boolean },
  ): void {
    void this.enqueueAuthoritativeMutation(operation, options).catch((error: unknown) => {
      this.reportDetachedMutationFailure(label, error);
    });
  }

  // ── Initialization ─────────────────────────────────────────────────

  async prepareProcedure(): Promise<void> {
    if (!workspacePolicyPrepared()) await prepareWorkspacePolicy();
    await this.ensureProcedure();
    if (!this.draftStarted) {
      await this.ensureLobbyMetadata();
    }
  }

  get installedStorageOwner(): DraftHostSessionOwner | null {
    return this.storage?.type === "owned" ? this.storage.owner : null;
  }

  get storageId(): string | undefined {
    return this.persistenceId;
  }

  /**
   * Whether this host has lost its storage authority: its installation was
   * blocked or retired, or a write it made found the owner race lost or the
   * storage lane already blocked. A draft in this state can only be set down,
   * never terminated or resumed.
   */
  get installationBlocked(): boolean {
    return this.lifecycle === "blocked"
      || this.lifecycle === "retired"
      || this.resultState.kind === "blocked";
  }

  get canResumeInstallation(): boolean {
    return !this.persistenceClosed && this.lifecycle === "quiesced";
  }

  async quiesceInstallation(): Promise<void> {
    this.assertInstallationAccess();
    if (this.lifecycle === "quiescing" || this.lifecycle === "provisional") {
      throw new Error("Draft host cannot quiesce during an active transition");
    }
    this.lifecycle = "quiescing";
    this.suspendInstallationTimers();
    for (;;) {
      const reads = [...this.activeReads];
      const continuations = [...this.detachedContinuations];
      await Promise.allSettled([
        this.mutationQueue,
        this.admissionQueue,
        ...reads,
        ...continuations,
        this.persistQueue,
      ]);
      if (
        this.pendingMutations === 0
        && this.activeReads.size === 0
        && this.detachedContinuations.size === 0
      ) {
        break;
      }
    }
    if (this.persistenceClosed) {
      throw new Error("Draft host is closed");
    }
    if (this.lifecycle !== "quiescing") {
      throw new Error("Draft host quiesce interrupted");
    }
    this.suspendInstallationTimers();
    this.lifecycle = "quiesced";
  }

  async captureInstallation(lease: DraftEngineOperationLease): Promise<void> {
    // Checked again before the save: a host ended meanwhile may have issued, or
    // be about to issue, the delete of its record, and a save behind that delete
    // would bring the record back.
    const assertCapturable = () => {
      if (!this.canResumeInstallation) {
        throw new Error("Draft host is not quiesced for capture");
      }
    };
    assertCapturable();
    const previousAdapter = this.adapter;
    this.adapter = DraftAdapter.forLease(lease, this.boundAdapter);
    try {
      await this.flushPendingResult();
      if (this.persistenceId) {
        const json = this.draftStarted ? await this.adapter.exportSession() : null;
        assertCapturable();
        try {
          await this.saveOwnedSnapshot(this.buildPersistedSnapshot(json));
        } catch (error) {
          this.blockOnOwnerWriteFailure(error);
          throw error;
        }
      }
    } finally {
      this.adapter = previousAdapter;
    }
  }

  async prepareInstallation(
    lease: DraftEngineOperationLease,
    transfer: DraftHostSessionTransfer | null,
    session: PersistedDraftHostSession | null,
  ): Promise<DraftPlayerView | null> {
    if (this.persistenceClosed) {
      throw new Error("Draft host is closed");
    }
    this.lifecycle = "provisional";
    this.installedViaTransaction = true;
    this.storage = transfer ? { type: "transfer", transfer } : null;
    if (this.persistenceId && !transfer) {
      throw new Error("Persistent draft host lacks transfer rights");
    }
    this.adapter = DraftAdapter.forLease(lease, this.boundAdapter);
    try {
      if (!workspacePolicyPrepared()) await prepareWorkspacePolicy();
      if (this.persistenceClosed) throw new Error("Draft host is closed");
      const view = session ? await this.restoreFromPersisted(structuredClone(session)) : null;
      await this.ensureProcedure();
      let initialView = view;
      if (!this.draftStarted) {
        await this.ensureLobbyMetadata();
        if (this.persistenceClosed) throw new Error("Draft host is closed");
        // Verify the lobby view satisfies the guest wire contract before
        // persisting or committing installation, and publish it for the host.
        initialView = this.admittedLobbyView();
      }
      if (this.persistenceClosed) throw new Error("Draft host is closed");
      await this.persistSessionStrict();
      if (this.persistenceClosed) throw new Error("Draft host is closed");
      this.subscribeGuests();
      return initialView;
    } catch (error) {
      this.persistenceClosed = true;
      throw error;
    } finally {
      await this.persistQueue;
      while (this.detachedContinuations.size > 0) {
        await Promise.allSettled([...this.detachedContinuations]);
      }
      this.adapter = this.boundAdapter;
    }
  }

  activateInstallation(owner: DraftHostSessionOwner | null): void {
    this.storage = owner ? { type: "owned", owner } : null;
    this.adapter = this.boundAdapter;
    this.lifecycle = "installed";
  }

  publishInstallation(): void {
    if (this.persistenceClosed || this.lifecycle !== "installed") return;
    const events = this.preparedEvents.splice(0);
    for (const event of events) {
      for (const listener of [...this.listeners]) {
        try {
          listener(event);
        } catch (error) {
          console.warn("[P2PDraftHost] prepared event listener failed:", error);
        }
      }
    }
    this.resumeInstallationTimers();
    this.requestDurabilityRetry();
    this.subscribeGuests();
    if (!this.draftStarted) {
      this.syncLobbyToGuests();
    }
  }

  resumeInstallation(
    owner: DraftHostSessionOwner | null,
    engineOwner: DraftEngineSessionOwner | null,
  ): void {
    if (!this.canResumeInstallation) return;
    this.boundAdapter.rebind?.(this.draftStarted ? engineOwner : null);
    this.storage = owner ? { type: "owned", owner } : null;
    if (this.installedViaTransaction) {
      this.adapter = this.boundAdapter;
    }
    this.lifecycle = this.installedViaTransaction ? "installed" : "standalone";
    this.resumeInstallationTimers();
    this.requestDurabilityRetry();
    const disconnects = [...this.deferredDisconnects.entries()];
    this.deferredDisconnects.clear();
    for (const [seat, record] of disconnects) {
      if (!this.guestSessions.has(seat) && this.seatTokens.get(seat) === record.token) {
        this.scheduleReconnectGrace(
          seat,
          this.reconnectDeadlines.get(seat) ?? Date.now() + this.gracePeriodMs,
        );
        this.recordOwed({
          kind: "disconnect",
          epoch: this.engineEpoch,
          seat,
          token: record.token ?? null,
          session: record.session,
          reduced: false,
        });
      }
    }
    this.requestOwedDrain();
    this.admitPreparedConnections();
  }

  private admitPreparedConnections(): void {
    const held = this.preparedConnections.splice(0);
    for (const entry of held) {
      entry.detach();
      if (entry.conn.open) this.handleNewConnection(entry.conn, entry.frame);
    }
  }

  private closePreparedConnections(): void {
    const held = this.preparedConnections.splice(0);
    for (const entry of held) {
      entry.detach();
      try {
        entry.conn.close();
      } catch { /* best-effort */ }
    }
  }

  /**
   * Hold a connection that arrived while no session may start (provisional,
   * quiescing, quiesced) together with its first frame, so the frame is
   * answered once the host is active. At most one binary frame within the
   * byte bound is kept; a second frame, a non-binary or oversized one closes
   * the connection, and a connection that closes while held is dropped.
   */
  private holdConnection(conn: TransportConnection, delivered?: BufferedGuestFrame): void {
    const held: HeldGuestConnection = {
      conn,
      frame: undefined,
      detach: () => {
        conn.off("data", onData);
        conn.off("close", onClose);
      },
    };
    const refuse = () => {
      held.detach();
      this.preparedConnections = this.preparedConnections.filter((entry) => entry !== held);
      try {
        conn.close();
      } catch { /* best-effort */ }
    };
    const accept = (data: unknown, receivedAtMonotonic: number): void => {
      const holdable = (data instanceof ArrayBuffer || data instanceof Uint8Array)
        && data.byteLength <= MAX_HELD_FIRST_FRAME_BYTES;
      if (held.frame !== undefined || !holdable) {
        refuse();
        return;
      }
      held.frame = { data, receivedAtMonotonic };
    };
    const onData = (data: unknown): void => accept(data, performance.now());
    const onClose = (): void => {
      held.detach();
      this.preparedConnections = this.preparedConnections.filter((entry) => entry !== held);
    };
    conn.on("data", onData);
    conn.on("close", onClose);
    this.preparedConnections.push(held);
    if (delivered) accept(delivered.data, delivered.receivedAtMonotonic);
  }

  retireInstallation(): void {
    if (this.lifecycle === "retired" || this.lifecycle === "closed") return;
    this.lifecycle = "retired";
    this.engineEpoch++;
    this.boundAdapter.retire?.();
    this.suspendInstallationTimers();
    this.deferredDisconnects.clear();
    this.clearOwedPublications();
    this.guestLandSuggestionReservations.clear();
    this.closePreparedConnections();
    this.releaseInstalledStorage();
  }

  blockInstallation(): void {
    if (this.lifecycle === "blocked" || this.lifecycle === "closed") return;
    this.lifecycle = "blocked";
    this.engineEpoch++;
    this.boundAdapter.retire?.();
    this.suspendInstallationTimers();
    this.deferredDisconnects.clear();
    this.clearOwedPublications();
    this.guestLandSuggestionReservations.clear();
    this.closePreparedConnections();
    this.releaseInstalledStorage();
  }

  private subscribeGuests(): void {
    if (!this.hostConnectionUnsub && !this.persistenceClosed) {
      this.hostConnectionUnsub = this.onGuestConnected((conn, firstFrame) => {
        this.handleNewConnection(conn, firstFrame);
      });
    }
    if (this.lifecycle === "standalone" || this.lifecycle === "installed") {
      this.admitPreparedConnections();
    }
  }

  async initialize(): Promise<void> {
    if (this.persistenceClosed) throw new Error("Draft host is closed");
    // The workspace policy reconciles every seat's workspace synchronously, so
    // it is ready before any guest can deliver one.
    if (!workspacePolicyPrepared()) await prepareWorkspacePolicy();
    if (this.persistenceClosed) throw new Error("Draft host is closed");
    // FIRST, before `onGuestConnected` registers the handler behind two of
    // `buildLobbyView()`'s three callers (the welcome view and the reconnect
    // ack). That ordering is the binding-time guarantee for those two paths.
    // The third caller, the public `getHostView()`, is NOT covered by this
    // ordering — it is covered by `buildLobbyView`'s throw-on-null, which is
    // why that rule is load-bearing rather than defensive.
    await this.ensureProcedure();
    if (this.persistenceClosed) throw new Error("Draft host is closed");
    if (!this.draftStarted) {
      await this.ensureLobbyMetadata();
      if (this.persistenceClosed) throw new Error("Draft host is closed");
      // Verify the lobby view satisfies the guest wire contract before
      // accepting guest connections.
      this.admittedLobbyView();
    }

    await this.persistSessionStrict();
    if (this.persistenceClosed) throw new Error("Draft host is closed");

    this.subscribeGuests();
    this.syncLobbyToGuests();
  }

  /**
   * The engine-owned per-kind axes, fetched at most once.
   *
   * `initialize()` is where this normally happens, but it is NOT the earliest
   * point that needs the answer: `restoreFromPersisted` runs BEFORE
   * `initialize()` (`draftPodHostAdapter` step 5 precedes step 6), and a
   * restored shared-stack pod has to dispatch on the distribution before any
   * connection is accepted. A `null` procedure is not a neutral default at
   * those dispatch sites — `resolveBotPicks` and `autoPickAllPending` both fall
   * THROUGH to a `current_pack` loop that is null for every seat under
   * `SharedStackPiles`, so an unfetched procedure reads as "nothing to do"
   * rather than as an error.
   *
   * Caching is correct rather than merely cheap: `draftProcedure` is a pure
   * function of the kind and the tournament format, and both are immutable for
   * this host's lifetime, so a second read could not differ.
   */
  private async ensureProcedure(): Promise<DraftProcedure> {
    this.procedure ??= await this.adapter.draftProcedure(this.kind, this.tournamentFormat);
    return this.procedure;
  }

  private async ensureLobbyMetadata(): Promise<DraftLobbyMetadata> {
    this.lobbyMetadata ??= await this.adapter.draftLobbyMetadata(
      this.poolInput,
      this.kind,
      this.podPolicy,
    );
    return this.lobbyMetadata;
  }

  /**
   * Whether the engine-projected pick-clock classification for this pod is timed.
   * Shared by the lobby banner and the live pick-timer scheduler so both obey
   * one authority (`PickClockClassification::for_p2p`).
   */
  private isPickClockTimed(): boolean {
    return this.lobbyMetadata?.pick_clock === "Timed";
  }

  /**
   * Load the WASM CARD_DB when — and only when — a shared-stack pod actually
   * seats a bot that will read card faces.
   *
   * THE single authority for that question, because it is asked from three
   * places that learn the answer at different times: `startDraftInner` (from
   * the seat descriptors it just built), `restoreFromPersisted` (from the
   * engine-published seat list of a session it did not create), and
   * `replaceSeatWithBotInner` (from the seat list *after* a human became a
   * bot). A pod that reaches any of the three without a database still plays —
   * `winston_decision` degrades every card to its rarity prior — but principles
   * 1 (mana fixing) and 5 (interaction) go silently dead, which is exactly the
   * failure `winston_decision_degrades_without_a_card_database` pins.
   *
   * Dispatched on the DISTRIBUTION and on a COUNT of bot seats, never on `kind`
   * and never on a `human_seats` scalar: a human-vs-human Winston pod, which is
   * the common shape, must not pay for a multi-megabyte fetch it would never
   * read.
   */
  private async loadCardDatabaseForSharedStackBots(
    distribution: PackDistribution,
    botSeats: number,
  ): Promise<void> {
    if (!isSharedStackDistribution(distribution) || botSeats === 0) return;
    // Idempotent: three paths can seat a bot, and a pod that replaces several
    // seats in turn would otherwise refetch multiple megabytes it already has.
    // The flag records the FETCH, not the engine's state, which is why it is set
    // only after `loadCardDatabase` resolves -- a failed load must stay
    // retryable rather than latch the pod into the degraded scoring
    // `winston_decision_degrades_without_a_card_database` pins.
    if (this.cardDatabaseLoaded) return;
    const resp = await fetch(__CARD_DATA_URL__);
    if (!resp.ok) {
      throw new Error(`Failed to load card data: ${resp.status}`);
    }
    const cards = new Uint8Array(await resp.arrayBuffer());
    // The download outlasts a host that is left meanwhile.
    this.assertInstallationAccess();
    await this.adapter.loadCardDatabase(cards);
    this.cardDatabaseLoaded = true;
  }

  // ── Connection handling ────────────────────────────────────────────

  private handleNewConnection(conn: TransportConnection, firstFrame?: BufferedGuestFrame): void {
    if (
      this.persistenceClosed
      || this.lifecycle === "retired"
      || this.lifecycle === "blocked"
      || this.lifecycle === "closed"
    ) {
      try {
        conn.close();
      } catch { /* best-effort */ }
      return;
    }
    if (
      this.lifecycle === "provisional"
      || this.lifecycle === "quiescing"
      || this.lifecycle === "quiesced"
    ) {
      this.holdConnection(conn, firstFrame);
      return;
    }
    const session = createDraftPeerSession(conn, {
      onSessionEnd: () => {
        for (const [seat, s] of this.guestSessions.entries()) {
          if (s === session) {
            this.handleGuestDisconnect(seat);
            return;
          }
        }
      },
    }, firstFrame);

    let identified = false;
    const unsub = session.onMessage((msg) => {
      if (identified) return;
      identified = true;
      unsub();

      if (msg.type !== "draft_join" && msg.type !== "draft_reconnect") {
        void this.rejectAndClose(
          session,
          "ProtocolMismatch",
          "Expected draft_join or draft_reconnect as first message",
          "Protocol violation",
        ).catch((error: unknown) => this.reportDetachedMutationFailure("first-contact rejection", error));
      } else if (msg.draftProtocolVersion !== DRAFT_PROTOCOL_VERSION) {
        // First-contact versioning is a hard gate. Do not allocate a seat,
        // consume reconnect grace, or attach the session before it passes.
        void this.rejectAndClose(
          session,
          "ProtocolMismatch",
          `Draft protocol mismatch: host v${DRAFT_PROTOCOL_VERSION}, client v${String(msg.draftProtocolVersion)}. Refresh both windows.`,
          "Draft protocol mismatch",
        ).catch((error: unknown) => this.reportDetachedMutationFailure("first-contact rejection", error));
      } else if (msg.type === "draft_join") {
        this.runDetachedMutation("guest admission", () => this.handleNewGuest(session, msg.displayName));
      } else {
        this.runDetachedMutation("guest reconnect", () => this.handleReconnect(session, msg.draftToken));
      }
    });
  }

  /** Flush a typed rejection before closing its DataConnection. */
  private async rejectAndClose(
    session: DraftPeerSession,
    kind: DraftReconnectRejectionKind,
    reason: string,
    closeReason: string,
  ): Promise<void> {
    await session.send({
      type: "draft_reconnect_rejected",
      kind,
      reason,
    });
    session.close(closeReason);
  }

  private async handleNewGuest(session: DraftPeerSession, displayName: string): Promise<void> {
    // This is intentionally outside `admissionQueue`: a connection can close
    // while waiting behind another guest, before its admission transaction
    // starts. In that case it must never allocate a provisional token.
    let firstContactLive = true;
    const stopWatchingFirstContact = session.onDisconnect(() => {
      firstContactLive = false;
    });
    try {
      const admission = this.admissionQueue.then(() =>
        this.admitNewGuest(session, displayName, () => firstContactLive),
      );
      this.admissionQueue = admission.catch(() => {});
      await admission;
    } finally {
      stopWatchingFirstContact();
    }
  }

  private async admitNewGuest(
    session: DraftPeerSession,
    displayName: string,
    isFirstContactLive: () => boolean,
  ): Promise<void> {
    await this.flushPendingResult();
    if (!isFirstContactLive()) return;
    if (this.draftStarted) {
      try {
        await session.send({ type: "draft_kicked", reason: "Draft already in progress" });
      } finally {
        session.close("Draft in progress");
      }
      return;
    }

    const seat = this.firstOpenSeat();
    if (seat === null) {
      try {
        await session.send({ type: "draft_kicked", reason: "Pod is full" });
      } finally {
        session.close("Pod full");
      }
      return;
    }

    const token = crypto.randomUUID();
    this.seatTokens.set(seat, token);
    this.seatNames.set(seat, displayName);

    try {
      // The guest receives the capability only after this host can recover the
      // matching token and seat. Publishing either welcome or lobby state
      // first would leave a reloaded host unable to honour that capability.
      await this.persistSessionStrict();
    } catch (err) {
      this.seatTokens.delete(seat);
      this.seatNames.delete(seat);
      this.discardCompensatedResult();
      console.warn("[P2PDraftHost] guest admission persistence failed:", err);
      session.close("Guest admission persistence failed");
      return;
    }

    if (!isFirstContactLive()) {
      await this.rollbackDisconnectedAdmission(seat);
      return;
    }

    this.guestSessions.set(seat, session);
    // A synchronous transport close can occur during registration. The
    // first-contact watcher remains active until this transaction returns, so
    // roll back before installing a guest handler or announcing the seat.
    if (!isFirstContactLive()) {
      await this.rollbackDisconnectedAdmission(seat, session);
      return;
    }
    session.onMessage((msg) => {
      this.handleGuestSessionMessage(seat, msg, session);
    });

    // Send welcome with empty view (draft hasn't started)
    const emptyView: DraftPlayerView = this.admittedLobbyView();

    await session.send({
      type: "draft_welcome",
      draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: token,
      seatIndex: seat,
      view: emptyView,
      draftCode: this.draftCode,
      workspaceState: null,
      ...this.ownerProjection(seat),
    });

    // `send` yields for wire encoding. A close during that await runs the
    // registered session-end handler, which removes the seat and persists the
    // disconnect; do not announce a guest that no longer exists.
    if (this.guestSessions.get(seat) !== session) return;

    this.emit({ type: "seatJoined", seatIndex: seat, displayName });
    this.syncLobbyToGuests();

    if (this.firstOpenSeat() === null) {
      this.emit({ type: "lobbyFull" });
    }
  }

  /** Removes a post-fence provisional admission and commits that removal. */
  private async rollbackDisconnectedAdmission(seat: number, session?: DraftPeerSession): Promise<void> {
    if (session && this.guestSessions.get(seat) === session) {
      this.guestSessions.delete(seat);
    }
    this.seatTokens.delete(seat);
    this.seatNames.delete(seat);
    try {
      // The admission snapshot already committed this provisional token, so
      // make the rollback durable before another admission can begin.
      await this.persistSessionStrict();
    } catch (err) {
      console.warn("[P2PDraftHost] disconnected admission rollback failed:", err);
    }
  }

  private async handleReconnect(session: DraftPeerSession, draftToken: string): Promise<void> {
    if (this.kickedTokens.has(draftToken)) {
      await this.rejectAndClose(session, "Kicked", "Player kicked", "Kicked");
      return;
    }

    let seat: number | null = null;
    for (const [s, token] of this.seatTokens) {
      if (token === draftToken) {
        seat = s;
        break;
      }
    }

    if (seat === null) {
      await this.rejectAndClose(session, "UnknownToken", "Unknown token", "Unknown token");
      return;
    }

    const reconnectSeat = seat;
    let view: DraftPlayerView;
    let live = true;
    const stopWatching = session.onDisconnect?.(() => { live = false; }) ?? (() => {});
    try {
      try {
        await this.flushPendingResult();
      } catch (err) {
        session.close("Reconnect failed");
        throw err;
      }

      const currentGrace = this.disconnectedSeats.get(reconnectSeat);
      if (!currentGrace || !(currentGrace.deadlineAt > Date.now())) {
        await this.rejectAndClose(
          session,
          "NoReconnectWindow",
          currentGrace ? "Reconnect window expired" : "No grace window active for this seat",
          currentGrace ? "Reconnect window expired" : "Not in grace",
        );
        return;
      }

      let attemptedConnect = false;
      try {
        // Keep the old grace record and do not install an action handler while
        // the recovered connection is merely tentative. A close between the
        // engine update and durable save is rolled back below rather than
        // producing a connected-looking, unrecoverable seat.
        if (this.draftStarted) {
          attemptedConnect = true;
          await this.awaitEngineMutation(() => this.adapter.setSeatConnected(reconnectSeat, true));
        }
        await this.persistSessionStrict();
        if (!live) {
          if (this.draftStarted) {
            await this.awaitEngineMutation(() => this.adapter.setSeatConnected(reconnectSeat, false));
            await this.persistSessionStrict();
          }
          return;
        }
        const grace = this.disconnectedSeats.get(reconnectSeat);
        if (!grace || !(grace.deadlineAt > Date.now())) {
          if (this.draftStarted) {
            await this.awaitEngineMutation(() => this.adapter.setSeatConnected(reconnectSeat, false));
            await this.persistSessionStrict();
          }
          await this.rejectAndClose(session, "NoReconnectWindow", "Reconnect window expired", "Reconnect window expired");
          return;
        }
        this.guestSessions.set(reconnectSeat, session);
        session.onMessage((msg) => {
          this.handleGuestSessionMessage(reconnectSeat, msg, session);
        });

        // The prior fence makes the engine's connected bitmap recoverable while
        // this reconnect is tentative. This fence records the completed handoff
        // while retaining its absolute deadline, so a later recovery or drop
        // can use only the remaining grace window.
        await this.persistSessionStrict();

        view = this.draftStarted
          ? await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(reconnectSeat))
          : this.admittedLobbyView();
        if (view.status === "MatchInProgress") await this.prepareMatchStartsForSeat(view, reconnectSeat);
        // Fetching a view and building a match start yield to the transport. A
        // close that occurs meanwhile must not publish a recovered workspace or ack.
        if (!live || this.guestSessions.get(reconnectSeat) !== session) {
          throw new Error("Reconnect session ended before acknowledgement");
        }
        const reconciliation = this.reconcileRetainedWorkspace(reconnectSeat, view);
        if (reconciliation.changed) await this.persistSessionStrict();
        // The last save may have landed just before this host was retired or blocked.
        this.assertActiveReadAccess(true);
        await session.send({
          type: "draft_reconnect_ack",
          draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
          seatIndex: reconnectSeat,
          view,
          draftCode: this.draftCode,
          workspaceState: reconciliation.workspaceState,
          ...this.ownerProjection(reconnectSeat),
        });
        if (!live || this.guestSessions.get(reconnectSeat) !== session) {
          throw new Error("Reconnect session ended during acknowledgement");
        }
        // The seat is saved and its acknowledgement was sent, so its outage ends here.
        // The guest has yet to save its own recovery details: when that fails it
        // closes this session and dials again, and the seat returns to its outage
        // with what is left of its window. Every failure above leaves the grace
        // record and an owed disconnect standing, so nothing has to be reinstalled
        // after a compensation.
        this.owed.delete(`disconnect:${reconnectSeat}`);
        this.clearReconnectGrace(reconnectSeat);
      } catch (err) {
        console.error("[P2PDraftHost] reconnect view failed:", err);
        if (this.guestSessions.get(reconnectSeat) === session) {
          this.guestSessions.delete(reconnectSeat);
        }
        let compensated = true;
        if (this.draftStarted && attemptedConnect) {
          try {
            await this.awaitEngineMutation(() => this.adapter.setSeatConnected(reconnectSeat, false));
          } catch {
            compensated = false;
          }
        }
        if (compensated) {
          this.discardCompensatedResult();
          try {
            await this.persistSessionStrict();
          } catch (persistError) {
            this.reportDetachedMutationFailure("reconnect rollback", persistError);
          }
        } else {
          this.blockUncompensatedResult("Reconnect engine compensation failed");
        }
        session.close("Reconnect failed");
        return;
      }
    } finally {
      stopWatching();
    }

    // The reconnect is committed on this side. Nothing below undoes it, and each
    // publication the gate holds back stays owed until the gate opens again.
    this.emit({ type: "seatReconnected", seatIndex: reconnectSeat });
    if (this.draftStarted) {
      this.recordViews();
      await this.deliverViews();
    }
    if (view.status === "MatchInProgress") this.sendPreparedMatchStarts(view, reconnectSeat);
    if (this.canPublish()) {
      for (const [otherSeat, otherSession] of this.guestSessions) {
        if (otherSeat === reconnectSeat) continue;
        otherSession.send({
          type: "draft_lobby_update",
          seats: this.buildSeatPublicViews(),
          joined: this.occupiedSeatCount(),
          total: this.podSize,
        });
      }
    } else {
      this.recordOwed({ kind: "lobby", epoch: this.engineEpoch });
    }

    if (!this.guestSessions.has(reconnectSeat)) return;

    // Resume if no other seats disconnected
    const standingPause = this.publishedPause;
    this.reconcileEffectivePause();
    // The returning seat may have missed the pause's broadcast; it is told the
    // pause's current reason. A reconcile that republishes has already reached it.
    const currentPause = this.effectivePauseReason();
    if (standingPause !== null && this.publishedPause === standingPause && currentPause !== null) {
      this.sendToSeat(reconnectSeat, { type: "draft_paused", reason: currentPause });
    }
    this.requestOwedDrain();
  }

  // ── Message handling ───────────────────────────────────────────────

  private handleGuestSessionMessage(
    seat: number,
    msg: DraftReceivedMessage,
    session: DraftPeerSession,
  ): void {
    if (
      this.persistenceClosed
      || (this.lifecycle !== "standalone" && this.lifecycle !== "installed")
    ) {
      return;
    }
    // Classified before any effect: a FIFO message never enters the queue.
    if (isDraftFifoMessage(msg)) {
      this.refuseFifoGuestMessage(seat, msg, session);
      return;
    }
    if (msg.type !== "draft_suggest_lands") {
      this.runDetachedMutation(
        "guest message",
        () => this.handleGuestMessage(seat, msg, session),
        msg.type === "draft_submit_deck" ? { deferPreFlush: true } : undefined,
      );
      return;
    }

    // DataChannels can still invoke an old callback after reconnect. It must
    // not be allowed to alter the replacement session's reservation.
    if (this.guestSessions.get(seat) !== session) return;

    const existing = this.guestLandSuggestionReservations.get(seat);
    if (existing?.session === session) {
      if (existing.requestId === msg.requestId) return;
      void session.send({
        type: "draft_suggest_lands_rejected",
        requestId: msg.requestId,
        reason: "A land suggestion is already in progress",
      }).catch(() => undefined);
      return;
    }

    const reservation: GuestLandSuggestionReservation = { session, requestId: msg.requestId };
    this.guestLandSuggestionReservations.set(seat, reservation);
    void this.runGuestLandSuggestion(seat, msg.requestId, reservation);
  }

  /**
   * This host does not admit FIFO, so a FIFO selection is answered with core's
   * refusal on the session that sent it, and nothing is applied, queued or
   * saved. A host-to-guest FIFO message arriving from a guest changes nothing.
   */
  private refuseFifoGuestMessage(seat: number, msg: DraftFifoMessage, session: DraftPeerSession): void {
    switch (msg.type) {
      case "draft_fifo_select": {
        // A replaced DataChannel's late frame gets no answer.
        if (this.guestSessions.get(seat) !== session) return;
        void session.send({
          type: "draft_fifo_selection_result",
          requestId: msg.requestId,
          prompt_id: msg.selection.prompt_id,
          outcome: { type: "Rejected", data: { reason: FIFO_UNSUPPORTED_BY_RUNTIME } },
        }).catch(() => undefined);
        return;
      }
      case "draft_fifo_snapshot":
      case "draft_fifo_selection_result":
        return;
      default:
        assertNever(msg);
    }
  }

  /**
   * The reservation lives until the queued call settles: whether the queue ran
   * the operation or refused it first. A refusal that came before the operation
   * started is answered while this session still owns the reservation.
   */
  private async runGuestLandSuggestion(
    seat: number,
    requestId: string,
    reservation: GuestLandSuggestionReservation,
  ): Promise<void> {
    let started = false;
    try {
      await this.enqueueAuthoritativeMutation(() => {
        started = true;
        return this.handleGuestLandSuggestion(seat, requestId, reservation);
      });
    } catch (error) {
      this.reportDetachedMutationFailure("guest land suggestion", error);
      if (!started) {
        await this.rejectGuestLandSuggestion(seat, requestId, reservation, error).catch(
          (sendError: unknown) => this.reportDetachedMutationFailure("guest land suggestion rejection", sendError),
        );
      }
    } finally {
      if (this.guestLandSuggestionReservations.get(seat) === reservation) {
        this.guestLandSuggestionReservations.delete(seat);
      }
    }
  }

  private isCurrentGuestLandSuggestion(
    seat: number,
    reservation: GuestLandSuggestionReservation,
  ): boolean {
    return this.guestSessions.get(seat) === reservation.session
      && this.guestLandSuggestionReservations.get(seat) === reservation;
  }

  private async handleGuestLandSuggestion(
    seat: number,
    requestId: string,
    reservation: GuestLandSuggestionReservation,
  ): Promise<void> {
    if (!this.isCurrentGuestLandSuggestion(seat, reservation)) return;
    try {
      const lands = await this.suggestLandsForSeatInner(
        seat,
        () => this.isCurrentGuestLandSuggestion(seat, reservation),
      );
      if (!this.isCurrentGuestLandSuggestion(seat, reservation)) return;
      await reservation.session.send({
        type: "draft_suggest_lands_result",
        requestId,
        lands,
      });
    } catch (error) {
      await this.rejectGuestLandSuggestion(seat, requestId, reservation, error);
    }
  }

  private async rejectGuestLandSuggestion(
    seat: number,
    requestId: string,
    reservation: GuestLandSuggestionReservation,
    error: unknown,
  ): Promise<void> {
    if (!this.isCurrentGuestLandSuggestion(seat, reservation)) return;
    const reason = error instanceof Error ? error.message : String(error);
    await reservation.session.send({
      type: "draft_suggest_lands_rejected",
      requestId,
      reason,
    });
  }

  private async handleGuestMessage(
    seat: number,
    msg: DraftReceivedMessage,
    originatingSession = this.guestSessions.get(seat),
  ): Promise<void> {
    // A queued message from a replaced DataChannel must never act on the seat
    // its successor now owns.
    if (originatingSession && this.guestSessions.get(seat) !== originatingSession) return;
    switch (msg.type) {
      case "draft_leave": {
        await this.handleGuestLeave(seat, msg.draftToken, originatingSession);
        break;
      }
      case "draft_pick": {
        if (!this.canGuestPick(seat)) return;
        if (originatingSession) {
          await this.handlePick(seat, msg.cardInstanceIds, true, originatingSession);
        } else {
          await this.handlePick(seat, msg.cardInstanceIds);
        }
        break;
      }
      case "draft_pick_with_draft_effect": {
        if (!this.canGuestPick(seat)) return;
        if (originatingSession) {
          await this.handlePickWithDraftEffect(
            seat,
            msg.effectCardInstanceId,
            msg.cardInstanceIds,
            originatingSession,
          );
        } else {
          await this.handlePickWithDraftEffect(
            seat,
            msg.effectCardInstanceId,
            msg.cardInstanceIds,
          );
        }
        break;
      }
      case "draft_pile_decision": {
        if (!this.canGuestPick(seat)) return;
        // The seat is the SESSION's, never the payload's — the guest names a
        // pile, not a seat. Whether this seat may decide at all is the
        // engine's `shared_stack::refusal_for`, and the reducer's refusal
        // surfaces as `draft_error` through `handleSharedStackDecision`.
        if (originatingSession) {
          await this.handleSharedStackDecision(seat, msg.pile, msg.decision, originatingSession);
        } else {
          await this.handleSharedStackDecision(seat, msg.pile, msg.decision);
        }
        break;
      }
      case "draft_submit_deck": {
        if (!originatingSession) return;
        if (!this.draftStarted) {
          this.guestSessions.get(seat)?.send({
            type: "draft_error",
            reason: "Draft not started",
            submissionId: msg.submissionId,
            submissionDisposition: "Rejected",
          });
          return;
        }
        await this.handleDeckSubmission(seat, msg.mainDeck, msg.commanders, msg.submissionId, {
          kind: "network",
          deliverySession: originatingSession,
        }, msg.companion, msg);
        break;
      }
      case "draft_workspace_update": {
        try {
          await this.applyWorkspaceUpdate(seat, msg.workspaceState, originatingSession);
        } catch (err) {
          if (this.guestSessions.get(seat) !== originatingSession) return;
          const reason = err instanceof Error ? err.message : String(err);
          const errorSend = originatingSession?.send({ type: "draft_error", reason });
          if (errorSend) void errorSend.catch(() => undefined);
        }
        break;
      }
      case "draft_suggest_lands": {
        try {
          const lands = await this.suggestLandsForSeatInner(seat);
          if (this.guestSessions.get(seat) !== originatingSession) return;
          await originatingSession?.send({
            type: "draft_suggest_lands_result",
            requestId: msg.requestId,
            lands,
          });
        } catch (error) {
          if (this.guestSessions.get(seat) !== originatingSession) return;
          const reason = error instanceof Error ? error.message : String(error);
          await originatingSession?.send({
            type: "draft_suggest_lands_rejected",
            requestId: msg.requestId,
            reason,
          });
        }
        break;
      }
      case "draft_match_result": {
        // A raw match ID is forgeable by any connected seat. Keep the legacy
        // shape decodable for an in-flight old client, but never settle it.
        this.guestSessions.get(seat)?.send({ type: "draft_error", reason: "Unbound match result" });
        break;
      }
      case "draft_match_settlement": {
        await this.acceptMatchSettlement(seat, msg.settlement);
        break;
      }
      case "draft_bo3_between_games": {
        await this.handleGuestBetweenGames(seat, msg);
        break;
      }
      case "draft_request_advance": {
        // T-57-07: ignore from guests — only host UI triggers round advance
        break;
      }
      case "draft_bo3_sideboard_submit": {
        this.guestSessions.get(seat)?.send({ type: "draft_error", reason: "Unbound intergame command" });
        break;
      }
      case "draft_bo3_play_draw_choice": {
        this.guestSessions.get(seat)?.send({ type: "draft_error", reason: "Unbound intergame command" });
        break;
      }
      case "draft_bo3_intergame_command": {
        await this.holdIntergameCommand(seat, msg.command);
        break;
      }
      case "draft_bo3_intergame_receipt": {
        await this.receiptIntergameCommand(seat, msg.acknowledgement, msg.receiptId);
        break;
      }
      default:
        break;
    }
  }

  // ── Draft operations ───────────────────────────────────────────────

  /**
   * Start the draft. Called by the host UI once the pod is full
   * (or the host decides to start with fewer players).
   */
  async startDraft(botFillEmptySeats = true): Promise<void> {
    return this.enqueueAuthoritativeMutation(() => this.startDraftInner(botFillEmptySeats));
  }

  private async startDraftInner(botFillEmptySeats: boolean): Promise<void> {
    if (this.draftStarted) return;
    if (this.disconnectedSeats.size > 0) {
      throw new Error("Cannot start draft while a player is reconnecting");
    }
    // Publish the lobby projection before the draft exists so the pick-clock
    // eligibility below is the same engine value the banner will show, not a
    // second client-side inference. Cached when the host was installed, which
    // is the production path; this also covers a host started without one.
    await this.ensureLobbyMetadata();

    const seed = hostDraftSeed();
    this.draftSeed = seed;
    // Bot fill is the HOST'S choice and nothing else. Every distribution the
    // engine ships now admits a bot seat — a shared-stack pod included, where
    // `resolve_shared_stack_bot_turns` drives the seat the reducer used to
    // refuse — so there is no procedure-shaped suppression left to apply here.
    //
    // The lesson that OUTLIVED that refusal, and must not be relearned: any
    // per-kind question asked here is asked of the DISTRIBUTION, never of the
    // `human_seats` scalar. That scalar merely correlates, and it correlates
    // WRONGLY: the procedure table seats humans in every seat for Premier,
    // Traditional and Sealed too (`human_seats == pod_size == 8`), so a guard
    // written on it silently suppressed bot fill for three kinds that always
    // permitted it. `p2pDraftHostBotFill.test.ts` is that lesson's revert-probe
    // and still carries those three rows. Read from the procedure, never from
    // `kind`.
    const procedure = await this.ensureProcedure();
    const botFillAllowed = botFillEmptySeats;
    const seats: MultiplayerSeatDescriptor[] = [];
    for (let i = 0; i < this.podSize; i++) {
      const displayName = this.seatNames.get(i);
      if (displayName) {
        seats.push({
          type: "Human",
          player_id: i,
          display_name: displayName,
        });
      } else if (botFillAllowed) {
        seats.push({ type: "Bot", name: this.botNameForSeat(i, seed) });
      }
    }
    // A shared-stack BOT reads card faces, so it needs the WASM CARD_DB.
    //
    // Loaded HERE rather than in `draftPodHostAdapter`'s gate, for two reasons
    // that are both about what is knowable where. The adapter has only
    // `config.kind`, and dispatching on kind is exactly the proxy this file
    // keeps unlearning; the DISTRIBUTION is known only after the procedure
    // resolves, which happens here. And the BOT-SEAT COUNT is known only after
    // the descriptor loop above, so a human-vs-human Winston pod — the common
    // case — pays nothing for a multi-megabyte fetch it would never read.
    // Widening the adapter's gate instead would also redden its landed
    // "skips the CARD_DB fetch for Set pods" row, which that gate's own comment
    // warns about.
    //
    // This is only ONE of the three ways a bot comes to occupy a shared-stack
    // seat; `loadCardDatabaseForSharedStackBots` carries the rule and names the
    // other two.
    await this.loadCardDatabaseForSharedStackBots(
      procedure.distribution,
      seats.filter((seat) => seat.type === "Bot").length,
    );
    const previousPodSize = this.activePodSize;
    try {
      await this.awaitEngineMutation(() => this.adapter.createMultiplayerDraft(
        this.poolInput,
        seats,
        this.kind,
        seed,
        this.draftCode,
        this.tournamentFormat,
        this.podPolicy,
        this.botDifficulty,
        ...(this.draftSettings === undefined ? [] : [this.draftSettings]),
      ));
      this.draftStarted = true;
      this.activePodSize = seats.length;
      this.picksThisRound.clear();
      this.pickStep = null;

      const startView = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
      const startPresentation = draftViewPresentation(startView);
      if (startPresentation.podPhase === "drafting" && !startPresentation.isReadOnly) {
        await this.resolveBotPicks({ emit: false, persist: false });
      }

      // No client may observe the started draft until the recoverable snapshot
      // exists. Initial bot picks share this one start transaction, and a
      // failed save stays pending until rollback discards it below.
      await this.persistSessionStrict({ forceBackupUpload: true });
    } catch (err) {
      this.draftStarted = false;
      this.activePodSize = previousPodSize;
      this.picksThisRound.clear();
      this.pickStep = null;
      this.discardCompensatedResult();
      // The pod is a lobby again, so the session this start created is no longer
      // its own: whoever replaces that session leaves the lobby standing.
      if (!this.isPersistenceFenced()) this.boundAdapter.rebind?.(null);
      throw err;
    }

    // Send each guest their filtered view
    for (const [seat, session] of this.guestSessions) {
      try {
        const view = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(seat));
        session.send({ type: "draft_state_update", view });
      } catch (err) {
        console.error(`[P2PDraftHost] Failed to send start view to seat ${seat}:`, err);
      }
    }

    const freshHostView = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
    this.emit({ type: "draftStarted", view: freshHostView });
    const freshPresentation = draftViewPresentation(freshHostView);
    if (freshPresentation.podPhase === "drafting" && !freshPresentation.isReadOnly) {
      this.startPickTimer(0);
    }
  }

  /**
   * Host submits their own pick (seat 0).
   */
  async submitHostPick(cardInstanceIds: string[]): Promise<DraftPlayerView> {
    return this.enqueueAuthoritativeMutation(() => this.handlePick(0, cardInstanceIds));
  }

  /** Host submits an effect pick for seat 0. */
  async submitHostPickWithDraftEffect(
    effectCardInstanceId: string,
    cardInstanceIds: string[],
  ): Promise<DraftPlayerView> {
    return this.enqueueAuthoritativeMutation(() =>
      this.handlePickWithDraftEffect(0, effectCardInstanceId, cardInstanceIds));
  }

  /** Host submits its own shared-stack turn decision (seat 0). */
  async submitHostSharedStackDecision(
    pile: number,
    decision: SharedStackPileDecision,
  ): Promise<DraftPlayerView> {
    return this.enqueueAuthoritativeMutation(() =>
      this.handleSharedStackDecision(0, pile, decision));
  }

  /**
   * Host submits their own deck (seat 0).
   */
  async submitHostDeck(
    mainDeck: string[], commanders: string[], companion?: string | null, intent: DraftDeckExactIntent = {},
    onQueued?: (submissionId: string) => void,
  ): Promise<DraftPlayerView> {
    mainDeck = [...mainDeck];
    commanders = [...commanders];
    intent = {
      copySelection: intent.copySelection && [...intent.copySelection],
      printings: intent.printings && ownerArtRows(intent.printings),
    };
    return this.enqueueAuthoritativeMutation(() => {
      if (!this.draftStarted) throw new Error("Draft not started");
      // CR 903.3: the designation is part of the payload's identity, so it
      // joins the fingerprint. Matching on `mainDeck` alone would let a
      // resubmit that changes only the commander reuse the prior receipt and
      // resolve straight to the recovered-receipt branch, never reaching the
      // reducer with the new designation.
      //
      // The receipt is reused only for a retry of seat 0's LATEST accepted
      // submission (an IDB-failure retry, or serialized concurrent submits).
      // A revert to an earlier composition (A -> B -> A) is a new submission
      // and must reach the reducer, or `submitted_decks` keeps B. Receipts are
      // set only under new ids and persisted/restored in insertion order, so
      // the last seat-0 entry is the latest accepted one.
      const payloadFingerprint = deckPayloadFingerprint(mainDeck, commanders, companion, intent);
      const latestReceipt = this.latestDeckReceipt(0);
      const retrySubmission = latestReceipt?.[1].payloadFingerprint === payloadFingerprint
        ? latestReceipt[0]
        : undefined;
      const submissionId = retrySubmission ?? crypto.randomUUID();
      onQueued?.(submissionId);
      return this.handleDeckSubmission(
        0,
        mainDeck,
        commanders,
        submissionId,
        { kind: "hostLocal" },
        companion,
        intent,
      );
    });
  }

  updateHostWorkspace(state: DraftWorkspaceState): Promise<void> {
    return this.enqueueAuthoritativeMutation(() => this.applyWorkspaceUpdate(0, state));
  }

  getHostWorkspaceState(): DraftWorkspaceState | null {
    this.assertSynchronousDurableRead();
    const state = this.perSeatWorkspaceSnapshots.get(0);
    return state ? structuredClone(state) : null;
  }

  suggestLandsForSeat(seat: number): Promise<Record<string, number>> {
    return this.enqueueAuthoritativeMutation(() => this.suggestLandsForSeatInner(seat));
  }

  private async suggestLandsForSeatInner(
    seat: number,
    isLive: () => boolean = () => true,
  ): Promise<Record<string, number>> {
    const view = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(seat));
    if (!isLive()) throw new Error("Guest session is no longer current");
    if (view.status !== "Deckbuilding") {
      throw new Error("Land suggestions are available only during deckbuilding");
    }
    const reconciliation = this.reconcileRetainedWorkspace(seat, view);
    if (!reconciliation.workspaceState) {
      throw new Error("No retained workspace is available for this seat");
    }
    if (reconciliation.changed) {
      if (!isLive()) throw new Error("Guest session is no longer current");
      await this.persistSessionStrict();
    }
    if (!isLive()) throw new Error("Guest session is no longer current");
    return this.adapter.suggestLandsForSeat(
      seat,
      projectWorkspaceMainDeck(reconciliation.workspaceState, view.pool),
    );
  }

  private async applyWorkspaceUpdate(
    seat: number,
    state: DraftWorkspaceState,
    sourceSession?: DraftPeerSession,
  ): Promise<void> {
    const view = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(seat));
    // The adapter view await is a transport boundary: a superseded guest may
    // not mutate its replacement's retained state after it returns.
    if (sourceSession && this.guestSessions.get(seat) !== sourceSession) return;
    const validated = validateWorkspaceState(state, {
      maxPlacementCount: view.pool.length + MAX_MATERIALIZED_VIRTUAL_BASICS,
    });
    if ("error" in validated) throw new Error(validated.error);
    const reconciled = reconcileDraftWorkspace(validated, view).workspace;
    this.perSeatWorkspaceSnapshots.set(seat, reconciled);
    await this.persistSessionStrict();
  }

  private reconcileRetainedWorkspace(
    seat: number,
    view: DraftPlayerView,
  ): { workspaceState: DraftWorkspaceState | null; changed: boolean } {
    const state = this.perSeatWorkspaceSnapshots.get(seat);
    if (!state) return { workspaceState: null, changed: false };
    const validated = validateWorkspaceState(state);
    if ("error" in validated) {
      this.perSeatWorkspaceSnapshots.delete(seat);
      return { workspaceState: null, changed: true };
    }
    const reconciled = reconcileDraftWorkspace(validated, view).workspace;
    if (!workspaceStatesEqual(reconciled, state)) {
      this.perSeatWorkspaceSnapshots.set(seat, reconciled);
      return { workspaceState: reconciled, changed: true };
    }
    return { workspaceState: reconciled, changed: false };
  }

  private assertPickAllowed(): void {
    if (!this.draftStarted) throw new Error("Draft not started");
    if (this.paused) throw new Error("Draft is paused");
  }

  private canGuestPick(seat: number): boolean {
    try {
      this.assertPickAllowed();
      return true;
    } catch (err) {
      const reason = err instanceof Error ? err.message : String(err);
      this.guestSessions.get(seat)?.send({ type: "draft_error", reason });
      return false;
    }
  }

  private async handlePick(
    seat: number,
    cardInstanceIds: string[],
    resolveBots = true,
    deliverySession?: DraftPeerSession,
  ): Promise<DraftPlayerView> {
    this.assertPickAllowed();
    return this.applyPick(seat, cardInstanceIds, {
      acknowledge: true,
      emit: true,
      persist: true,
      resolveBots,
    }, undefined, deliverySession);
  }

  private async handlePickWithDraftEffect(
    seat: number,
    effectCardInstanceId: string,
    cardInstanceIds: string[],
    deliverySession?: DraftPeerSession,
  ): Promise<DraftPlayerView> {
    this.assertPickAllowed();
    return this.applyPick(
      seat,
      // The cards this seat drafted — NOT the effect card. This positional
      // slot carries one meaning on both paths; the `submitPick` override
      // below is what makes the effect path's submission different.
      cardInstanceIds,
      {
        acknowledge: true,
        emit: true,
        persist: true,
        resolveBots: true,
      },
      () => this.adapter.submitPickWithDraftEffectForSeat(
        seat,
        effectCardInstanceId,
        cardInstanceIds,
      ),
      deliverySession,
    );
  }

  /**
   * Apply one whole shared-stack turn decision.
   *
   * A SIBLING of `applyPick`, not a reuse of it, and the differences are all
   * structural rather than stylistic:
   *   * there is no round. `picksThisRound` / the pick-step comparison /
   *     `roundComplete` describe a pick-and-pass step in which every seat owes
   *     a pick simultaneously; under `SharedStackPiles` exactly one seat owes
   *     a decision and the turn passes on every applied decision.
   *   * bot seats ARE resolved here, but not one pick at a time. A shared-stack
   *     bot owes a whole TURN, and consecutive bot turns chain, so the engine's
   *     own loop (`resolve_shared_stack_bot_turns`, reached through
   *     `resolveBotPicks`) runs once after the acknowledgement and before the
   *     broadcast, with its own persistence fence. `applyPick`'s per-seat sweep
   *     has no counterpart here because there is no round in which every seat
   *     owes a move.
   *   * a decision names no cards, so `pickReceived` (whose payload IS the
   *     cards) cannot describe it.
   * Every seat's projection changes on every decision (the active seat moves,
   * and with it `active_pile` and every `revealed` prefix), so this
   * broadcasts unconditionally rather than only at a round boundary.
   *
   * Legality is the engine's throughout: a refused decision throws out of the
   * adapter and reaches the deciding seat as `draft_error`, exactly as a
   * refused pick does.
   */
  private async handleSharedStackDecision(
    seat: number,
    pile: number,
    decision: SharedStackPileDecision,
    deliverySession?: DraftPeerSession,
  ): Promise<DraftPlayerView> {
    this.assertPickAllowed();
    let view: DraftPlayerView;
    try {
      const predecessor = this.beforeIndependentReducer();
      if (predecessor) await predecessor;
      view = await this.awaitEngineMutation(
        () => this.adapter.submitSharedStackDecisionForSeat(seat, pile, decision),
      );
      this.pendingSharedStackPostSave = true;

      // Same fence as `applyPick`: no client may observe an acknowledged
      // mutation before a host reload can restore the reducer result.
      await this.persistSessionStrict();
    } catch (err) {
      const reason = err instanceof Error ? err.message : String(err);
      const session = this.guestSessions.get(seat);
      if (session && (deliverySession === undefined || session === deliverySession)) {
        session.send({ type: "draft_error", reason });
      }
      throw err;
    }

    const session = this.guestSessions.get(seat);
    if (session && (deliverySession === undefined || session === deliverySession)) {
      session.send({ type: "draft_pick_ack", view });
    }

    return await this.finishSharedStackDecision();
  }

  private async finishSharedStackDecision(): Promise<DraftPlayerView> {
    // The deciding seat's decision is already committed and acknowledged.
    // Engine-level bot failures surface as host errors while still broadcasting
    // and re-arming when durable state is clean; persistence failures propagate
    // with `pendingSharedStackPostSave` still set so timer recovery completes
    // without forcing the next seat's fresh turn.
    try {
      await this.resolveBotPicks({ emit: false, persist: true });
    } catch (err) {
      if (this.resultState.kind !== "clean") {
        throw err;
      }
      const reason = err instanceof Error ? err.message : String(err);
      this.emit({ type: "error", message: `Bot turn failed: ${reason}` });
    }

    await this.broadcastViews();

    const hostView = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
    if (hostView.status === "Deckbuilding") {
      this.clearActiveTimer();
      this.emit({ type: "draftComplete" });
    } else if (hostView.status === "Drafting") {
      this.startPickTimer(hostView.pick_number);
    }
    this.pendingSharedStackPostSave = false;
    return hostView;
  }

  private async applyPick(
    seat: number,
    cardInstanceIds: string[],
    options: PickOptions,
    // One whole CR 903.13b pick step: exactly `view.required_pick_count` ids,
    // the count `pick_pass::apply_pick_inner` enforces. On the draft-effect
    // path the caller overrides `submitPick`; this parameter still names the
    // cards the seat drafted, which is what `pickReceived` reports.
    submitPick = () => this.adapter.submitPickForSeat(seat, cardInstanceIds),
    deliverySession?: DraftPeerSession,
  ): Promise<DraftPlayerView> {
    try {
      if (options.persist) {
        const predecessor = this.beforeIndependentReducer();
        if (predecessor) await predecessor;
      }
      await this.seedPickStep();
      const view = await this.awaitEngineMutation(submitPick);
      this.picksThisRound.add(seat);
      // A human seat's pick owes the bots their turns in the step it leaves
      // open: its own tail drives them after this save, or the timed-out sweep
      // that made it does.
      if (options.persist && !this.isBotSeat(seat)) {
        const step = this.pickStepOf(view).key;
        this.pendingBotTurnsPostSave = options.resolveBots
          ? { step, kind: "drive", emit: true }
          : { step, kind: "sweep" };
      }

      // A pick acknowledgement is externally authoritative: never publish it
      // until a host reload can restore the reducer result.  Bot sweeps during
      // initial start intentionally defer to StartDraft's one encompassing
      // fence (`persist: false`).
      if (options.persist) {
        await this.persistSessionStrict();
      }

      // Send pick acknowledgement to the picking player's originating session.
      const session = this.guestSessions.get(seat);
      if (
        options.acknowledge
        && session
        && (deliverySession === undefined || session === deliverySession)
      ) {
        session.send({ type: "draft_pick_ack", view });
      }

      if (options.emit) {
        this.emit({ type: "pickReceived", seatIndex: seat, cardInstanceIds });
      }
      if (options.resolveBots && !this.isBotSeat(seat)) {
        await this.resolveBotPicks({ emit: true, persist: true });
        await this.broadcastViews();
      }

      await this.finishPickRoundIfReady();

      return await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
    } catch (err) {
      const reason = err instanceof Error ? err.message : String(err);
      const session = this.guestSessions.get(seat);
      if (session && (deliverySession === undefined || session === deliverySession)) {
        session.send({ type: "draft_error", reason });
      }
      throw err;
    }
  }

  private pickStepOf(view: DraftPlayerView): { key: string; drafting: boolean } {
    return {
      key: `${view.status}:${view.current_pack_number}:${view.pick_number}`,
      drafting: view.status === "Drafting",
    };
  }

  private async seedPickStep(): Promise<void> {
    if (this.pickStep !== null) return;
    const view = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
    this.pickStep ??= this.pickStepOf(view);
  }

  private async finishPickRoundIfReady(): Promise<boolean> {
    const stepView = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
    const step = this.pickStepOf(stepView);
    if (this.pickStep === null) {
      this.pickStep = step;
      return false;
    }
    if (step.key === this.pickStep.key) return false;
    this.pickStep = step;
    if (step.drafting) {
      this.picksThisRound.clear();
      this.clearActiveTimer();
      const presentation = draftViewPresentation(stepView);
      if (presentation.podPhase === "drafting" && !presentation.isReadOnly) {
        this.startPickTimer(stepView.pick_number);
      }
      return false;
    }
    this.picksThisRound.clear();
    this.clearActiveTimer();
    this.emit({ type: "roundComplete" });

    // Broadcast updated views to all players
    await this.broadcastViews();

    // Check if draft is complete (deckbuilding)
    const hostView = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
    if (hostView.status === "Deckbuilding") {
      this.clearActiveTimer();
      this.emit({ type: "draftComplete" });
    } else {
      const presentation = draftViewPresentation(hostView);
      if (presentation.podPhase === "drafting" && !presentation.isReadOnly) {
        this.startPickTimer(hostView.pick_number);
      }
    }
    return true;
  }

  private latestDeckReceipt(seat: number) {
    return [...this.deckSubmissionReceipts].reverse().find(([, receipt]) => receipt.seat === seat);
  }

  private async handleDeckSubmission(
    seat: number,
    mainDeck: string[],
    commanders: string[],
    submissionId: string,
    origin: DeckSubmissionOrigin,
    companion?: string | null,
    intent: DraftDeckExactIntent = {},
  ): Promise<DraftPlayerView> {
    let submissionAccepted = false;
    let receiptDurable = false;
    let flushingPreviousWrite = false;
    try {
      const payloadFingerprint = deckPayloadFingerprint(mainDeck, commanders, companion, intent);
      const previous = this.deckSubmissionReceipts.get(submissionId);
      let acceptedRevision = previous?.acceptedRevision;
      let view: DraftPlayerView;
      if (previous) {
        if (previous.seat !== seat || previous.payloadFingerprint !== payloadFingerprint) {
          throw new Error("Deck submission id does not match its original payload");
        }
        submissionAccepted = true;
        view = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(seat));
        // This is also the retry path after an IDB failure: it flushes the
        // immutable pending snapshot before issuing a receipt, without ever
        // submitting the deck to the reducer again.
        await this.flushPendingResult();
        receiptDurable = true;
      } else {
        if (
          this.resultState.kind !== "clean"
          || this.pendingPersistRequests > 0
          || this.deckAcceptanceRevision !== this.persistedDeckAcceptanceRevision
        ) {
          flushingPreviousWrite = true;
          await this.flushPendingResult();
          flushingPreviousWrite = false;
        }
        const exact = hasExactDraftDeckIntent(intent);
        if (exact && !usesExactP2PDraftDecks(
          await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(seat)),
          this.kind,
        )) {
          throw new Error("Exact submission is unavailable for this P2P draft kind");
        }
        const submitted = await (exact
          ? this.adapter.submitDeckForSeat(
            seat, mainDeck, commanders, companion, intent.copySelection, ownerArtRows(intent.printings ?? []),
          )
          : companion !== undefined
            ? this.adapter.submitDeckForSeat(seat, mainDeck, commanders, companion)
            : this.adapter.submitDeckForSeat(seat, mainDeck, commanders));
        this.ownedReducerCount++;
        this.markResultDirty();
        const { accepted_deck: accepted, ...publicView } = submitted;
        view = this.admitHostView(publicView);
        if (exact && (!accepted || (intent.copySelection !== undefined && accepted.copySelection === undefined))) {
          throw new Error("Draft engine did not return the accepted exact deck");
        }
        // The receipt and owner projection belong to the same reducer result.
        // Both are retained if the subsequent snapshot write needs a retry.
        acceptedRevision = (this.acceptedDeckOwners.get(seat)?.revision ?? 0) + 1;
        this.acceptedDeckOwners.set(seat, {
          seat,
          submissionId,
          revision: acceptedRevision,
          mainDeck: accepted?.mainDeck ?? view.submitted_main_deck ?? [...mainDeck],
          commanders: accepted?.commanders ?? [...commanders],
          companion: accepted ? accepted.companion : view.submitted_companion ?? companion ?? null,
          printings: accepted?.printings ?? [],
          ...(accepted?.copySelection !== undefined ? { copySelection: accepted.copySelection } : {}),
          ...(accepted?.sideboardCopyIds !== undefined ? { sideboardCopyIds: accepted.sideboardCopyIds } : {}),
        });
        this.deckSubmissionReceipts.set(submissionId, { seat, payloadFingerprint, acceptedRevision });
        submissionAccepted = true;
        this.deckAcceptanceRevision += 1;
        await this.persistSessionStrict();
        receiptDurable = true;
      }

      // The current owner projection is sent independently of the receipt.
      const acceptedDeckOwner = this.acceptedDeckOwners.get(seat);
      if (acceptedDeckOwner && seat === 0) {
        this.emit({ type: "deckOwnerAccepted", view, acceptedDeckOwner });
      }
      const recipient = origin.kind === "network" && this.guestSessions.get(seat) === origin.deliverySession
        ? origin.deliverySession : undefined;
      if (acceptedDeckOwner && recipient) {
        try {
          await recipient.send({ type: "draft_state_update", view, acceptedDeckOwner });
        } catch (error) {
          console.warn("[P2PDraftHost] owner projection send failed:", error);
        }
      }
      try {
        if (recipient && this.guestSessions.get(seat) === recipient) {
          await recipient.send({
            type: "draft_deck_submit_ack", submissionId, view, ...this.ownerProjection(seat),
            ...(acceptedRevision !== undefined ? { acceptedRevision } : {}),
          });
        }
      } catch (error) {
        // The receipt is already durable. Continue host progression; a later
        // retry will receive the same acknowledgement without re-reducing.
        console.warn("[P2PDraftHost] deck submission acknowledgement failed:", error);
      }
      const latest = this.latestDeckReceipt(seat);
      if (latest?.[0] === submissionId) {
        await this.publishAcceptedDeckSubmission(seat, submissionId, previous !== undefined);
      }

      return seat === 0 ? view : await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
    } catch (err) {
      const reason = err instanceof Error ? err.message : String(err);
      const session = this.guestSessions.get(seat);
      // A network command may receive an outcome only through the connection
      // that delivered it, while that connection still holds the seat.  Guest
      // commands run one at a time through `enqueueAuthoritativeMutation`, so
      // no later command on that connection can be pending here.  The public
      // host-local API has no network recipient whatsoever.
      const notificationSession = origin.kind === "network"
        && origin.deliverySession !== undefined
        && session === origin.deliverySession
        ? session
        : undefined;
      if (
        this.resultState.kind !== "blocked"
        && (flushingPreviousWrite || err instanceof Draft27IncompatibilityError)
        && notificationSession
        && !submissionAccepted
      ) {
        // The reducer has no accepted result for this caller. Keep its command
        // queued for a retry after persistence or compatibility recovers.
        notificationSession.send({ type: "draft_error", reason, submissionId, submissionDisposition: "Retryable" });
      } else if (notificationSession && !submissionAccepted) {
        notificationSession.send({ type: "draft_error", reason, submissionId, submissionDisposition: "Rejected" });
      } else if (notificationSession && !receiptDurable) {
        // A matching accepted receipt may not have reached the guest, so it stays
        // retryable in every host state: the guest keeps its outbox until the
        // receipt is delivered.
        notificationSession.send({
          type: "draft_error",
          reason,
          submissionId,
          submissionDisposition: "Retryable",
        });
      }
      throw err;
    }
  }

  private async publishAcceptedDeckSubmission(
    seat: number,
    submissionId: string,
    recovered: boolean,
  ): Promise<void> {
    if (this.publishedDeckSubmissions.has(submissionId)) return;
    const hostView = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
    // A terminal status means the downstream work already ran — but only for a
    // RECOVERED receipt. `publishedDeckSubmissions` is in-memory, so after a
    // host reload it cannot answer this and the status is the only signal
    // left. It must not answer for a freshly accepted submission: a Commander
    // Draft pod is PostDraftPlay::CompleteImmediately, so its LAST deck
    // submission lands on `Complete` on first visit, and treating that as
    // "already replayed" would swallow the pod's completion for every guest.
    if (recovered && (hostView.status === "MatchInProgress" || hostView.status === "Complete")) {
      this.publishedDeckSubmissions.add(submissionId);
      return;
    }
    this.emit({ type: "deckSubmitted", seatIndex: seat });
    if (hostView.seats.every((candidate) => candidate.has_submitted_deck || candidate.is_bot)) {
      this.emit({ type: "allDecksSubmitted" });
      // The reducer owns "may pairings be generated?" (`apply_generate_pairings`
      // admits only Deckbuilding | Pairing | RoundComplete). State what every
      // status does rather than sweeping the rest into a fallback.
      //
      // `Pairing` is PostDraftPlay::TournamentPairings, which this funnel
      // reaches besides `Complete`; `generatePairingsInner` republishes and
      // overwrites it. `RoundComplete` is reached by a between-rounds revision
      // in a Casual pod (MTR 7.3): every seat already submitted, so this
      // all-submitted branch fires on each revision, and its own arm below
      // handles it. The remaining six are unreachable here —
      // `apply_submit_deck`'s last-deck arm assigns only Complete or Pairing,
      // and a revision leaves the status untouched — so they route to the
      // reducer, which refuses whatever it will not accept.
      switch (hostView.status) {
        // PostDraftPlay::CompleteImmediately (Quick Draft, Commander Draft).
        // The reducer already assigned Complete and `apply_generate_pairings`
        // refuses it: republish the engine's own view and generate nothing.
        case "Complete":
          await this.broadcastViews();
          break;
        // PostDraftPlay::TournamentPairings. The reducer assigned Pairing, and
        // `apply_generate_pairings` immediately overwrites it with
        // MatchInProgress — so republish BEFORE generating, or nothing ever
        // publishes Pairing and the pod's trajectory skips a phase.
        case "Pairing":
          await this.broadcastViews();
          await this.generatePairingsInner();
          break;
        // Review never reaches here: this host's admission
        // (`awaitAdmittedHostView`) refuses it. The arm exists for
        // exhaustiveness and must never fall through to a pairing action.
        case "Review":
          await this.broadcastViews();
          break;
        // A between-rounds revision (MTR 7.3) republishes the pod and never
        // generates pairings: round advancement stays the host's AdvanceRound.
        case "RoundComplete":
          await this.broadcastViews();
          break;
        case "Lobby":
        case "Drafting":
        case "Paused":
        case "Deckbuilding":
        case "MatchInProgress":
        case "Abandoned":
          await this.generatePairingsInner();
          break;
        // The exhaustiveness guard: `assertNever`'s parameter is `never`, so
        // THIS LINE is what fails to compile if an eleventh DraftStatus is added
        // upstream and left unhandled.
        default:
          assertNever(hostView.status);
      }
    }
    this.publishedDeckSubmissions.add(submissionId);
  }

  // ── Broadcast ──────────────────────────────────────────────────────

  private async broadcastViews(): Promise<void> {
    if (this.resultState.kind !== "clean" || this.pendingPersistRequests > 0) {
      await this.flushPendingResult();
    } else if (this.deckAcceptanceRevision !== this.persistedDeckAcceptanceRevision) {
      await this.persistSessionStrict();
    }
    this.recordViews();
    await this.deliverViews();
  }

  /** The seats a view broadcast is owed to: each live guest, then the host. */
  private viewRecipientSeats(): number[] {
    const seats: number[] = [];
    for (const seat of this.guestSessions.keys()) {
      if (!this.disconnectedSeats.has(seat)) seats.push(seat);
    }
    seats.push(0);
    return seats;
  }

  private recordViews(seats: Iterable<number> = this.viewRecipientSeats()): void {
    const recipients = new Map<number, string | null>();
    for (const seat of seats) {
      recipients.set(seat, seat === 0 ? null : (this.seatTokens.get(seat) ?? null));
    }
    if (recipients.size > 0) {
      this.recordOwed({ kind: "views", epoch: this.engineEpoch, recipients });
    }
  }

  /**
   * Delivers the owed views. A recipient leaves the entry before its view is
   * read and returns to it if the gate flips before the send, so a broadcast
   * cut short leaves exactly the recipients it did not reach.
   */
  private async deliverViews(): Promise<OwedOutcome> {
    const entry = this.owed.get("views");
    if (entry?.kind !== "views") return "delivered";
    const seats = [...entry.recipients.keys()];
    const order = [...seats.filter((seat) => seat !== 0), ...seats.filter((seat) => seat === 0)];
    for (const seat of order) {
      const token = entry.recipients.get(seat);
      if (token === undefined) continue;
      if (!this.canPublish()) return "kept";
      const session = this.guestSessions.get(seat);
      if (
        seat !== 0
        && (
          !session
          || this.disconnectedSeats.has(seat)
          || (this.seatTokens.get(seat) ?? null) !== token
        )
      ) {
        // A seat with no deliverable session receives its view at reconnect.
        entry.recipients.delete(seat);
        continue;
      }
      entry.recipients.delete(seat);
      try {
        const view = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(seat));
        if (!this.canPublish()) {
          if (this.owed.get("views") === entry) entry.recipients.set(seat, token);
          return "kept";
        }
        if (seat === 0) {
          this.emit({ type: "viewUpdated", view });
        } else if (this.guestSessions.get(seat) === session) {
          await session?.send({ type: "draft_state_update", view, ...this.ownerProjection(seat) });
        }
      } catch (err) {
        if (seat !== 0) console.error(`[P2PDraftHost] broadcast view error seat ${seat}:`, err);
      }
    }
    if (entry.recipients.size > 0) return "kept";
    if (this.owed.get("views") === entry) this.owed.delete("views");
    return "delivered";
  }

  private broadcastToGuests(msg: DraftP2PMessage): void {
    if (!this.canPublish()) return;
    for (const [seat, session] of this.guestSessions) {
      if (this.disconnectedSeats.has(seat)) continue;
      session.send(msg);
    }
  }

  private syncLobbyToGuests(): void {
    this.recordOwed({ kind: "lobby", epoch: this.engineEpoch });
    this.deliverLobby();
  }

  /** Sends the current lobby snapshot and discharges the owed lobby entry. */
  private deliverLobby(): boolean {
    if (!this.canPublish()) return false;
    this.owed.delete("lobby");
    const joined = this.occupiedSeatCount();
    const total = this.podSize;
    const seats = this.buildSeatPublicViews();

    for (const session of this.guestSessions.values()) {
      session.send({
        type: "draft_lobby_update",
        seats,
        joined,
        total,
      });
    }

    this.emit({ type: "lobbyUpdate", seats, joined, total });
    return true;
  }

  // ── Disconnect / Reconnect ─────────────────────────────────────────

  /**
   * A participant's explicit exit revokes the capability rather than opening
   * reconnect grace. Its acknowledgement is deliberately after the durable
   * mutation, so a guest never drops its recovery state for a leave the host
   * could lose on refresh.
   */
  private async handleGuestLeave(
    seat: number,
    draftToken: string,
    originatingSession?: DraftPeerSession,
  ): Promise<void> {
    await this.flushPendingResult();
    const session = this.guestSessions.get(seat);
    if (!session || session !== originatingSession || this.seatTokens.get(seat) !== draftToken) return;

    const priorGraceDeadline = this.disconnectedSeats.get(seat)?.deadlineAt;
    const priorReconnectDeadline = this.reconnectDeadlines.get(seat);
    const priorWorkspace = this.perSeatWorkspaceSnapshots.get(seat);
    const priorToken = this.seatTokens.get(seat);
    const priorName = this.seatNames.get(seat);
    const wasKicked = this.kickedTokens.has(draftToken);
    const wasExpired = this.expiredDisconnectedSeats.has(seat);
    let sessionEnded = false;
    let sessionEndedAt: number | null = null;
    const stopWatchingSession = session.onDisconnect(() => {
      sessionEnded = true;
      sessionEndedAt = Date.now();
    });

    let attemptedDisconnect = false;
    try {
      this.guestSessions.delete(seat);
      this.clearReconnectGrace(seat);
      this.reconnectDeadlines.delete(seat);
      this.perSeatWorkspaceSnapshots.delete(seat);

      if (!this.draftStarted) {
        this.seatTokens.delete(seat);
        this.seatNames.delete(seat);
      } else {
        this.kickedTokens.add(draftToken);
        this.seatTokens.delete(seat);
        this.expiredDisconnectedSeats.add(seat);
        // A rejected adapter call can still have changed the engine. Treat the
        // attempted transition as needing compensation either way.
        attemptedDisconnect = true;
        await this.awaitEngineMutation(() => this.adapter.setSeatConnected(seat, false));
      }

      await this.persistSessionStrict();
      // The leave is durable: nothing is owed to or about this seat's token.
      this.clearOwedForSeat(seat, draftToken);
    } catch (error) {
      // A failed leave transition leaves the prior durable session
      // authoritative. Restore its complete in-memory counterpart before
      // returning without an acknowledgement, so the existing recovery
      // capability stays usable.
      if (!sessionEnded) this.guestSessions.set(seat, session);
      const reconnectDeadline = priorGraceDeadline
        ?? priorReconnectDeadline
        ?? (sessionEndedAt === null ? undefined : sessionEndedAt + this.gracePeriodMs);
      if (sessionEnded && reconnectDeadline !== undefined) {
        this.scheduleReconnectGrace(seat, reconnectDeadline);
      } else if (priorGraceDeadline !== undefined) {
        this.scheduleReconnectGrace(seat, priorGraceDeadline);
      } else if (priorReconnectDeadline !== undefined) {
        this.reconnectDeadlines.set(seat, priorReconnectDeadline);
      }
      if (priorWorkspace !== undefined) this.perSeatWorkspaceSnapshots.set(seat, priorWorkspace);
      if (priorToken !== undefined) this.seatTokens.set(seat, priorToken);
      if (priorName !== undefined) this.seatNames.set(seat, priorName);
      if (wasKicked) this.kickedTokens.add(draftToken);
      else this.kickedTokens.delete(draftToken);
      if (wasExpired) this.expiredDisconnectedSeats.add(seat);
      else this.expiredDisconnectedSeats.delete(seat);
      let compensated = true;
      if (this.draftStarted && attemptedDisconnect && !sessionEnded) {
        try {
          await this.awaitEngineMutation(() => this.adapter.setSeatConnected(seat, true));
        } catch (rollbackError) {
          compensated = false;
          const message = rollbackError instanceof Error ? rollbackError.message : String(rollbackError);
          console.error("[P2PDraftHost] leave rollback connectivity failed:", rollbackError);
          this.emit({ type: "error", message: `leave rollback connectivity failed: ${message}` });
        }
      }
      if (sessionEnded && this.draftStarted) {
        try {
          // A connection that closed during the failed leave is still gone.
          // Keep the engine paused/disconnected for its recovered grace
          // window instead of compensating it back to a live seat.
          await this.awaitEngineMutation(() => this.adapter.setSeatConnected(seat, false));
        } catch (disconnectError) {
          compensated = false;
          this.reportDetachedMutationFailure("leave disconnect recovery", disconnectError);
        }
      }
      if (compensated) {
        this.discardCompensatedResult();
        if (sessionEnded) {
          try {
            await this.persistSessionStrict();
          } catch (persistError) {
            this.reportDetachedMutationFailure("leave disconnect recovery", persistError);
          }
        }
      } else {
        this.blockUncompensatedResult("Leave engine compensation failed");
      }
      if (sessionEnded) {
        if (this.draftStarted) this.reconcileEffectivePause();
        else this.syncLobbyToGuests();
      }
      throw error;
    } finally {
      stopWatchingSession();
    }
    try {
      await session.send({
        type: "draft_leave_ack",
        draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
        draftToken,
      });
    } catch (error) {
      // The leave is already durable. A failed notification cannot skip
      // terminal cleanup or hide the departure from the remaining seats.
      console.warn("[P2PDraftHost] leave acknowledgement failed:", error);
    }
    session.close("Participant left draft");

    if (this.draftStarted) {
      await this.broadcastViews();
      this.reconcileEffectivePause();
    } else {
      this.syncLobbyToGuests();
    }
    this.emit({ type: "seatDisconnected", seatIndex: seat });
  }

  private handleGuestDisconnect(seat: number): void {
    if (
      this.persistenceClosed
      || this.lifecycle === "provisional"
      || this.lifecycle === "retired"
      || this.lifecycle === "blocked"
      || this.lifecycle === "closed"
    ) {
      return;
    }
    if (!this.guestSessions.has(seat)) return;
    if (this.disconnectedSeats.has(seat)) return;

    const session = this.guestSessions.get(seat)!;
    const token = this.seatTokens.get(seat);
    this.guestSessions.delete(seat);

    if (this.lifecycle === "quiescing" || this.lifecycle === "quiesced") {
      this.deferredDisconnects.set(seat, { session, token });
      return;
    }

    this.scheduleReconnectGrace(
      seat,
      this.reconnectDeadlines.get(seat) ?? Date.now() + this.gracePeriodMs,
    );
    this.recordOwed({
      kind: "disconnect",
      epoch: this.engineEpoch,
      seat,
      token: token ?? null,
      session,
      reduced: false,
    });
    this.requestOwedDrain();
  }

  private armUnscheduledReconnectGraces(): void {
    if (!this.canArmTimers()) return;
    for (const [seat, grace] of [...this.disconnectedSeats.entries()]) {
      if (grace.timer === null) {
        this.scheduleReconnectGrace(seat, grace.deadlineAt);
      }
    }
  }

  // ── Owed publications ────────────────────────────────────────────────

  private clearOwedPublications(): void {
    this.owed.clear();
    this.publishedPause = null;
  }

  /** Notes that a publication is owed, keeping the earlier position of a repeat. */
  private recordOwed(entry: OwedPublication): void {
    if (
      this.persistenceClosed
      || this.lifecycle === "retired"
      || this.lifecycle === "blocked"
      || this.lifecycle === "closed"
    ) {
      return;
    }
    const key = owedKey(entry);
    const existing = this.owed.get(key);
    if (existing?.kind === "views" && entry.kind === "views") {
      for (const [seat, token] of entry.recipients) existing.recipients.set(seat, token);
      return;
    }
    if (existing && (entry.kind === "lobby" || entry.kind === "pause")) return;
    if (
      existing?.kind === "seatMessage"
      && entry.kind === "seatMessage"
      && existing.token === entry.token
      && existing.epoch === entry.epoch
    ) {
      // The standing entry keeps its obligation; newer content moves it to a new revision.
      if (!sameWireContent(existing.message, entry.message)) {
        existing.message = entry.message;
        existing.revision += 1;
      }
      return;
    }
    this.owed.set(key, entry);
  }

  /**
   * The one seat-scoped clear: removes every entry owed to this seat under this
   * token, and the seat from a recipient set. A seat reused under a newer token
   * keeps its entries.
   */
  private clearOwedForSeat(seat: number, token: string | null): void {
    for (const [key, entry] of [...this.owed]) {
      const scope = owedScope(entry);
      if (!scope.has(seat) || scope.get(seat) !== token) continue;
      if (entry.kind === "views") {
        entry.recipients.delete(seat);
        if (entry.recipients.size === 0) this.owed.delete(key);
      } else {
        this.owed.delete(key);
      }
    }
  }

  private async deliverOwed(entry: OwedPublication): Promise<OwedOutcome> {
    switch (entry.kind) {
      case "views":
        return this.deliverViews();
      case "lobby":
        return this.deliverLobby() ? "delivered" : "kept";
      case "pause":
        if (!this.canPublish()) return "kept";
        this.owed.delete("pause");
        this.reconcileEffectivePause();
        return "delivered";
      case "graceExpired":
        return this.deliverGraceExpired(entry);
      case "kick":
        return this.deliverKick(entry);
      case "disconnect":
        return this.deliverDisconnect(entry);
      case "event":
        return this.deliverOwedEvent(entry);
      case "seatMessage":
        return this.deliverSeatMessage(entry);
      case "matchTail":
        return this.deliverMatchTail(entry);
      case "backupCleanup":
        // Detached: the drain runs inside the authoritative mutation queue, so awaiting
        // the request and the upload it waits for could stall every later mutation.
        if (!this.canPublish()) return "kept";
        this.owed.delete(owedKey(entry));
        void this.deleteServerBackup();
        return "delivered";
      default:
        return assertNever(entry);
    }
  }

  /**
   * Asks for the one drain. It runs behind the running mutation, so a handler's
   * own acknowledgement and owner projection precede the views it owes.
   */
  private requestOwedDrain(): void {
    if (this.owed.size === 0 || !this.canArmTimers()) return;
    if (this.owedDrain !== null) {
      this.owedDrainAgain = true;
      return;
    }
    this.owedDrain = Promise.resolve();
    const drain: Promise<void> = this.enqueueAuthoritativeMutation(() => this.drainOwed())
      .catch((error: unknown) => {
        if (
          (this.lifecycle === "standalone" || this.lifecycle === "installed")
          && !this.persistenceClosed
          && this.resultState.kind !== "blocked"
        ) {
          this.reportDetachedMutationFailure("owed publication", error);
        }
      })
      .finally(() => {
        if (this.owedDrain === drain) this.owedDrain = null;
        if (this.owedDrainAgain) {
          this.owedDrainAgain = false;
          this.requestOwedDrain();
        }
      });
    this.owedDrain = drain;
  }

  /**
   * Asks for the one heal continuation pass, behind the owed drain of the same
   * heal so each continuation's publications follow what was already owed.
   */
  private requestHealContinuation(): void {
    if (this.healContinuation !== "owed" || !this.draftStarted || !this.canArmTimers()) return;
    if (this.healPass !== null) {
      this.healPassAgain = true;
      return;
    }
    const epoch = this.engineEpoch;
    this.healPass = Promise.resolve();
    const pass: Promise<void> = this.enqueueAuthoritativeMutation(() => this.continueHealedTransitions(epoch))
      .catch((error: unknown) => {
        if (
          (this.lifecycle === "standalone" || this.lifecycle === "installed")
          && !this.persistenceClosed
          && this.resultState.kind !== "blocked"
        ) {
          this.reportDetachedMutationFailure("heal continuation", error);
        }
      })
      .finally(() => {
        if (this.healPass === pass) this.healPass = null;
        if (this.healPassAgain) {
          this.healPassAgain = false;
          this.requestHealContinuation();
        }
      });
    this.healPass = pass;
  }

  /**
   * What a committed state still owes after a heal. Each entry pairs the
   * engine-state predicate with the success path's own function; the view is
   * re-read before each, so a continuation an earlier one satisfied is skipped.
   */
  private readonly healContinuations: readonly HealContinuation[] = [
    {
      owes: () => this.pendingSharedStackPostSave,
      run: async () => { await this.finishSharedStackDecision(); },
      whilePaused: "defer",
    },
    {
      // On a shared stack a bot holding the turn is owed its move. Under
      // pick-and-pass only a recorded drive is owed, in the step it was
      // recorded for, and only while a bot there still holds a pack.
      owes: (view) => committedStateOwes(view) === "draftTurns"
        && (view.shared_stack
          ? botHoldsSharedStackTurn(view)
          : this.pendingBotTurnsPostSave?.step === this.pickStepOf(view).key
            && view.seats.some((seat) => seat.is_bot && seat.active_pack_count > 0)),
      run: async (view) => {
        const owed = this.pendingBotTurnsPostSave;
        if (!view.shared_stack && owed?.kind === "sweep") {
          // The sweep's own remainder picks for every seat still owing this
          // step, drives the bots, finishes the step and publishes.
          await this.autoPickAllPending();
          return;
        }
        if (view.shared_stack) {
          await this.loadCardDatabaseForSharedStackBots(
            (await this.ensureProcedure()).distribution,
            view.seats.filter((seat) => seat.is_bot).length,
          );
        }
        await this.resolveBotPicks({ emit: owed?.kind === "drive" && owed.emit, persist: true });
        await this.broadcastViews();
      },
      whilePaused: "defer",
    },
    {
      owes: () => this.picksThisRound.size > 0,
      run: async () => { await this.finishPickRoundIfReady(); },
      whilePaused: "defer",
    },
    {
      owes: (view) => committedStateOwes(view) === "pairings",
      run: () => this.generatePairingsInner(),
      whilePaused: "run",
    },
    {
      owes: (view) => committedStateOwes(view) === "launches" && this.undispatchedPairings(view).length > 0,
      run: async (view) => {
        try {
          await this.launchRoundPairings(view);
        } catch (err) {
          const message = err instanceof Error ? err.message : String(err);
          this.emit({ type: "error", message: `Failed to launch matches: ${message}` });
        }
      },
      whilePaused: "run",
    },
    {
      owes: () => [...this.bo3State].some(([matchId, state]) => this.intergameStepOwed(matchId, state)),
      run: async () => {
        for (const [matchId, state] of [...this.bo3State]) {
          if (this.bo3State.get(matchId) !== state) continue;
          if (this.sideboardStepOwed(matchId, state)) await this.settleSubmittedSideboards(matchId, state);
          const playDraw = this.playDrawCommandOf(matchId, state);
          if (playDraw && this.intergameCommandUnsettled(playDraw)) await this.continueIntergameCommand(playDraw);
        }
      },
      whilePaused: "run",
    },
    {
      owes: () => this.pendingReceiptContinuationsPostSave.size > 0,
      run: async () => {
        for (const commandId of [...this.pendingReceiptContinuationsPostSave]) {
          const command = this.intergameCommands.snapshot().find((candidate) => candidate.commandId === commandId);
          if (command) await this.continueReceiptedIntergameCommand(command);
          else this.pendingReceiptContinuationsPostSave.delete(commandId);
        }
      },
      whilePaused: "run",
    },
  ];

  private async continueHealedTransitions(epoch: number): Promise<void> {
    // The obligation is discharged only as it stood when the pass began: by
    // a pass that went through every entry, by an epoch move, or by a throw
    // while the host is live (standalone or installed, persistence open).
    // A throw before the first owing entry has started discharges nothing.
    const noted = this.healFailuresNoted;
    let started = false;
    let deferred = false;
    const discharge = () => {
      if (this.healFailuresNoted !== noted) return;
      this.healContinuation = deferred ? "awaitingResume" : "settled";
    };
    try {
      for (const continuation of this.healContinuations) {
        if (epoch !== this.engineEpoch) {
          discharge();
          return;
        }
        if (!this.draftStarted || !this.canArmTimers()) return;
        const view = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
        if (!continuation.owes(view)) continue;
        started = true;
        if (this.paused && continuation.whilePaused === "defer") {
          deferred = true;
          continue;
        }
        await continuation.run(view);
      }
    } catch (error) {
      this.failedHealGeneration = this.resultState.generation;
      if (started && !this.persistenceClosed && (this.lifecycle === "standalone" || this.lifecycle === "installed")) {
        discharge();
      }
      throw error;
    }
    discharge();
  }

  private async drainOwed(): Promise<void> {
    for (let progressed = true; progressed;) {
      progressed = false;
      for (const [key, entry] of [...this.owed]) {
        if (this.owed.get(key) !== entry) continue;
        if (entry.epoch !== this.engineEpoch) {
          this.owed.delete(key);
          continue;
        }
        if (!this.canPublish()) return;
        let outcome: OwedOutcome;
        try {
          outcome = await this.deliverOwed(entry);
        } catch (error) {
          this.reportDetachedMutationFailure(
            entry.kind === "disconnect" ? "guest disconnect" : "owed publication",
            error,
          );
          return;
        }
        if (outcome === "kept" || outcome === "handed") continue;
        if (this.owed.get(key) === entry) this.owed.delete(key);
        progressed = true;
      }
    }
  }

  /** The event as it is true now: a start announcement carries the host's current view. */
  private async liveOwedEvent(event: OwedEventPayload): Promise<OwedEventPayload> {
    switch (event.type) {
      case "draftStarted":
        return {
          type: "draftStarted",
          view: await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0)),
        };
      case "roundComplete":
      case "roundAdvanced":
        return event;
      default:
        return assertNever(event);
    }
  }

  private async deliverOwedEvent(entry: OwedEventEntry): Promise<OwedOutcome> {
    if (!this.canPublish()) return "kept";
    let live: OwedEventPayload;
    try {
      live = await this.liveOwedEvent(entry.event);
    } catch (error) {
      // A read that a retire or block overtook leaves the entry as it was and
      // reports nothing through a host that can no longer publish.
      if (!this.canPublish()) return "kept";
      throw error;
    }
    // `emit` re-checks the gate once the view is read, and owes the event again,
    // with that view, when the gate shut meanwhile.
    this.emit(live);
    return "delivered";
  }

  private async deliverDisconnect(entry: DisconnectEntry): Promise<OwedOutcome> {
    const seat = entry.seat;
    const key = owedKey(entry);
    if (this.guestSessions.has(seat) || (this.seatTokens.get(seat) ?? null) !== entry.token) {
      return "dropped";
    }
    if (!this.canPublish()) return "kept";
    if (!entry.reduced) {
      if (this.draftStarted) {
        await this.awaitEngineMutation(() => this.adapter.setSeatConnected(seat, false));
      }
      entry.reduced = true;
      await this.persistSessionStrict();
    }
    // A reconnect retracts the entry while the seat is being reduced.
    if (this.owed.get(key) !== entry) return "dropped";
    this.owed.delete(key);
    if (this.draftStarted) {
      await this.broadcastViews();
      this.reconcileEffectivePause();
    } else {
      this.syncLobbyToGuests();
    }
    this.emit({ type: "seatDisconnected", seatIndex: seat });
    return "delivered";
  }

  private deliverKick(entry: KickEntry): OwedOutcome {
    if (!this.canPublish()) return "kept";
    this.owed.delete(owedKey(entry));
    if (entry.session) {
      entry.session.send({ type: "draft_kicked", reason: entry.reason });
      entry.session.close("Kicked");
    }
    this.emit({ type: "seatKicked", seatIndex: entry.seat, reason: entry.reason });
    this.syncLobbyToGuests();
    this.reconcileEffectivePause();
    return "delivered";
  }

  private async deliverGraceExpired(entry: GraceExpiredEntry): Promise<OwedOutcome> {
    if (
      !this.expiredDisconnectedSeats.has(entry.seat)
      || (this.seatTokens.get(entry.seat) ?? null) !== entry.token
    ) {
      return "dropped";
    }
    if (!this.canPublish()) return "kept";
    if (!entry.reduced) {
      await this.awaitEngineMutation(() => this.adapter.setSeatConnected(entry.seat, false));
      entry.reduced = true;
      await this.persistSessionStrict();
      if (!this.canPublish()) return "kept";
    }
    this.owed.delete(owedKey(entry));
    this.emit({
      type: "seatKicked",
      seatIndex: entry.seat,
      reason: DraftPauseReason.DisconnectGraceExpired,
    });
    this.publishPause(DraftPauseReason.DisconnectGraceExpired);
    this.reconcileEffectivePause();
    return "delivered";
  }

  /** Whether a seat can still be sent a seat message: not a bot, kicked or expired seat. */
  private canReceiveSeatMessages(seat: number): boolean {
    if (seat === 0) return true;
    const token = this.seatTokens.get(seat);
    return (
      token !== undefined
      && !this.kickedTokens.has(token)
      && !this.expiredDisconnectedSeats.has(seat)
    );
  }

  /**
   * Notes that a seat is owed a message. A match start is rebuilt by the
   * reconnect replay for a seat with no deliverable session, so it is held
   * only for a recipient that can be sent it now. Returns the entry standing
   * under the key for this seat's token and epoch, or null when none was
   * recorded.
   */
  private recordSeatMessage(seat: number, message: SeatMessage): SeatMessageEntry | null {
    const key = owedSeatMessageKey(message);
    if (key === null || !this.canReceiveSeatMessages(seat)) return null;
    if (message.type === "draft_match_start" && seat !== 0 && !this.deliverableSession(seat)) return null;
    const token = this.seatTokens.get(seat) ?? null;
    const entry: SeatMessageEntry = {
      kind: "seatMessage",
      epoch: this.engineEpoch,
      seat,
      token,
      key,
      message,
      revision: 0,
      inFlight: new Map(),
      acceptedBy: null,
    };
    this.recordOwed(entry);
    const standing = this.owed.get(owedKey(entry));
    return standing?.kind === "seatMessage" && standing.token === token && standing.epoch === entry.epoch
      ? standing
      : null;
  }

  /** The message as it is true now, or null when it is no longer owed. */
  private async liveSeatMessage(entry: SeatMessageEntry): Promise<SeatMessage | null> {
    const message = entry.message;
    if (!this.canReceiveSeatMessages(entry.seat)) return null;
    switch (message.type) {
      case "draft_match_start": {
        const matchId = message.launch.matchId;
        const view = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
        if (!findOpenPairing(view, matchId)) return null;
        const launch = this.matchLaunches.get(matchId)?.get(entry.seat);
        return launch ? { type: "draft_match_start", launch } : null;
      }
      case "draft_bo3_sideboard_prompt":
        return this.bo3State.get(message.matchId)?.gameNumber === message.gameNumber ? message : null;
      case "draft_bo3_play_draw_prompt": {
        const state = this.bo3State.get(message.matchId);
        return state?.gameNumber === message.gameNumber && state.loserSeat === entry.seat ? message : null;
      }
      case "draft_bo3_score_update": {
        const view = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
        return findOpenPairing(view, message.matchId) ? message : null;
      }
      case "draft_bo3_game_start": {
        const view = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
        return findOpenPairing(view, message.matchId) && !this.bo3State.has(message.matchId)
          ? message
          : null;
      }
      case "draft_bo3_intergame_authorized": {
        const live = this.intergameCommands
          .snapshot()
          .find((candidate) => candidate.commandId === message.command.commandId);
        if (
          !live
          || (live.status !== "Executing" && live.status !== "Authorized")
          || this.dispatchedIntergameCommands.has(live.commandId)
          || this.bo3State.get(live.matchId)?.gameNumber !== live.gameNumber
        ) {
          return null;
        }
        return {
          type: "draft_bo3_intergame_authorized",
          command: { ...live, status: "Authorized" },
          acknowledgement: commandAcknowledgement(live),
        };
      }
      case "draft_paused": {
        const reason = this.effectivePauseReason();
        return reason === null ? null : { type: "draft_paused", reason };
      }
      case "draft_commander_launch":
      case "draft_error":
        return null;
      default:
        return assertNever(message);
    }
  }

  private async deliverSeatMessage(entry: SeatMessageEntry): Promise<OwedOutcome> {
    if (!this.canPublish()) return "kept";
    // A send of this entry still queued on the seat's session is not sent twice.
    const current = entry.seat === 0 ? undefined : this.deliverableSession(entry.seat);
    if (current && entry.inFlight.has(current)) return "handed";
    const message = await this.liveSeatMessage(entry);
    if (!this.canPublish()) return "kept";
    // A live send of the same message, or a seat clear, can discharge the
    // entry while the view is being read.
    if (this.owed.get(owedKey(entry)) !== entry) return "dropped";
    if (message === null) return "dropped";
    if (entry.seat !== 0 && !this.deliverableSession(entry.seat)) return "kept";
    const outcome = this.sendToSeat(entry.seat, message);
    switch (outcome) {
      case "accepted":
        return "delivered";
      case "handed":
      case "inFlight":
        return "handed";
      case "owed":
        return "kept";
      default:
        return assertNever(outcome);
    }
  }

  /**
   * The one discharge of a seat send: removes the entry it was owed under, if
   * it still stands, and marks an authorization dispatched.
   */
  private acceptSeatMessage(message: SeatMessage, entry: SeatMessageEntry | null): void {
    if (entry && this.owed.get(owedKey(entry)) === entry) this.owed.delete(owedKey(entry));
    if (message.type === "draft_bo3_intergame_authorized") {
      this.dispatchedIntergameCommands.add(message.command.commandId);
    }
  }

  /**
   * Settles a guest send of an owed entry. A rejection, or an entry that was
   * replaced, cleared or belongs to another epoch, clears only this send's
   * claim; an acceptance discharges the revision it was sent for.
   */
  private async settleSeatSend(
    entry: SeatMessageEntry,
    session: DraftPeerSession,
    revision: number,
    sending: Promise<void>,
  ): Promise<void> {
    let accepted = true;
    try {
      await sending;
    } catch {
      accepted = false;
    }
    if (entry.inFlight.get(session) === revision) entry.inFlight.delete(session);
    if (!accepted || this.owed.get(owedKey(entry)) !== entry || entry.epoch !== this.engineEpoch) return;
    if (this.guestSessions.get(entry.seat) !== session) {
      // The seat does not hold this session now; a durable detachment never
      // reinstalls it, while a failed leave restores it and
      // the next send to it then discharges the entry without a second send.
      entry.acceptedBy = { session, revision };
      return;
    }
    if (entry.revision !== revision) {
      // Refreshed while queued: the newer content is still owed.
      this.requestOwedDrain();
      return;
    }
    this.acceptSeatMessage(entry.message, entry);
  }

  /** Whether the match state the tail announces is still the one it was made for. */
  private async matchTailIsLive(entry: MatchTailEntry): Promise<boolean> {
    switch (entry.phase) {
      case "sideboard":
      case "playDraw":
        return this.bo3State.get(entry.matchId)?.gameNumber === entry.gameNumber;
      case "gameStart": {
        const view = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
        return findOpenPairing(view, entry.matchId) !== undefined && !this.bo3State.has(entry.matchId);
      }
      default:
        return assertNever(entry.phase);
    }
  }

  private async deliverMatchTail(entry: MatchTailEntry): Promise<OwedOutcome> {
    if (!this.canPublish()) return "kept";
    const live = await this.matchTailIsLive(entry);
    if (!this.canPublish()) return "kept";
    // A tail the live path announced meanwhile is not announced again.
    if (this.owed.get(owedKey(entry)) !== entry) return "dropped";
    if (!live) return "dropped";
    return this.announceMatchTail(entry);
  }

  /**
   * Starts the clock and raises the event a match transition owes the host.
   * A clock starts when its tail is announced and is never held by a seat.
   */
  private announceMatchTail(entry: MatchTailEntry): OwedOutcome {
    if (!this.canPublish()) return "kept";
    this.owed.delete(owedKey(entry));
    switch (entry.phase) {
      case "sideboard":
        if (entry.timerMs > 0) this.startSideboardTimer(entry.matchId);
        this.emit({ type: "bo3SideboardPromptSent", matchId: entry.matchId });
        break;
      case "playDraw":
        if (entry.timerMs > 0) this.startPlayDrawTimer(entry.matchId);
        break;
      case "gameStart":
        this.emit({ type: "bo3GameStarted", matchId: entry.matchId, gameNumber: entry.gameNumber });
        break;
      default:
        return assertNever(entry.phase);
    }
    return "delivered";
  }

  private scheduleReconnectGrace(seat: number, deadlineAt: number): void {
    const prior = this.disconnectedSeats.get(seat);
    if (prior?.timer !== null && prior?.timer !== undefined) {
      clearTimeout(prior.timer);
    }
    this.reconnectDeadlines.set(seat, deadlineAt);
    const grace: { deadlineAt: number; timer: ReturnType<typeof setTimeout> | null } = {
      deadlineAt,
      timer: null,
    };
    this.disconnectedSeats.set(seat, grace);
    if (!this.canArmTimers()) return;
    const expiryStorage = this.storage;
    const expiryEpoch = this.engineEpoch;
    const remainingMs = Math.max(0, deadlineAt - Date.now());
    grace.timer = setTimeout(() => {
      if (this.disconnectedSeats.get(seat) !== grace) {
        return;
      }
      grace.timer = null;
      if (
        !this.timerCallbackMayRun()
        || !sameStorageBinding(this.storage, expiryStorage)
        || this.engineEpoch !== expiryEpoch
      ) {
        return;
      }
      this.runDetachedMutation("reconnect grace expiry", async () => {
        if (
          this.disconnectedSeats.get(seat) !== grace
          || !this.canArmTimers()
          || !sameStorageBinding(this.storage, expiryStorage)
          || this.engineEpoch !== expiryEpoch
        ) {
          return;
        }
        await this.expireReconnectGrace(seat);
      });
    }, remainingMs);
  }

  private clearReconnectGrace(seat: number): void {
    const grace = this.disconnectedSeats.get(seat);
    if (grace?.timer !== null && grace?.timer !== undefined) clearTimeout(grace.timer);
    this.disconnectedSeats.delete(seat);
  }

  /**
   * Only this derived state controls visibility and timers.  Clearing a
   * reconnect grace must never accidentally cancel a host's explicit pause.
   */
  private reconcileEffectivePause(): void {
    const shouldPause = this.manualPause || this.disconnectedSeats.size > 0 || this.expiredDisconnectedSeats.size > 0;
    if (shouldPause === this.paused) {
      // A pause computed while the gate was shut or a save failed is still
      // owed; publishing compares against what was last published.
      this.publishPause();
      return;
    }
    this.paused = shouldPause;
    if (shouldPause) {
      this.freezeActiveTimer();
      this.publishPause();
      return;
    }
    this.publishPause();
    if (this.healContinuation === "awaitingResume") {
      this.healContinuation = "owed";
      this.requestHealContinuation();
    }
    if (this.resumeFrozenTimer()) return;
    // Recovery must arm from the published classification, not from the pod
    // policy: the banner and the live clock are one authority, and a restored
    // pod may predate the current policy defaults while its procedure is the
    // same. `restoreFromPersisted` awaits `ensureLobbyMetadata` before this
    // runs; every other caller is an installed host with the projection cached.
    if (this.draftStarted && this.isPickClockTimed()) {
      const epoch = this.engineEpoch;
      const continuation = (async () => {
        try {
          const view = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
          if (
            this.persistenceClosed
            || this.engineEpoch !== epoch
            || (
              this.lifecycle !== "standalone"
              && this.lifecycle !== "installed"
              && this.lifecycle !== "quiescing"
            )
          ) {
            return;
          }
          const presentation = draftViewPresentation(view);
          if (presentation.podPhase === "drafting" && !presentation.isReadOnly) {
            this.startPickTimer(view.pick_number);
          }
        } catch { /* A later authoritative operation will retry timer setup. */ }
      })();
      this.detachedContinuations.add(continuation);
      void continuation.finally(() => {
        this.detachedContinuations.delete(continuation);
      });
    }
  }

  /** The reason the pod is paused for now, or null when it is not paused. */
  private effectivePauseReason(): DraftPauseReason | null {
    if (!this.paused) return null;
    return this.manualPause ? DraftPauseReason.PausedByHost : DraftPauseReason.PlayerDisconnected;
  }

  /**
   * Tells guests and the host's consumers the effective pause state, once. The
   * message and event go out only when paused-ness differs from what was last
   * published, or when a forced reason (a grace expiry's) differs from the
   * reason last published. While the gate is shut nothing is sent; an
   * unforced pause stays owed and a forced one is owed by its own entry.
   */
  private publishPause(forced?: DraftPauseReason): void {
    const reason: DraftPauseReason | null = forced ?? this.effectivePauseReason();
    if (forced === undefined ? (reason === null) === (this.publishedPause === null) : this.publishedPause === forced) {
      this.owed.delete("pause");
      return;
    }
    if (this.lifecycle !== "provisional" && !this.canPublish()) {
      if (forced === undefined) this.recordOwed({ kind: "pause", epoch: this.engineEpoch });
      return;
    }
    this.owed.delete("pause");
    this.publishedPause = reason;
    if (reason !== null) {
      this.broadcastToGuests({ type: "draft_paused", reason });
      this.emit({ type: "draftPaused", reason });
      return;
    }
    this.broadcastToGuests({ type: "draft_resumed" });
    this.emit({ type: "draftResumed" });
  }

  /** One durable terminal transition for live and recovered reconnect grace. */
  private async expireReconnectGrace(seat: number): Promise<void> {
    // Grace expiry remains an effective pause: a missing player cannot
    // silently resume the pod just because their reconnect window ended.
    if (!this.disconnectedSeats.has(seat)) return;
    const token = this.seatTokens.get(seat) ?? null;
    this.clearReconnectGrace(seat);
    this.reconnectDeadlines.delete(seat);
    if (!this.draftStarted) {
      this.seatTokens.delete(seat);
      this.seatNames.delete(seat);
      this.perSeatWorkspaceSnapshots.delete(seat);
      this.clearOwedForSeat(seat, token);
      this.recordOwed({ kind: "lobby", epoch: this.engineEpoch });
      await this.persistSessionStrict();
      this.syncLobbyToGuests();
      this.emit({ type: "seatDisconnected", seatIndex: seat });
      return;
    }
    // The terminal outage stands before the engine is told, so a rejected call
    // leaves a seat that still pauses the pod and an expiry that is still owed.
    this.expiredDisconnectedSeats.add(seat);
    // The clear comes first so it never removes the entry recorded here.
    this.clearOwedForSeat(seat, token);
    const owed: GraceExpiredEntry = { kind: "graceExpired", epoch: this.engineEpoch, seat, token, reduced: false };
    this.recordOwed(owed);
    try {
      await this.deliverGraceExpired(owed);
    } finally {
      // Asked for once the queue is idle, so that the drain does not flush first
      // and ask for itself again.
      void this.mutationQueue.then(() => this.requestOwedDrain());
    }
  }

  // ── Timer management ─────────────────────────────────────────────────

  private clearActiveTimer(): void {
    if (this.timerInterval !== null) {
      clearInterval(this.timerInterval);
      this.timerInterval = null;
    }
    this.timerGeneration++;
    this.timerContext = null;
    this.timerTargetMatchId = null;
    this.pickTimerExpired = false;
    this.pickTimerSweepGeneration = null;
    this.bo3TimerSweepGeneration = null;
  }

  private suspendInstallationTimers(): void {
    this.cancelDurabilityRetry();
    if (this.timerInterval !== null) {
      clearInterval(this.timerInterval);
      this.timerInterval = null;
    }
    this.timerGeneration++;
    for (const grace of this.disconnectedSeats.values()) {
      if (grace.timer !== null) {
        clearTimeout(grace.timer);
        grace.timer = null;
      }
    }
  }

  private resumeInstallationTimers(askHeal = true): void {
    if (!this.canArmTimers()) return;
    this.armUnscheduledReconnectGraces();
    this.requestOwedDrain();
    if (askHeal) this.requestHealContinuation();
    if (this.timerContext && this.timerInterval === null) {
      const remaining = Math.max(0, this.timerEndAt - Date.now());
      switch (this.timerContext) {
        case "pick": {
          const wasExpired = this.pickTimerExpired;
          this.startPickTimer(undefined, remaining);
          if (wasExpired && this.timerContext === "pick") {
            this.pickTimerExpired = true;
          }
          break;
        }
        case "sideboard":
          if (this.timerTargetMatchId) {
            this.startSideboardTimer(this.timerTargetMatchId, remaining);
          }
          break;
        case "playdraw":
          if (this.timerTargetMatchId) {
            this.startPlayDrawTimer(this.timerTargetMatchId, remaining);
          }
          break;
      }
    }
  }

  private freezeActiveTimer(): void {
    if (this.timerContext) {
      this.frozenTimer = {
        context: this.timerContext,
        remainingMs: Math.max(0, this.timerEndAt - Date.now()),
        matchId: this.timerTargetMatchId,
      };
    }
    this.clearActiveTimer();
  }

  private resumeFrozenTimer(): boolean {
    const timer = this.frozenTimer;
    this.frozenTimer = null;
    if (!timer || timer.remainingMs <= 0) return false;
    switch (timer.context) {
      case "pick": this.startPickTimer(undefined, timer.remainingMs); return true;
      case "sideboard": if (timer.matchId) { this.startSideboardTimer(timer.matchId, timer.remainingMs); return true; } return false;
      case "playdraw": if (timer.matchId) { this.startPlayDrawTimer(timer.matchId, timer.remainingMs); return true; } return false;
    }
  }

  private startPickTimer(pickNumber?: number, durationOverride?: number): void {
    this.clearActiveTimer();
    // The eligibility is the engine projection's classification, the same value
    // published on the lobby banner. Asking `pod_policy` here would be a second
    // authority: a pod policy or procedure change could leave the badge showing
    // a clock the host does not arm, or arming one the badge hides. `null`
    // means the projection has not been published (not an installed host), so
    // refuse to arm rather than guess.
    if (!this.isPickClockTimed()) return;
    this.timerContext = "pick";
    const duration = durationOverride ?? pickTimerDurationMs(pickNumber ?? 0);
    this.timerRemainingMs = duration;
    this.timerEndAt = Date.now() + duration;
    if (!this.canArmTimers()) return;
    const generation = this.timerGeneration;
    this.timerInterval = setInterval(() => {
      this.onPickTimerTick(generation);
    }, 1_000);
  }

  private onPickTimerTick(generation: number = this.timerGeneration): void {
    if (
      generation !== this.timerGeneration
      || this.timerContext !== "pick"
      || !this.timerCallbackMayRun()
    ) {
      return;
    }
    this.timerRemainingMs = Math.max(0, this.timerEndAt - Date.now());
    this.broadcastToGuests({ type: "draft_timer_sync", remainingMs: this.timerRemainingMs });
    // The same reading to the host's own store. `broadcastToGuests` cannot
    // deliver it: the host holds no guest session of its own.
    this.emit({ type: "timerTick", remainingMs: this.timerRemainingMs });
    if (this.timerRemainingMs <= 0) {
      if (!this.pickTimerExpired) {
        this.pickTimerExpired = true;
        this.emit({ type: "timerExpired" });
      }
      if (this.pickTimerSweepGeneration === generation) return;
      this.pickTimerSweepGeneration = generation;
      const expiryStorage = this.storage;
      const expiryEpoch = this.engineEpoch;
      void this.enqueueAuthoritativeMutation(async () => {
        if (
          !this.canArmTimers()
          || !sameStorageBinding(this.storage, expiryStorage)
          || this.engineEpoch !== expiryEpoch
          || this.timerGeneration !== generation
          || this.timerContext !== "pick"
        ) {
          return;
        }
        await this.autoPickAllPending();
      }).then(
        () => {
          if (this.timerGeneration === generation && this.timerContext === "pick") {
            this.clearActiveTimer();
          }
        },
        (error: unknown) => {
          this.reportDetachedMutationFailure("pick timer expiry", error);
        },
      ).finally(() => {
        if (this.pickTimerSweepGeneration === generation) {
          this.pickTimerSweepGeneration = null;
        }
      });
    }
  }

  private startSideboardTimer(matchId: string, durationOverride?: number): void {
    this.clearActiveTimer();
    this.timerContext = "sideboard";
    const duration = durationOverride ?? 60_000;
    this.timerTargetMatchId = matchId;
    this.timerRemainingMs = duration;
    this.timerEndAt = Date.now() + duration;
    if (!this.canArmTimers()) return;
    const generation = this.timerGeneration;
    const armedGameNumber = this.bo3State.get(matchId)?.gameNumber;
    this.timerInterval = setInterval(() => {
      if (
        generation !== this.timerGeneration
        || this.timerContext !== "sideboard"
        || this.timerTargetMatchId !== matchId
        || !this.timerCallbackMayRun()
      ) {
        return;
      }
      this.timerRemainingMs = Math.max(0, this.timerEndAt - Date.now());
      this.broadcastToGuests({ type: "draft_timer_sync", remainingMs: this.timerRemainingMs });
      if (this.timerRemainingMs <= 0) {
        if (this.bo3TimerSweepGeneration === generation) return;
        this.bo3TimerSweepGeneration = generation;
        const expiryStorage = this.storage;
        const expiryEpoch = this.engineEpoch;
        void this.enqueueAuthoritativeMutation(async () => {
          if (
            !this.canArmTimers()
            || !sameStorageBinding(this.storage, expiryStorage)
            || this.engineEpoch !== expiryEpoch
            || this.timerGeneration !== generation
            || this.timerContext !== "sideboard"
            || this.timerTargetMatchId !== matchId
            || this.bo3State.get(matchId)?.gameNumber !== armedGameNumber
          ) {
            return;
          }
          await this.autoSubmitSideboards(matchId);
        }).then(
          () => {
            if (
              this.timerGeneration === generation
              && this.timerContext === "sideboard"
              && this.timerTargetMatchId === matchId
            ) {
              this.clearActiveTimer();
            }
          },
          (error: unknown) => {
            this.reportDetachedMutationFailure("sideboard timer expiry", error);
          },
        ).finally(() => {
          if (this.bo3TimerSweepGeneration === generation) {
            this.bo3TimerSweepGeneration = null;
          }
        });
      }
    }, 1_000);
  }

  private startPlayDrawTimer(matchId: string, durationOverride?: number): void {
    this.clearActiveTimer();
    this.timerContext = "playdraw";
    const duration = durationOverride ?? 10_000;
    this.timerTargetMatchId = matchId;
    this.timerRemainingMs = duration;
    this.timerEndAt = Date.now() + duration;
    if (!this.canArmTimers()) return;
    const generation = this.timerGeneration;
    const armedGameNumber = this.bo3State.get(matchId)?.gameNumber;
    this.timerInterval = setInterval(() => {
      if (
        generation !== this.timerGeneration
        || this.timerContext !== "playdraw"
        || this.timerTargetMatchId !== matchId
        || !this.timerCallbackMayRun()
      ) {
        return;
      }
      this.timerRemainingMs = Math.max(0, this.timerEndAt - Date.now());
      this.broadcastToGuests({ type: "draft_timer_sync", remainingMs: this.timerRemainingMs });
      if (this.timerRemainingMs <= 0) {
        if (this.bo3TimerSweepGeneration === generation) return;
        this.bo3TimerSweepGeneration = generation;
        const expiryStorage = this.storage;
        const expiryEpoch = this.engineEpoch;
        void this.enqueueAuthoritativeMutation(async () => {
          if (
            !this.canArmTimers()
            || !sameStorageBinding(this.storage, expiryStorage)
            || this.engineEpoch !== expiryEpoch
            || this.timerGeneration !== generation
            || this.timerContext !== "playdraw"
            || this.timerTargetMatchId !== matchId
            || this.bo3State.get(matchId)?.gameNumber !== armedGameNumber
          ) {
            return;
          }
          await this.autoChoosePlayDraw(matchId);
        }).then(
          () => {
            if (
              this.timerGeneration === generation
              && this.timerContext === "playdraw"
              && this.timerTargetMatchId === matchId
            ) {
              this.clearActiveTimer();
            }
          },
          (error: unknown) => {
            this.reportDetachedMutationFailure("play-draw timer expiry", error);
          },
        ).finally(() => {
          if (this.bo3TimerSweepGeneration === generation) {
            this.bo3TimerSweepGeneration = null;
          }
        });
      }
    }, 1_000);
  }

  private async autoPickAllPending(): Promise<void> {
    // THE DISPATCH SITS ABOVE the `current_pack` loop below, which is this
    // function's own dominating conjunct: a shared-stack session leaves
    // `current_pack` null for EVERY seat, so an arm placed below it would be
    // dead code and the sweep would silently do nothing. Exactly the placement
    // and exactly the reason `server-core`'s `pick_random_for_seat` states for
    // its own `SharedStackPiles` arm; this path is the P2P half of the same
    // answer, which previously existed only server-side.
    if (this.procedure !== null && isSharedStackDistribution(this.procedure.distribution)) {
      await this.autoDecideSharedStackTurn();
      return;
    }

    // For each seat that still has a current_pack (hasn't picked), auto-pick
    // a random card (D-02). Skip seats already in `picksThisRound` — they've
    // already submitted this round and the engine would reject the duplicate
    // with `SeatAlreadyPickedThisRound`, swallowing the error and stranding
    // the timer at zero.
    //
    // Pass `resolveBots: false` to `handlePick` so the per-pick bot-pick
    // resolution and view broadcast are suppressed during the sweep. Otherwise
    // an N-seat sweep produces N redundant broadcasts (and N redundant bot
    // resolution sweeps). After the loop we resolve bots once and broadcast
    // once — except when the round naturally completed inside the last
    // `handlePick` (a terminal step), which already broadcast.
    await this.seedPickStep();
    const sweepStep = this.pickStep;
    let anyPicked = false;
    for (let seat = 0; seat < this.activePodSize; seat++) {
      if (this.pickStep?.key !== sweepStep?.key) break;
      if (this.picksThisRound.has(seat)) continue;
      try {
        const view = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(seat));
        const presentation = draftViewPresentation(view);
        if (presentation.podPhase === "drafting" && !presentation.isReadOnly
          && view.current_pack && view.current_pack.length > 0) {
          // CR 903.13b: the sweep owes one whole pick step, not one card.
          await this.handlePick(
            seat,
            randomDistinctCards(view.current_pack, view.required_pick_count),
            false,
          );
          anyPicked = true;
        }
      } catch (err) {
        if (this.resultState.kind !== "clean") throw err;
        console.error(`[P2PDraftHost] auto-pick failed for seat ${seat}:`, err);
      }
    }
    if (anyPicked || this.picksThisRound.size > 0) {
      await this.resolveBotPicks({ emit: true, persist: true });
      const hadPicks = this.picksThisRound.size > 0;
      const finished = hadPicks && (await this.finishPickRoundIfReady());
      const stepAdvanced = this.pickStep?.key !== sweepStep?.key && this.pickStep?.drafting === true;
      if (!finished && (hadPicks || stepAdvanced)) {
        await this.broadcastViews();
      }
    }
  }

  /**
   * Drive the ACTIVE shared-stack seat's turn with the move the engine itself
   * calls always-legal, when the pick clock expires on it.
   *
   * A FORCED DECISION IS NOT AN AI OPPONENT. Nothing here evaluates a pile or
   * prefers an outcome: it reads the engine's published `legality` vector and
   * takes the first entry the engine marked legal. That vector is built from
   * `SharedStackPileDecision::ALL` in declaration order and answered by
   * `shared_stack::refusal_for` — the SAME authority, in the SAME order, that
   * `shared_stack::forced_decision` folds — so this reproduces the engine's
   * forced move by reading it rather than by re-deriving it. It is the
   * shared-stack counterpart of the random pick the pick-and-pass sweep submits
   * for a timed-out seat, and it mirrors `pick_random_for_seat`'s arm.
   *
   * It stays the forced move even now that a Winston BOT exists. The seat this
   * drives is a HUMAN one that ran out of clock; playing it well on its
   * occupant's behalf is a policy decision nobody has made, and the engine's
   * always-legal move is the one that decides nothing. `resolveBotPicks` is
   * where a seat the engine itself marks `is_bot` gets the evaluated turn.
   *
   * Seat 0's view suffices for every field read here: `active_seat`,
   * `active_pile` and `legality` are all published identically to every viewer
   * (`legality` is asked for the active seat by construction, and the cursor is
   * public). Only `revealed` is viewer-scoped, and nothing here reads it —
   * which is the point, since reading the faces is what would make this an AI.
   *
   * `undefined` from the `find` is left as a no-op rather than a thrown error:
   * the engine's own invariant is that some decision is always legal for the
   * active seat while drafting, so an empty result means the session is no
   * longer in that state and forcing anything would be the wrong answer.
   */
  private async autoDecideSharedStackTurn(): Promise<void> {
    if (this.pendingSharedStackPostSave) {
      await this.finishSharedStackDecision();
      return;
    }
    try {
      const hostView = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
      if (hostView.status !== "Drafting") return;
      const stack = hostView.shared_stack;
      if (!stack) return;
      // THE ENGINE CHOOSES; THIS ASKS. A timeout is a host concern, so the host
      // may request a forced resolution -- but which move that is, is a rules
      // outcome. This used to be `legality.find(entry => entry.refusal === null)`
      // here, the same algorithm `shared_stack::forced_decision` runs but folded
      // over a different ordering source: the engine folds
      // `SharedStackPileDecision::ALL` in declaration order, this folded
      // whatever order the view happened to serialize. They agreed by
      // coincidence, and a reordering of either would have silently changed
      // which move a timed-out seat makes.
      const forced = await this.adapter.sharedStackForcedDecision(stack.active_seat);
      if (forced === null) return;
      // Goes through the ordinary decision path, so the timeout-driven turn is
      // persisted, acknowledged, broadcast and RE-ARMED by exactly the code a
      // player-driven one is. A second, quieter path here is how the two would
      // drift.
      await this.handleSharedStackDecision(stack.active_seat, stack.active_pile, forced);
    } catch (err) {
      if (this.resultState.kind !== "clean") throw err;
      console.error("[P2PDraftHost] shared-stack forced decision failed:", err);
    }
  }

  /**
   * Resolve every bot seat's outstanding obligation, whatever shape the
   * procedure gives it.
   *
   * The shared-stack arm sits ABOVE the `current_pack` loop below, which is
   * that loop's own dominating conjunct: a shared-stack session leaves
   * `current_pack` null for EVERY seat, so an arm placed below it would be dead
   * code and a Winston bot would simply never move. Exactly the placement and
   * exactly the reason `autoPickAllPending` states for its own dispatch, and
   * the reason `server-core`'s `pick_random_for_seat` states for its.
   *
   * Dispatched on the DISTRIBUTION, never on `kind` and never on a
   * `human_seats` scalar — the two are different questions and only the first
   * one tracks the turn structure this method has to service.
   */
  private async resolveBotPicks(options: PickOptions = { emit: true, persist: true }): Promise<void> {
    const hostView = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
    const presentation = draftViewPresentation(hostView);
    if (presentation.podPhase !== "drafting" || presentation.isReadOnly) {
      this.pendingBotTurnsPostSave = null;
      return;
    }

    if (this.procedure !== null && isSharedStackDistribution(this.procedure.distribution)) {
      await this.resolveSharedStackBotTurns(hostView, options);
      this.pendingBotTurnsPostSave = null;
      return;
    }

    for (const seat of hostView.seats) {
      // A bot whose engine count shows no pack owes no pick this step; the
      // engine refuses a re-pick.
      if (!seat.is_bot || seat.active_pack_count === 0) continue;
      const view = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(seat.seat_index));
      const pack = view.current_pack;
      if (!pack || pack.length === 0) continue;

      // CR 903.13b: a bot owes one whole pick step, not one card. The count is
      // the engine's; a one-id pick into a Commander pod is refused by
      // `apply_pick_inner` with `WrongPickCardCount`, and `resolveBotPicks` has
      // no try/catch, so it would strand the round.
      await this.applyPick(
        seat.seat_index,
        randomDistinctCards(pack, view.required_pick_count),
        { acknowledge: false, emit: options.emit, persist: options.persist, resolveBots: false },
      );
    }
    // A drive that finished owes nothing more; one a failed save stopped is
    // still owed.
    this.pendingBotTurnsPostSave = null;
  }

  /**
   * Hand every consecutive bot-owned shared-stack turn to the engine.
   *
   * NOTHING here decides a Winston turn. The pile, the take-or-decline and the
   * loop that spans consecutive bot seats are all
   * `resolve_shared_stack_bot_turns`'s, whose bound and termination proof are
   * compiled and unit-tested in `draft-wasm`; this method forwards the call and
   * owns only the persistence fence. A second, client-side notion of what a bot
   * should do is exactly how the two would drift.
   *
   * The `is_bot` pre-check is the engine's own published seat flag — the SAME
   * field the pick-and-pass loop reads — and it is an economy, not a legality
   * test: the export already returns an empty list when the active seat is
   * human. It keeps a human-vs-human Winston pod, which is the common shape,
   * from making an engine round-trip on every single decision.
   *
   * Only the LENGTH of the returned deltas is read, and only to decide whether
   * a fence is owed: an empty list means the engine moved nothing, so there is
   * no new reducer result to make durable. Views are broadcast by the caller,
   * which is where the shared-stack path's one broadcast already lives.
   */
  private async resolveSharedStackBotTurns(
    hostView: DraftPlayerView,
    options: PickOptions,
  ): Promise<void> {
    if (!hostView.seats.some((seat) => seat.is_bot)) return;
    if (options.persist) {
      const predecessor = this.beforeIndependentReducer();
      if (predecessor) await predecessor;
    }
    let deltas: unknown[];
    try {
      deltas = await this.adapter.resolveSharedStackBotTurns();
    } catch (err) {
      // THE LOOP CAN FAIL AFTER APPLYING DECISIONS. `drive_shared_stack_bot_turns`
      // mutates the session in place and returns `Err` from wherever it got to,
      // so a failure on the third bot turn leaves the first two applied in the
      // reducer. Persist those applied decisions before surfacing the error.
      this.ownedReducerCount++;
      this.markResultDirty();
      if (options.persist) {
        await this.persistSessionStrict();
      }
      throw err;
    }
    if (deltas.length === 0) return;
    this.ownedReducerCount++;
    this.markResultDirty();
    if (options.persist) {
      await this.persistSessionStrict();
    }
  }

  private isBotSeat(seat: number): boolean {
    return this.seatNames.get(seat) === undefined && !this.guestSessions.has(seat);
  }

  private botNameForSeat(seat: number, seed: number): string {
    return assignAvatarForSeat(this.podSize, seat, seed)?.name ?? `Seat ${seat + 1}`;
  }

  // ── Match coordination ────────────────────────────────────────────────

  /**
   * Generate the next round's pairings and dispatch match start messages.
   * The engine decides which round that is; we read it back off the view.
   * Called after all decks are submitted or after round advancement.
   */
  async generatePairings(): Promise<void> {
    return this.enqueueAuthoritativeMutation(() => this.generatePairingsInner());
  }

  private async generatePairingsInner(): Promise<void> {
    try {
      const view = await this.awaitEngineMutation(() => this.adapter.generatePairings());
      await this.persistSessionStrict();
      await this.launchRoundPairings(view);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      console.error(`[P2PDraftHost] generatePairings failed:`, message);
      this.emit({ type: "error", message: `Failed to generate pairings: ${message}` });
    }
  }

  /**
   * The open pairings of the current round no launch was dispatched for: a
   * bot pair with no remembered launch (one launched to humans and replaced
   * since is theirs, not the bots'), or a pairing with a human seat that has no
   * remembered launch. A remembered launch is delivered or owed by the ledger.
   */
  private undispatchedPairings(view: DraftPlayerView): PairingView[] {
    return view.pairings.filter((pairing) => {
      if (!isOpenPairing(view, pairing)) return false;
      const launches = this.matchLaunches.get(pairing.match_id);
      return [pairing.seat_a, pairing.seat_b].some((seat) =>
        !this.isBotSeatFromView(view, seat) && !launches?.has(seat))
        || (launches === undefined
          && [pairing.seat_a, pairing.seat_b].every((seat) => this.isBotSeatFromView(view, seat)));
    });
  }

  /** Dispatches every undispatched pairing of the view's round, then fences and publishes. */
  private async launchRoundPairings(view: DraftPlayerView): Promise<void> {
    // The engine owns the round. Read it back; never compute it here.
    const round = view.current_round;
    for (const pairing of this.undispatchedPairings(view)) {
      if (
        this.isBotSeatFromView(view, pairing.seat_a) &&
        this.isBotSeatFromView(view, pairing.seat_b)
      ) {
        await this.dispatchMatchLaunch(pairing, view);
      }
    }

    const postBotView = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
    for (const pairing of this.undispatchedPairings(postBotView)) {
      if (pairing.round !== round) continue;
      if (
        this.isBotSeatFromView(postBotView, pairing.seat_a) &&
        this.isBotSeatFromView(postBotView, pairing.seat_b)
      ) {
        continue;
      }

      await this.dispatchMatchLaunch(pairing, postBotView);
    }

    const latestView = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));

    // Launch records may have changed while dispatching. Fence that final
    // snapshot before either broadcasts or the host UI observe it.
    await this.persistSessionStrict();
    await this.broadcastViews();
    this.emit({ type: "pairingsGenerated", round, pairings: latestView.pairings });
    this.emit({ type: "viewUpdated", view: latestView });
  }

  private matchBindingFor(pairing: PairingView, matchAuthoritySeat: number): DraftMatchBinding {
    const existing = this.matchBindings.get(pairing.match_id);
    if (existing && existing.round === pairing.round) return existing;

    const binding: DraftMatchBinding = {
      podId: this.draftCode,
      matchId: pairing.match_id,
      round: pairing.round,
      sessionKey: crypto.randomUUID(),
      lease: crypto.randomUUID(),
      nonce: crypto.randomUUID(),
      revision: 0,
      matchAuthoritySeat,
    };
    this.matchBindings.set(pairing.match_id, binding);
    return binding;
  }

  private async acceptMatchSettlement(
    submittingSeat: number,
    settlement: DraftMatchSettlement,
  ): Promise<void> {
    const binding = this.matchBindings.get(settlement.binding.matchId);
    if (!binding || !this.sameBinding(binding, settlement.binding)) {
      this.guestSessions.get(submittingSeat)?.send({ type: "draft_error", reason: "Invalid match binding" });
      return;
    }
    const view = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
    const pairing = view.pairings.find(
      (candidate) => candidate.match_id === binding.matchId && candidate.round === binding.round,
    );
    if (
      !pairing ||
      view.current_round !== binding.round ||
      submittingSeat !== binding.matchAuthoritySeat ||
      (settlement.winnerSeat !== null &&
        settlement.winnerSeat !== pairing.seat_a &&
        settlement.winnerSeat !== pairing.seat_b)
    ) {
      this.guestSessions.get(submittingSeat)?.send({ type: "draft_error", reason: "Unauthorized match settlement" });
      return;
    }

    const receipt = this.settlementReceipts.get(binding.matchId);
    if (receipt) {
      if (receipt.receiptId === settlement.receiptId) {
        void this.sendSettlementAck(submittingSeat, binding.matchId, receipt);
      } else {
        this.sendToSeat(submittingSeat, {
          type: "draft_error",
          reason: "Match already settled",
        });
      }
      return;
    }

    // A retry whose result is already committed (the reducer ran but no
    // receipt was recorded, because the save after it failed) settles from
    // the committed state, as a restored outbox does.
    const recorded = this.settlementOutbox.get(settlement.receiptId);
    const committed = recorded !== undefined
      && this.sameBinding(recorded.binding, settlement.binding)
      && recorded.winnerSeat === settlement.winnerSeat
      && !isOpenPairing(view, pairing);
    if (!committed) {
      // Persist the intent before invoking the draft reducer. A recovered pod
      // can retry this record without applying a second result.
      this.settlementOutbox.set(settlement.receiptId, settlement);
      await this.persistSessionStrict();
      await this.reportMatchResult(binding.matchId, settlement.winnerSeat);
    }
    const accepted = { receiptId: settlement.receiptId, revision: binding.revision };
    this.settlementReceipts.set(binding.matchId, accepted);
    this.settlementOutbox.delete(settlement.receiptId);
    await this.persistSessionStrict();
    void this.sendSettlementAck(submittingSeat, binding.matchId, accepted);
  }

  private sameBinding(left: DraftMatchBinding, right: DraftMatchBinding): boolean {
    return left.podId === right.podId
      && left.matchId === right.matchId
      && left.round === right.round
      && left.sessionKey === right.sessionKey
      && left.lease === right.lease
      && left.nonce === right.nonce
      && left.revision === right.revision
      && left.matchAuthoritySeat === right.matchAuthoritySeat;
  }

  private async sendSettlementAck(
    seat: number,
    matchId: string,
    receipt: { receiptId: string; revision: number },
  ): Promise<void> {
    const message: DraftP2PMessage = {
      type: "draft_match_settlement_ack",
      matchId,
      receiptId: receipt.receiptId,
      revision: receipt.revision,
    };
    if (seat === 0) return;
    try {
      await this.guestSessions.get(seat)?.send(message);
    } catch (error) {
      // The receipt is already durable; an exact retry can acknowledge it
      // without applying the result to the reducer again.
      console.warn("[P2PDraftHost] settlement acknowledgement failed:", error);
    }
  }

  /**
   * Provisional deck-preparation split from the captured view. Bot kind binds
   * deck provenance; connectivity does not bind the eventual recipient set.
   * `sendCommanderLaunches` finalizes that set against current transports.
   * `is_bot` is load-bearing: the engine reports `connected: true` unconditionally
   * for bot seats (`draft-core/src/view.rs`, `DraftSeat::Bot => true`), so a
   * `connected`-only test would prepare bots as live humans.
   */
  private commanderSeatPlan(view: DraftPlayerView): {
    liveHumanSeats: number[];
    engineSeats: number[];
  } {
    const liveHumanSeats: number[] = [];
    const engineSeats: number[] = [];
    for (const seat of view.seats) {
      const live = !this.isBotSeatFromView(view, seat.seat_index) && seat.connected;
      (live ? liveHumanSeats : engineSeats).push(seat.seat_index);
    }
    return { liveHumanSeats, engineSeats };
  }

  /**
   * CR 903.13a: every deck a completed Commander pod's launch needs. PURE —
   * this sends nothing; `sendCommanderLaunches` does that from the result.
   *
   * The split exists so a caller can bring the game up (AI seat mutations and
   * all) BEFORE any guest is invited into it: a guest that joins early takes
   * the first waiting seat and the mutation then kicks it.
   *
   * `view` binds seat identities and deck provenance for this attempt. Its
   * connectivity can lag transport callbacks or change during these awaits;
   * `sendCommanderLaunches` reclassifies participation using both deck arrays.
   *
   * Modelled on `dispatchMatchLaunch`: `exportDraftSession()` is called EXACTLY
   * ONCE and threaded through, so every deck is synthesized exactly once. That
   * invariant is why `liveSeatDecks` carries EVERY live seat's deck rather than
   * just the engine-piloted ones — a sender holding only `hostDeck` would have
   * to export the session a second time to resolve its other recipients.
   *
   * `localSeat` is a parameter, never a hardcoded 0, and its entry in
   * `liveSeatDecks` is the SAME OBJECT as `hostDeck`.
   *
   * Throws when `localSeat` has no submitted deck — the existing
   * `submittedDeckForSeat` throw, not a new error path.
   */
  async commanderSeatDecks(view: DraftPlayerView, localSeat: number): Promise<CommanderSeatDecks> {
    return this.readInstalled(async () => {
      const binding = this.assertCleanDurableState();
      const { liveHumanSeats, engineSeats } = this.commanderSeatPlan(view);
      const session = await this.exportDraftSession();
      this.assertCleanDurableState(binding);

      // FIRST, before any other seat's deck: the local seat's missing-deck throw
      // is the one that must surface, whatever the rest of the pod looks like.
      const hostDeck = this.submittedDeckForSeat(session, localSeat);

      const engineSeatDecks: Array<{ seat: number; deck: DraftDeckPayload }> = [];
      for (const seat of engineSeats) {
        const deck = this.isBotSeatFromView(view, seat)
          ? await this.botDeckForSeat(session, seat)
          : this.submittedDeckForSeat(session, seat);
        this.assertCleanDurableState(binding);
        engineSeatDecks.push({ seat, deck });
      }

      const liveSeatDecks = liveHumanSeats.map((seat) => ({
        seat,
        // `localSeat`'s deck is REUSED, never re-synthesized.
        deck: seat === localSeat ? hostDeck : this.submittedDeckForSeat(session, seat),
      }));

      this.assertCleanDurableState(binding);
      return { hostDeck, liveSeatDecks, engineSeatDecks };
    });
  }

  /**
   * CR 903.13a: finalize transport participation using the prepared decks, then invite.
   * Every engine seat is installed BEFORE any invitation: a guest invited early
   * takes the first waiting game seat, and a later `SetKind` on that index kicks it.
   * Engine assignments are latched for this attempt, including reconnects
   * during installation. Each missing candidate is removed once, so rescans
   * after assignment awaits are bounded by the pod size.
   *
   * Capture current endpoints and enqueue all remote invitations in one turn.
   * Drops after dispatch are ordinary post-invitation failures; rejected sends
   * fail the attempt rather than silently leaving a WaitingHuman hole.
   * A guest whose connection has closed but whose disconnect `DraftPeerSession`
   * has not yet reported is still deliverable here; its rejected send fails the
   * whole attempt (the host cancels and relaunches) instead of installing an
   * engine pilot.
   */
  async sendCommanderLaunches(
    view: DraftPlayerView,
    gameId: string,
    roomCode: string,
    decks: CommanderSeatDecks,
    installEngineSeat: (seat: number, deck: DraftDeckPayload) => Promise<void>,
    signal: AbortSignal,
  ): Promise<void> {
    const binding = this.assertCleanDurableState();
    signal.throwIfAborted();
    const candidates = new Map<number, DraftDeckPayload>();
    let engineSeats: Array<{ seat: number; deck: DraftDeckPayload }> = [];
    for (const entry of [...decks.liveSeatDecks, ...decks.engineSeatDecks]) {
      // The host is always pod seat 0 and occupies game seat 0 itself: it is
      // never installed as an engine seat nor sent over the wire. Its launch is
      // the local emit below (`sendToSeat`'s seat-0 arm), which is the ONLY path
      // by which the host learns of its own launch. Seat 0 is always live: the
      // engine's `apply_set_seat_connected` rejects bot seats and every
      // client-side `setSeatConnected(x, false)` site is guest-keyed.
      if (entry.seat === 0) continue;
      if (this.isBotSeatFromView(view, entry.seat) || !this.deliverableSession(entry.seat)) {
        engineSeats.push(entry);
      } else {
        candidates.set(entry.seat, entry.deck);
      }
    }

    const endpoints: Array<{ deck: DraftDeckPayload; session: DraftPeerSession }> = [];
    for (;;) {
      for (const { seat, deck } of engineSeats) {
        await installEngineSeat(seat, deck);
        this.assertCleanDurableState(binding);
        signal.throwIfAborted();
      }
      engineSeats = [];
      endpoints.length = 0;
      for (const [seat, deck] of candidates) {
        const session = this.deliverableSession(seat);
        if (!session) {
          candidates.delete(seat);
          engineSeats.push({ seat, deck });
        } else {
          endpoints.push({ deck, session });
        }
      }
      if (engineSeats.length === 0) break;
    }

    this.assertCleanDurableState(binding);
    signal.throwIfAborted();
    const launchFor = (deck: DraftDeckPayload): SeatMessage => ({
      type: "draft_commander_launch",
      launch: {
        gameId,
        roomCode,
        localDeck: deck,
        playerCount: view.seats.length,
        // CR 903.13f(3): carry the host's own value through. The view's field
        // is optional while the wire's is required-nullable, so `?? null` is
        // the required narrowing — NOT `?? []`, which would assert "the draft
        // contained zero sets" where the host already knows the answer.
        draftSetCodes: view.draft_set_codes ?? null,
      },
    });
    const sends = endpoints.map(({ deck, session }) => session.send(launchFor(deck)));
    const hostDeck =
      decks.liveSeatDecks.find(({ seat }) => seat === 0)?.deck ??
      decks.engineSeatDecks.find(({ seat }) => seat === 0)?.deck;
    if (!hostDeck) throw new Error("Seat 0 has no prepared Commander deck");
    this.sendToSeat(0, launchFor(hostDeck));
    const results = await Promise.allSettled(sends);
    signal.throwIfAborted();
    for (const result of results) {
      if (result.status === "rejected") throw result.reason;
    }
  }

  /**
   * RESTORED (it was removed when `commanderSeatDecks` landed, which stranded
   * 7- and 8-seat pods with no playable outcome at all). The two are NOT
   * redundant: this one assembles ONE local game's payload in game-player
   * order, `commanderSeatDecks` assembles per-seat decks for a P2P launch.
   * Above the transport's seat ceiling only this one applies.
   *
   * The N-seat deck payload for a completed Commander pod (CR 903.13a: "a draft
   * ... followed by a multiplayer game").
   *
   * A different SHAPE from `dispatchMatchLaunch`'s pairwise assembly — N seats
   * in game-player order rather than two — and it is the only place the
   * seat -> game-player mapping is defined. It lives here rather than in the
   * store because the three per-seat primitives it composes and
   * `exportDraftSession` are all private on this class, and because a
   * game-shaped ordering rule does not belong in the display layer.
   *
   * The local seat becomes game player 0; the remaining seats, in ascending
   * seat order, become game player 1 (`opponent`) and then 2..N-1 (`ai_decks`).
   * Throws when the local seat has no submitted deck — the existing
   * `submittedDeckForSeat` throw, not a new error path.
   */
  async podCommanderDeckPayload(
    view: DraftPlayerView,
    localSeat: number,
  ): Promise<DraftMatchDeckPayload> {
    return this.readInstalled(async () => {
      const binding = this.assertCleanDurableState();
      const session = await this.exportDraftSession();
      this.assertCleanDurableState(binding);
      const deckForSeat = async (seat: number): Promise<DraftDeckPayload> => {
        const deck = this.isBotSeatFromView(view, seat)
          ? await this.botDeckForSeat(session, seat)
          : this.submittedDeckForSeat(session, seat);
        this.assertCleanDurableState(binding);
        return deck;
      };

      const player = await deckForSeat(localSeat);
      const others = view.seats
        .map((s) => s.seat_index)
        .filter((seat) => seat !== localSeat)
        .sort((a, b) => a - b);

      const decks: DraftDeckPayload[] = [];
      for (const seat of others) {
        decks.push(await deckForSeat(seat));
      }

      const [opponent, ...aiDecks] = decks;
      const boosterPackPool = await this.adapter.boosterPackPoolForGame();
      this.assertCleanDurableState(binding);
      return {
        player,
        opponent,
        ai_decks: aiDecks,
        draft_set_codes: view.draft_set_codes,
        booster_pack_pool: boosterPackPool,
      };
    });
  }

  /** Host-only cube source for a launch assembled outside this coordinator. */
  async boosterPackPoolForGame(): Promise<string[] | null> {
    return this.readInstalled(() => this.adapter.boosterPackPoolForGame());
  }

  /**
   * The booster source for a pairwise launch whose engine runs on
   * `authoritySeat`. The original Cube multiset is private to this device: the
   * host is always pod seat 0, and only its own draft session holds the source.
   * Any other authority is a guest's device, which must never learn the undealt
   * entries or their duplicate counts, so its launch names no source at all.
   * That engine then opens ordinary set boosters, exactly as every draft game
   * did before Cube sources existed; opening from the Cube there would need a
   * host-side pack request the match authority can call without holding the pool.
   */
  private async boosterPackPoolForMatchAuthority(authoritySeat: number): Promise<string[] | null> {
    return authoritySeat === 0 ? this.adapter.boosterPackPoolForGame() : null;
  }

  private async dispatchMatchLaunch(
    pairing: PairingView,
    view: DraftPlayerView,
    replaySeat?: number,
  ): Promise<void> {
    const seatA = pairing.seat_a;
    const seatB = pairing.seat_b;
    const seatAIsBot = this.isBotSeatFromView(view, seatA);
    const seatBIsBot = this.isBotSeatFromView(view, seatB);
    if (seatAIsBot && seatBIsBot) {
      await this.reportMatchResult(pairing.match_id, Math.min(seatA, seatB));
      return;
    }

    const ordinary = usesExactP2PDraftDecks(view, this.kind);
    if (seatAIsBot || seatBIsBot) {
      const humanSeat = seatAIsBot ? seatB : seatA;
      const frozen = this.matchLaunches.get(pairing.match_id)?.get(humanSeat);
      if (ordinary && frozen?.type === "Bot") {
        const botMessage: SeatMessage = { type: "draft_match_start", launch: frozen };
        this.recordSeatMessage(humanSeat, botMessage);
        await this.persistSessionStrict();
        this.sendToSeat(humanSeat, botMessage);
        return;
      }
      const session = await this.exportDraftSession();
      const binding = this.matchBindingFor(pairing, humanSeat);
      const botSeat = seatAIsBot ? seatA : seatB;
      const botName = seatAIsBot ? pairing.name_a : pairing.name_b;
      const route = ordinary ? "OrdinaryLimited" : undefined;
      const humanDeck = this.submittedDeckForSeat(session, humanSeat, route);
      const botDeck = await this.botDeckForSeat(session, botSeat, route);
      const deckPayload: DraftMatchDeckPayload = {
        player: humanDeck,
        opponent: botDeck,
        ai_decks: [],
        booster_pack_pool: await this.boosterPackPoolForMatchAuthority(humanSeat),
      };

      await this.sendMatchLaunch(humanSeat, {
          type: "Bot",
          matchId: pairing.match_id,
          round: pairing.round,
          localSeat: humanSeat,
          botSeat,
          botName,
          deckPayload,
          matchConfig: matchConfigForView(view),
          binding,
      });
      return;
    }

    const matchHostSeat = Math.min(seatA, seatB);
    const binding = this.matchBindingFor(pairing, matchHostSeat);
    const guestSeat = matchHostSeat === seatA ? seatB : seatA;
    const matchRoomCode = `${this.draftCode ?? "draft"}-${pairing.match_id}`;
    const frozen = this.matchLaunches.get(pairing.match_id);
    const frozenHost = frozen?.get(matchHostSeat);
    const frozenGuest = frozen?.get(guestSeat);
    if (frozenHost?.type === "HumanHost" && frozenGuest?.type === "HumanGuest") {
      // A retry may be replaying a pair whose first durable write failed.
      const hostMessage: SeatMessage = { type: "draft_match_start", launch: frozenHost };
      const guestMessage: SeatMessage = { type: "draft_match_start", launch: frozenGuest };
      const sendsHost = replaySeat === undefined || replaySeat === matchHostSeat;
      const sendsGuest = replaySeat === undefined || replaySeat === guestSeat;
      if (sendsHost) this.recordSeatMessage(matchHostSeat, hostMessage);
      if (sendsGuest) this.recordSeatMessage(guestSeat, guestMessage);
      await this.persistSessionStrict();
      if (sendsHost) this.sendToSeat(matchHostSeat, hostMessage);
      if (sendsGuest) this.sendToSeat(guestSeat, guestMessage);
      return;
    }

    const route = ordinary && frozenHost === undefined && frozenGuest === undefined
      ? "OrdinaryLimited" : undefined;
    const session = await this.exportDraftSession();
    const hostDeck = frozenHost?.type === "HumanHost"
      ? frozenHost.deckPayload.player : this.submittedDeckForSeat(session, matchHostSeat, route);
    const guestDeck = frozenHost?.type === "HumanHost"
      ? frozenHost.deckPayload.opponent : frozenGuest?.type === "HumanGuest"
        ? frozenGuest.localDeck : this.submittedDeckForSeat(session, guestSeat, route);
    const hostOpponentName = matchHostSeat === seatA ? pairing.name_b : pairing.name_a;
    const guestOpponentName = matchHostSeat === seatA ? pairing.name_a : pairing.name_b;
    const deckPayload: DraftMatchDeckPayload = {
      player: hostDeck,
      opponent: guestDeck,
      ai_decks: [],
      booster_pack_pool: await this.boosterPackPoolForMatchAuthority(matchHostSeat),
    };

    const hostLaunch: DraftMatchLaunch = {
      type: "HumanHost",
      matchId: pairing.match_id,
      matchRoomCode,
      round: pairing.round,
      localSeat: matchHostSeat,
      opponentSeat: guestSeat,
      opponentName: hostOpponentName,
      matchHostPeerId: matchRoomCode,
      deckPayload,
      matchConfig: matchConfigForView(view),
      binding,
    };
    const guestLaunch: DraftMatchLaunch = {
      type: "HumanGuest",
      matchId: pairing.match_id,
      matchRoomCode,
      round: pairing.round,
      localSeat: guestSeat,
      opponentSeat: matchHostSeat,
      opponentName: guestOpponentName,
      matchHostPeerId: matchRoomCode,
      localDeck: guestDeck,
      matchConfig: matchConfigForView(view),
      binding,
    };
    if (!route) {
      // A remembered launch is delivered or owed already; only its own
      // reconnecting seat is sent it again.
      if (frozenHost === undefined || replaySeat === matchHostSeat) {
        await this.sendMatchLaunch(matchHostSeat, frozenHost ?? hostLaunch);
      }
      if (frozenGuest === undefined || replaySeat === guestSeat) {
        await this.sendMatchLaunch(guestSeat, frozenGuest ?? guestLaunch);
      }
      return;
    }

    const roomBinding: DraftRoomBinding = {
      route,
      roomCode: matchRoomCode,
      lifetime: crypto.randomUUID(),
      hostEndpoint: { roomId: `draft-endpoint-${crypto.randomUUID()}`, proofKey: crypto.randomUUID() },
      match: binding,
      minimumDeckSize: view.min_deck_size,
      gameToPod: [matchHostSeat, guestSeat],
      podToGame: { [matchHostSeat]: 0, [guestSeat]: 1 },
    };
    const credential = crypto.randomUUID();
    hostLaunch.roomAdmission = {
      binding: roomBinding,
      guestVerifier: await draftRoomCredentialVerifier(roomBinding, credential),
      registrations: [hostDeck.acceptedRegistration ?? null, guestDeck.acceptedRegistration ?? null],
    };
    guestLaunch.roomAdmission = { binding: roomBinding, credential };

    this.rememberMatchLaunch(matchHostSeat, hostLaunch);
    this.rememberMatchLaunch(guestSeat, guestLaunch);
    const hostMessage: SeatMessage = { type: "draft_match_start", launch: hostLaunch };
    const guestMessage: SeatMessage = { type: "draft_match_start", launch: guestLaunch };
    this.recordSeatMessage(matchHostSeat, hostMessage);
    this.recordSeatMessage(guestSeat, guestMessage);
    await this.persistSessionStrict();
    this.sendToSeat(matchHostSeat, hostMessage);
    this.sendToSeat(guestSeat, guestMessage);
  }

  private async sendMatchLaunch(seat: number, launch: DraftMatchLaunch): Promise<void> {
    this.rememberMatchLaunch(seat, launch);
    const message: SeatMessage = { type: "draft_match_start", launch };
    this.recordSeatMessage(seat, message);
    await this.persistSessionStrict();
    this.sendToSeat(seat, message);
  }

  private rememberMatchLaunch(seat: number, launch: DraftMatchLaunch): void {
    this.rememberMatchDecks(launch);
    let launches = this.matchLaunches.get(launch.matchId);
    if (!launches) {
      launches = new Map();
      this.matchLaunches.set(launch.matchId, launches);
    }
    launches.set(seat, launch);
    let digests = this.launchDigests.get(launch.matchId);
    if (!digests) {
      digests = new Map();
      this.launchDigests.set(launch.matchId, digests);
    }
    digests.set(seat, draftIntergameDigest(launch));
  }

  private rememberMatchDecks(launch: DraftMatchLaunch): void {
    let decks = this.matchDecks.get(launch.matchId);
    if (!decks) {
      decks = new Map();
      this.matchDecks.set(launch.matchId, decks);
    }
    switch (launch.type) {
      case "HumanHost":
        decks.set(launch.localSeat, launch.deckPayload.player);
        decks.set(launch.opponentSeat, launch.deckPayload.opponent);
        break;
      case "HumanGuest":
        decks.set(launch.localSeat, launch.localDeck);
        break;
      case "Bot":
        decks.set(launch.localSeat, launch.deckPayload.player);
        decks.set(launch.botSeat, launch.deckPayload.opponent);
        break;
    }
  }

  private async dispatchMatchLaunchesForSeat(view: DraftPlayerView, seat: number): Promise<void> {
    for (const pairing of view.pairings) {
      if (!isOpenPairing(view, pairing)) continue;
      if (pairing.seat_a !== seat && pairing.seat_b !== seat) continue;

      await this.dispatchMatchLaunch(pairing, view, seat);
    }
  }

  /**
   * Builds and saves a returning seat's match starts before it is acknowledged,
   * so a failure refuses a reconnect the guest does not hold yet. The seat's
   * outage still stands, which is what keeps the dispatch from sending it one.
   */
  private async prepareMatchStartsForSeat(view: DraftPlayerView, seat: number): Promise<void> {
    try {
      await this.dispatchMatchLaunchesForSeat(view, seat);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      this.emit({ type: "error", message: `Failed to launch matches: ${message}` });
      throw err;
    }
  }

  /** Sends a seat the saved match starts of its open pairings; one it cannot take yet stays owed. */
  private sendPreparedMatchStarts(view: DraftPlayerView, seat: number): void {
    for (const pairing of view.pairings) {
      if (!isOpenPairing(view, pairing)) continue;
      const launch = this.matchLaunches.get(pairing.match_id)?.get(seat);
      if (launch) this.sendToSeat(seat, { type: "draft_match_start", launch });
    }
  }

  private isBotSeatFromView(view: DraftPlayerView, seat: number): boolean {
    return view.seats.find((s) => s.seat_index === seat)?.is_bot ?? this.isBotSeat(seat);
  }

  private async exportDraftSession(): Promise<ExportedDraftSession> {
    const sessionJson = await this.adapter.exportSession();
    return JSON.parse(sessionJson) as ExportedDraftSession;
  }

  private submittedDeckForSeat(
    session: ExportedDraftSession,
    seat: number,
    route?: DraftRoomBinding["route"],
  ): DraftDeckPayload {
    const submitted = Object.values(session.submitted_decks ?? {}).find(
      (deck) => deck.seat === seat,
    );
    if (!submitted) {
      throw new Error(`Seat ${seat} has no submitted deck`);
    }
    const partition = route === "OrdinaryLimited" ? submitted.accepted_copy_partition : undefined;
    const deck = deckPayload(
      submitted.main_deck,
      partition?.sideboard.map(({ name }) => name) ?? sideboardFromPool(session, seat, submitted.main_deck),
      submitted.commanders ?? [],
      submitted.companion ? [submitted.companion] : [],
    );
    if (route === "OrdinaryLimited" && (partition || submitted.printings?.length)) {
      deck.printings = ownerArtRows(submitted.printings ?? []);
    }
    if (partition) {
      deck.acceptedRegistration = acceptedRegistration(partition);
    }
    return deck;
  }

  private async botDeckForSeat(
    session: ExportedDraftSession,
    botSeat: number,
    route?: DraftRoomBinding["route"],
  ): Promise<DraftDeckPayload> {
    // A replaced human seat retains its deck registration when its pilot changes.
    if (route === "OrdinaryLimited" && Object.values(session.submitted_decks ?? {}).some(
      ({ seat }) => seat === botSeat,
    )) {
      return this.submittedDeckForSeat(session, botSeat, route);
    }
    const suggested = await this.adapter.getBotDeck(botSeat);
    const mainDeck = [
      ...suggested.main_deck,
      ...Object.entries(suggested.lands).flatMap(([name, count]) =>
        Array<string>(count).fill(name),
      ),
    ];
    if (route === "OrdinaryLimited") {
      const ids = suggested.main_copy_ids;
      if (!ids || ids.length !== suggested.main_deck.length) {
        throw new Error("Draft bot suggestion is missing its selected copies");
      }
      const partition = await this.adapter.prepareBotDeck(botSeat, mainDeck, [
        ...ids,
        ...Array<null>(mainDeck.length - ids.length).fill(null),
      ]);
      const deck = await submitDeckList(deckPayload(mainDeck, partition.sideboard.map(({ name }) => name)));
      return {
        ...deck,
        printings: ownerArtRows(deck.printings ?? []),
        acceptedRegistration: acceptedRegistration(partition),
      };
    }
    // CR 903.3: the designation is a member of `suggested.main_deck` (the
    // engine guarantees it), so carrying it here adds no name and loses none.
    return deckPayload(
      mainDeck,
      sideboardFromPool(session, botSeat, suggested.main_deck),
      suggested.commander,
    );
  }


  /**
   * Report a match result. Called when a guest sends draft_match_result.
   * T-57-06: validates matchId exists in current round pairings.
   */
  async reportMatchResult(matchId: string, winnerSeat: number | null): Promise<void> {
    try {
      if (this.resultState.kind !== "clean" || this.pendingPersistRequests > 0) {
        await this.flushPendingResult();
      }
      const view = await this.awaitEngineMutation(() => this.adapter.reportMatchResult(matchId, winnerSeat));
      const completed = view.status === "Complete";
      // Owed before the save: a failed save leaves the cleanup to the drain
      // that follows its heal, and the cleanup below discharges it.
      if (completed && this.backupEndpoint) {
        this.recordOwed({ kind: "backupCleanup", epoch: this.engineEpoch });
      }
      await this.persistSessionStrict();
      this.emit({ type: "matchResultReceived", matchId, winnerSeat });

      // Broadcast updated views with new standings
      await this.broadcastViews();
      this.emit({ type: "viewUpdated", view });

      // Check if the reducer auto-advanced (Competitive mode)
      // The drain may already have delivered the cleanup recorded above.
      if (completed && this.owed.has("backupCleanup")) {
        void this.cleanupServerBackup();
      }
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      console.error(`[P2PDraftHost] reportMatchResult failed:`, message);
      throw err;
    }
  }

  /** Seat 0 uses the same authenticated settlement gate as remote match hosts. */
  async submitHostMatchSettlement(settlement: DraftMatchSettlement): Promise<void> {
    await this.enqueueAuthoritativeMutation(() => this.acceptMatchSettlement(0, settlement));
  }

  /**
   * Advance to the next round (Casual mode, host-only).
   * T-57-07: only callable from host UI; guests sending draft_request_advance are ignored.
   */
  async advanceRound(): Promise<void> {
    return this.enqueueAuthoritativeMutation(() => this.advanceRoundInner());
  }

  private async advanceRoundInner(): Promise<void> {
    try {
      await this.awaitEngineMutation(() => this.adapter.advanceRound());
      // Recorded before the save: a failed save is swallowed below, and the
      // announcement is still owed once the result heals.
      this.recordOwed({ kind: "event", epoch: this.engineEpoch, event: { type: "roundAdvanced" } });
      await this.persistSessionStrict();
      this.emit({ type: "roundAdvanced" });
      await this.generatePairingsInner();
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      this.emit({ type: "error", message: `Failed to advance round: ${message}` });
    }
  }

  /**
   * Replace a disconnected player with a bot (Casual mode, host-only).
   */
  async replaceSeatWithBot(seat: number): Promise<void> {
    return this.enqueueAuthoritativeMutation(() => this.replaceSeatWithBotInner(seat));
  }

  private async replaceSeatWithBotInner(seat: number): Promise<void> {
    try {
      const seed = this.draftSeed ?? hashStringToSeed(this.draftCode || this.roomCode || "draft");
      const replaced = await this.awaitEngineMutation(() => this.adapter.replaceSeatWithBot(seat, this.botNameForSeat(seat, seed)));
      const stillDrafting = replaced.status === "Drafting";
      const token = this.seatTokens.get(seat) ?? null;
      const grace = this.disconnectedSeats.get(seat);
      if (grace) this.clearReconnectGrace(seat);
      this.reconnectDeadlines.delete(seat);
      this.expiredDisconnectedSeats.delete(seat);
      this.seatTokens.delete(seat);
      this.seatNames.delete(seat);
      // The clear comes first so it never removes the pause recorded here.
      this.clearOwedForSeat(seat, token);
      this.recordOwed({ kind: "pause", epoch: this.engineEpoch });
      // A seat that becomes a bot while drafting owes the bots' turns; the
      // drive below clears this.
      if (stillDrafting) {
        this.pendingBotTurnsPostSave = { step: this.pickStepOf(replaced).key, kind: "drive", emit: false };
      }
      await this.persistSessionStrict();

      // A seat that just BECAME a bot may be the one the shared stack is
      // waiting on, and nothing else would ever drive it: the reducer refuses
      // a decision from a non-active seat, so no human can move for it, and
      // the pick clock only exists under `Competitive`. Driving it here is the
      // same obligation `startDraftInner` and `handleSharedStackDecision`
      // already carry — every path that can leave a bot as the active seat
      // must also drive it — and this is the third.
      //
      // The database load is not optional here either: an all-human pod that
      // started before this replacement never took `startDraftInner`'s
      // bot-seat branch, so the seat this creates would be the FIRST bot in the
      // pod and would decide with no card faces at all.
      //
      // Gated on the ENGINE'S published status, read off the reducer's own
      // return rather than re-queried: the only reachable caller today is the
      // host control, which `HostControls.tsx` gates on `matchInProgress ||
      // roundComplete`, so a pod outside `Drafting` owes no turn to anybody and
      // must not pay for a card-data fetch. Both steps sit before the
      // broadcast, so every seat's next view already shows where the bot chain
      // stopped. The error boundary is the enclosing `catch`, which reports
      // this as the host action it is rather than as a refused player decision.
      // The bot chain has its OWN error boundary, for the same reason
      // `handleSharedStackDecision`'s does: the replacement is already applied
      // and persisted by this point, so a loud failure driving the bot must not
      // swallow the broadcast that tells every guest the seat changed. Without
      // this, guests keep a stale view of a replacement that really happened.
      if (stillDrafting) {
        try {
          await this.loadCardDatabaseForSharedStackBots(
            (await this.ensureProcedure()).distribution,
            replaced.seats.filter((s) => s.is_bot).length,
          );
          await this.resolveBotPicks({ emit: false, persist: true });
        } catch (err) {
          const message = err instanceof Error ? err.message : String(err);
          this.emit({
            type: "error",
            message: `Seat ${seat} became a bot, but driving its turn failed: ${message}`,
          });
        }
      }

      await this.broadcastViews();
      this.reconcileEffectivePause();
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      this.emit({ type: "error", message: `Failed to replace seat ${seat}: ${message}` });
    }
  }

  /**
   * Override a match result (Casual mode, host-only).
   */
  async overrideMatchResult(matchId: string, winnerSeat: number | null): Promise<void> {
    await this.enqueueAuthoritativeMutation(() => this.reportMatchResult(matchId, winnerSeat));
  }

  // ── Bo3 Between-Games Orchestration ────────────────────────────────────

  /**
   * Orchestrates the between-games flow for a Bo3 match.
   * Called when the match adapter detects BetweenGamesSideboard waiting state.
   */
  handleMatchBetweenGames(
    matchId: string,
    gameNumber: number,
    score: MatchScore,
    loserSeat: number | null,
    seatA: number,
    seatB: number,
  ): void {
    this.runDetachedMutation("between-games transition", () => this.handleMatchBetweenGamesDurably(
      matchId, gameNumber, score, loserSeat, seatA, seatB,
    ));
  }

  private async handleMatchBetweenGamesDurably(
    matchId: string,
    gameNumber: number,
    score: MatchScore,
    loserSeat: number | null,
    seatA: number,
    seatB: number,
  ): Promise<void> {
    const decks = this.matchDecks.get(matchId);
    this.emittedBothSideboards.delete(`${matchId}:${gameNumber}`);
    this.bo3State.set(matchId, {
      seatA, seatB,
      submittedA: false, submittedB: false,
      loserSeat, gameNumber, score,
      decks: [seatA, seatB].flatMap((seat) => {
        const deck = decks?.get(seat);
        return deck ? [{ seat, ...deckSubmission(deck) }] : [];
      }),
    });

    const timerMs = this.podPolicy === "Competitive" ? 60_000 : 0;
    const prompt: SeatMessage = {
      type: "draft_bo3_sideboard_prompt",
      matchId, gameNumber, score, loserSeat, timerMs,
    };
    const scoreUpdate: SeatMessage = {
      type: "draft_bo3_score_update",
      matchId,
      scoreA: score.p0_wins,
      scoreB: score.p1_wins,
    };
    // Every guest seat is owed the live score for standings display, a seat
    // that is away included.
    const guestSeats = [...this.seatTokens.keys()];
    const tail: MatchTailEntry = {
      kind: "matchTail",
      epoch: this.engineEpoch,
      phase: "sideboard",
      matchId,
      gameNumber,
      timerMs,
    };
    // The state change above is not rolled back, so what it owes is recorded
    // before the persist that can fail or find the publish gate shut.
    this.recordSeatMessage(seatA, prompt);
    this.recordSeatMessage(seatB, prompt);
    for (const seat of guestSeats) this.recordSeatMessage(seat, scoreUpdate);
    this.recordOwed(tail);

    await this.persistSessionStrict();

    // Send sideboard prompt to both pairing players via draft pod channel
    this.sendToSeat(seatA, prompt);
    this.sendToSeat(seatB, prompt);
    for (const seat of guestSeats) this.sendToSeat(seat, scoreUpdate);

    this.announceMatchTail(tail);
  }

  private async handleGuestBetweenGames(
    seat: number,
    message: Extract<DraftP2PMessage, { type: "draft_bo3_between_games" }>,
  ): Promise<void> {
    const binding = this.matchBindings.get(message.matchId);
    const view = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
    const pairing = view.pairings.find(
      (candidate) => candidate.match_id === message.matchId && candidate.round === binding?.round,
    );
    if (
      !binding
      || binding.matchAuthoritySeat !== seat
      || view.current_round !== binding.round
      || !pairing
      || (pairing.status !== "Pending" && pairing.status !== "InProgress")
    ) {
      this.guestSessions.get(seat)?.send({ type: "draft_error", reason: "Unauthorized between-games report" });
      return;
    }
    if (this.bo3State.get(message.matchId)?.gameNumber === message.gameNumber) return;

    await this.handleMatchBetweenGamesDurably(
      message.matchId,
      message.gameNumber,
      message.score,
      message.loserSeat,
      pairing.seat_a,
      pairing.seat_b,
    );
  }

  /** The sole command ingress for host UI and authenticated guest sessions. */
  submitAuthorized(seat: number, command: DraftIntergameCommand): void {
    this.runDetachedMutation("authorized intergame command", () => this.submitAuthorizedDurably(seat, command));
  }

  private async submitAuthorizedDurably(seat: number, command: DraftIntergameCommand): Promise<void> {
    if (command.status === "Receipted" && command.receiptId) {
      await this.receiptIntergameCommand(seat, commandAcknowledgement(command), command.receiptId);
      return;
    }
    await this.holdIntergameCommand(seat, command);
  }

  private async holdIntergameCommand(seat: number, command: DraftIntergameCommand): Promise<void> {
    const state = this.bo3State.get(command.matchId);
    const launchDigest = this.launchDigests.get(command.matchId)?.get(seat);
    if (!state
      || command.status !== "Pending"
      || command.seat !== seat
      || command.gameNumber !== state.gameNumber
      || !launchDigest
      || command.launchDigest !== launchDigest
      || draftIntergameDigest(command.launchPayload) !== command.launchDigest
      || command.payloadDigest !== draftIntergameDigest(command.payload)
      || this.intergameCommands.snapshot().some((candidate) => candidate.commandId === command.commandId)) {
      return;
    }
    if (command.payload.type === "SubmitSideboard") {
      const deck = this.matchDecks.get(command.matchId)?.get(seat);
      if (
        (seat !== state.seatA && seat !== state.seatB)
        || !deck
        || !preservesDeckPool(deck, command.payload.main, command.payload.sideboard)
      ) {
        this.sendToSeat(seat, { type: "draft_error", reason: "Invalid sideboard submission" });
        return;
      }
    } else if (state.loserSeat !== seat) {
      return;
    }

    const held = this.intergameCommands.hold({
      commandId: command.commandId,
      matchId: command.matchId,
      gameNumber: command.gameNumber,
      seat,
      payload: command.payload,
      launchPayload: command.launchPayload,
      launchDigest: command.launchDigest,
    });
    switch (held.payload.type) {
      case "SubmitSideboard":
        if (seat === state.seatA) state.submittedA = true;
        else state.submittedB = true;
        await this.persistSessionStrict();
        if (state.submittedA && state.submittedB) {
          await this.settleSubmittedSideboards(held.matchId, state);
        }
        break;
      case "ChoosePlayDraw":
        await this.authorizeIntergameCommand(held);
        break;
    }
  }

  private deliverAuthorizedIntergameCommand(command: DraftIntergameCommand): void {
    if (this.dispatchedIntergameCommands.has(command.commandId)) return;
    // The seat's acceptance marks it dispatched.
    this.sendToSeat(command.seat, this.authorizationMessage(command));
  }

  private authorizationMessage(command: DraftIntergameCommand): SeatMessage {
    return {
      type: "draft_bo3_intergame_authorized",
      command: { ...command, status: "Authorized" },
      acknowledgement: commandAcknowledgement(command),
    };
  }

  private async authorizeIntergameCommand(command: DraftIntergameCommand): Promise<void> {
    const acknowledgement = commandAcknowledgement(command);
    const authorized = this.intergameCommands.authorize(command.commandId, acknowledgement);
    if (!authorized) return;
    const permit = this.intergameCommands.begin(command.commandId, acknowledgement);
    if (!permit) return;
    // The controller, not a caller supplied flag, owns the Executing state.
    // This deliberate no-op consumption proves the issuer created the permit;
    // the participant performs the same pre-execution check with its own issuer.
    void permit;
    this.recordSeatMessage(authorized.seat, this.authorizationMessage(authorized));
    await this.persistSessionStrict();
    this.deliverAuthorizedIntergameCommand(authorized);
  }

  private async completeAuthorizedIntergameCommand(command: DraftIntergameCommand): Promise<void> {
    const acknowledgement = commandAcknowledgement(command);
    const permit = this.intergameCommands.begin(command.commandId, acknowledgement);
    if (!permit) return;
    void permit;
    this.recordSeatMessage(command.seat, this.authorizationMessage(command));
    await this.persistSessionStrict();
    this.deliverAuthorizedIntergameCommand(command);
  }

  /** Moves a held command one step along authorize, execute and deliver. */
  private async continueIntergameCommand(command: DraftIntergameCommand): Promise<void> {
    if (command.status === "Pending") {
      await this.authorizeIntergameCommand(command);
    } else if (command.status === "Authorized") {
      await this.completeAuthorizedIntergameCommand(command);
    } else if (command.status === "Executing") {
      this.deliverAuthorizedIntergameCommand(command);
    }
  }

  /**
   * Whether a held command still owes a step: authorization, execution, or the
   * delivery of an authorization not yet accepted by a seat that can be sent one.
   */
  private intergameCommandUnsettled(command: DraftIntergameCommand): boolean {
    return command.status === "Pending"
      || command.status === "Authorized"
      || (command.status === "Executing"
        && !this.dispatchedIntergameCommands.has(command.commandId)
        && this.canReceiveSeatMessages(command.seat));
  }

  private sideboardStepOwed(matchId: string, state: Bo3MatchState): boolean {
    if (!state.submittedA || !state.submittedB) return false;
    const sideboards = this.intergameCommands.snapshot().filter((candidate) =>
      candidate.matchId === matchId
        && candidate.gameNumber === state.gameNumber
        && candidate.payload.type === "SubmitSideboard");
    return sideboards.some((candidate) => this.intergameCommandUnsettled(candidate))
      || (!this.emittedBothSideboards.has(`${matchId}:${state.gameNumber}`)
        && sideboards.some((candidate) => candidate.status !== "Receipted"));
  }

  private intergameStepOwed(matchId: string, state: Bo3MatchState): boolean {
    const playDraw = this.playDrawCommandOf(matchId, state);
    return this.sideboardStepOwed(matchId, state)
      || (playDraw !== undefined && this.intergameCommandUnsettled(playDraw));
  }

  private playDrawCommandOf(matchId: string, state: Bo3MatchState): DraftIntergameCommand | undefined {
    return this.intergameCommands.snapshot().find(
      (candidate) =>
        candidate.matchId === matchId
        && candidate.gameNumber === state.gameNumber
        && candidate.payload.type === "ChoosePlayDraw",
    );
  }

  private async settleSubmittedSideboards(matchId: string, state: Bo3MatchState): Promise<void> {
    await this.settleBothSideboardsSubmitted(matchId, state);
    if (this.timerContext === "sideboard" && this.timerTargetMatchId === matchId) {
      this.clearActiveTimer();
    }
  }

  private async settleBothSideboardsSubmitted(matchId: string, state: Bo3MatchState): Promise<void> {
    for (const candidate of this.intergameCommands.snapshot()) {
      if (
        candidate.matchId !== matchId
        || candidate.gameNumber !== state.gameNumber
        || candidate.payload.type !== "SubmitSideboard"
      ) {
        continue;
      }
      await this.continueIntergameCommand(candidate);
    }
    const key = `${matchId}:${state.gameNumber}`;
    if (!this.emittedBothSideboards.has(key)) {
      this.emittedBothSideboards.add(key);
      this.emit({ type: "bo3BothSideboardsSubmitted", matchId });
    }
  }

  private async receiptIntergameCommand(
    seat: number,
    acknowledgement: DraftIntergameCommandAck,
    receiptId: string,
  ): Promise<void> {
    const command = this.intergameCommands.snapshot().find(
      (candidate) => candidate.commandId === acknowledgement.commandId,
    );
    if (!command || command.seat !== seat || !matchesCommandAcknowledgement(command, acknowledgement)) return;
    const receipted = this.intergameCommands.receipt(command.commandId, acknowledgement, receiptId);
    if (!receipted) return;
    this.dispatchedIntergameCommands.delete(receipted.commandId);
    switch (receipted.payload.type) {
      case "SubmitSideboard": {
        const state = this.bo3State.get(receipted.matchId);
        const deck = state?.decks.find((candidate) => candidate.seat === seat);
        if (deck) {
          deck.main = receipted.payload.main;
          deck.sideboard = receipted.payload.sideboard;
        }
        const complete = state && [state.seatA, state.seatB].every((participant) =>
          this.intergameCommands.snapshot().some((candidate) =>
            candidate.matchId === receipted.matchId
              && candidate.gameNumber === receipted.gameNumber
              && candidate.seat === participant
              && candidate.payload.type === "SubmitSideboard"
              && candidate.status === "Receipted"),
        );
        if (complete) this.pendingReceiptContinuationsPostSave.add(receipted.commandId);
        await this.persistSessionStrict();
        await this.continueReceiptedIntergameCommand(receipted);
        break;
      }
      case "ChoosePlayDraw":
        this.pendingReceiptContinuationsPostSave.add(receipted.commandId);
        await this.persistSessionStrict();
        await this.continueReceiptedIntergameCommand(receipted);
        break;
    }
  }

  /** What a committed receipt moves the match to: the play/draw step or the game start. */
  private async continueReceiptedIntergameCommand(command: DraftIntergameCommand): Promise<void> {
    if (!this.pendingReceiptContinuationsPostSave.delete(command.commandId)) return;
    const state = this.bo3State.get(command.matchId);
    if (!state || state.gameNumber !== command.gameNumber) return;
    switch (command.payload.type) {
      case "SubmitSideboard":
        await this.transitionToPlayDraw(command.matchId, state);
        break;
      case "ChoosePlayDraw":
        await this.resolvePlayDrawChoice(command.matchId, command.payload.playFirst);
        break;
    }
  }

  private async autoSubmitSideboards(matchId: string): Promise<void> {
    const state = this.bo3State.get(matchId);
    if (!state) return;
    const participants = [state.seatA, state.seatB];
    const submitted = new Set([
      ...(state.submittedA ? [state.seatA] : []),
      ...(state.submittedB ? [state.seatB] : []),
    ]);
    for (const seat of participants) {
      if (submitted.has(seat)) continue;
      const deck = state.decks.find((candidate) => candidate.seat === seat);
      if (!deck) {
        this.emit({ type: "error", message: "Sideboard timer expired without a registered deck" });
        continue;
      }
      await this.submitDefaultIntergameCommand(matchId, state, seat, {
        type: "SubmitSideboard",
        main: deck.main,
        sideboard: deck.sideboard,
      });
    }
    if (state.submittedA && state.submittedB) {
      await this.settleBothSideboardsSubmitted(matchId, state);
    }
  }

  private async autoChoosePlayDraw(matchId: string): Promise<void> {
    const state = this.bo3State.get(matchId);
    if (!state || state.loserSeat === null) return;
    const existing = this.playDrawCommandOf(matchId, state);
    if (existing) {
      await this.continueIntergameCommand(existing);
      return;
    }
    await this.submitDefaultIntergameCommand(matchId, state, state.loserSeat, {
      type: "ChoosePlayDraw",
      playFirst: true,
    });
  }

  /** Timeout defaults enter the same signed launch/ledger path as a player
   * submission, so they cannot bypass authorization or the execution receipt. */
  private async submitDefaultIntergameCommand(
    matchId: string,
    state: Bo3MatchState,
    seat: number,
    payload: DraftIntergameCommand["payload"],
  ): Promise<void> {
    const launch = this.matchLaunches.get(matchId)?.get(seat);
    const launchDigest = this.launchDigests.get(matchId)?.get(seat);
    if (!launch || !launchDigest) {
      this.emit({ type: "error", message: "Intergame timeout lacks launch authority" });
      return;
    }
    await this.holdIntergameCommand(seat, {
      commandId: crypto.randomUUID(),
      matchId,
      gameNumber: state.gameNumber,
      seat,
      payload,
      launchPayload: launch,
      launchDigest,
      payloadDigest: draftIntergameDigest(payload),
      status: "Pending",
    });
  }

  private async transitionToPlayDraw(matchId: string, state: Bo3MatchState): Promise<void> {
    if (state.loserSeat !== null) {
      const timerMs = this.podPolicy === "Competitive" ? 10_000 : 0;
      const prompt: SeatMessage = {
        type: "draft_bo3_play_draw_prompt",
        matchId,
        gameNumber: state.gameNumber,
        score: state.score,
        timerMs,
      };
      const tail: MatchTailEntry = {
        kind: "matchTail",
        epoch: this.engineEpoch,
        phase: "playDraw",
        matchId,
        gameNumber: state.gameNumber,
        timerMs,
      };
      // There is no persist before this send; the gate branch of `sendToSeat`
      // records the prompt, and the clock waits for the same gate.
      if (timerMs > 0) this.recordOwed(tail);
      this.sendToSeat(state.loserSeat, prompt);
      if (timerMs > 0) this.announceMatchTail(tail);
    } else {
      // Draw — keep previous first player. Signal game start immediately.
      await this.resolvePlayDrawChoice(matchId, true);
    }
  }

  private async resolvePlayDrawChoice(matchId: string, playFirst: boolean): Promise<void> {
    this.clearActiveTimer();
    const state = this.bo3State.get(matchId);
    if (!state) return;

    const firstPlayerSeat = playFirst
      ? (state.loserSeat ?? state.seatA)
      : (state.loserSeat === state.seatA ? state.seatB : state.seatA);

    this.bo3State.delete(matchId);
    this.emittedBothSideboards.delete(`${matchId}:${state.gameNumber}`);
    for (const candidate of this.intergameCommands.snapshot()) {
      if (candidate.matchId === matchId && candidate.gameNumber === state.gameNumber) {
        this.dispatchedIntergameCommands.delete(candidate.commandId);
      }
    }
    const msg: SeatMessage = {
      type: "draft_bo3_game_start",
      matchId,
      gameNumber: state.gameNumber,
      firstPlayerSeat,
    };
    const tail: MatchTailEntry = {
      kind: "matchTail",
      epoch: this.engineEpoch,
      phase: "gameStart",
      matchId,
      gameNumber: state.gameNumber,
      timerMs: 0,
    };
    // The state is gone before the persist, so the game start is frozen and
    // recorded here rather than rebuilt from it.
    this.recordSeatMessage(state.seatA, msg);
    this.recordSeatMessage(state.seatB, msg);
    this.recordOwed(tail);
    await this.persistSessionStrict();
    this.sendToSeat(state.seatA, msg);
    this.sendToSeat(state.seatB, msg);

    this.announceMatchTail(tail);
  }

  /** Single delivery-eligibility authority shared by the Commander finalizer and sendToSeat. */
  private deliverableSession(seat: number): DraftPeerSession | undefined {
    const session = this.guestSessions.get(seat);
    return session && !this.disconnectedSeats.has(seat) ? session : undefined;
  }

  /**
   * Records a keyed message as owed, then hands it to the seat when the seat
   * can take it now. Seat 0's emit is its acceptance; a guest's entry is
   * discharged only when the session it was handed to accepts it.
   */
  private sendToSeat(seat: number, msg: SeatMessage): SeatSendOutcome {
    const session = seat === 0 ? undefined : this.deliverableSession(seat);
    const deliverable = seat === 0
      ? this.canPublish() || this.lifecycle === "provisional"
      : this.canPublish() && session !== undefined;
    const entry = this.recordSeatMessage(seat, msg);
    if (!deliverable) return "owed";
    if (seat === 0) {
      // Host is seat 0 — emit event directly instead of sending over network
      switch (msg.type) {
        case "draft_match_start":
          this.emit({ type: "matchStart", launch: msg.launch });
          break;
        case "draft_commander_launch":
          this.emit({ type: "commanderLaunch", launch: msg.launch });
          break;
        case "draft_bo3_sideboard_prompt":
          this.emit({
            type: "bo3SideboardPrompt",
            matchId: msg.matchId,
            gameNumber: msg.gameNumber,
            score: msg.score,
            loserSeat: msg.loserSeat,
            timerMs: msg.timerMs,
          });
          break;
        case "draft_bo3_play_draw_prompt":
          this.emit({
            type: "bo3ChoosePlayDraw",
            matchId: msg.matchId,
            gameNumber: msg.gameNumber,
            score: msg.score,
            timerMs: msg.timerMs,
          });
          break;
        case "draft_bo3_game_start":
          this.emit({
            type: "bo3GameStart",
            matchId: msg.matchId,
            gameNumber: msg.gameNumber,
            firstPlayerSeat: msg.firstPlayerSeat,
          });
          break;
        case "draft_bo3_intergame_authorized":
          this.emit({
            type: "bo3AuthorizedCommand",
            command: msg.command,
            acknowledgement: msg.acknowledgement,
          });
          break;
        default:
          break;
      }
      this.acceptSeatMessage(msg, entry);
      return "accepted";
    }
    if (!session) return "owed";
    if (!entry) {
      session.send(msg);
      return "handed";
    }
    if (entry.acceptedBy?.session === session && entry.acceptedBy.revision === entry.revision) {
      this.acceptSeatMessage(entry.message, entry);
      return "accepted";
    }
    if (entry.inFlight.has(session)) return "inFlight";
    entry.inFlight.set(session, entry.revision);
    void this.settleSeatSend(entry, session, entry.revision, session.send(msg));
    return "handed";
  }

  // ── Host controls ──────────────────────────────────────────────────

  kickPlayer(seat: number, reason: string = "Kicked by host"): void {
    this.runDetachedMutation("kick player", () => this.kickPlayerDurably(seat, reason));
  }

  private async kickPlayerDurably(seat: number, reason: string): Promise<void> {
    const token = this.seatTokens.get(seat);
    if (token) this.kickedTokens.add(token);

    const session = this.guestSessions.get(seat);
    if (session) this.guestSessions.delete(seat);

    // Cancel grace timer if active
    const grace = this.disconnectedSeats.get(seat);
    if (grace) this.clearReconnectGrace(seat);
    this.reconnectDeadlines.delete(seat);
    this.expiredDisconnectedSeats.delete(seat);

    // The clear comes first so it never removes the entry recorded here.
    this.clearOwedForSeat(seat, token ?? null);
    const owed: KickEntry = {
      kind: "kick",
      epoch: this.engineEpoch,
      seat,
      token: token ?? null,
      session,
      reason,
    };
    this.recordOwed(owed);
    await this.persistSessionStrict();
    this.deliverKick(owed);
  }

  requestPause(): void {
    void this.enqueueAuthoritativeMutation(async () => {
      if (this.manualPause) return;
      this.manualPause = true;
      this.recordOwed({ kind: "pause", epoch: this.engineEpoch });
      await this.persistSessionStrict();
      this.reconcileEffectivePause();
    }).catch((error: unknown) => console.error("[P2PDraftHost] pause persistence failed:", error));
  }

  requestResume(): void {
    void this.enqueueAuthoritativeMutation(async () => {
      if (!this.manualPause) return;
      this.manualPause = false;
      this.recordOwed({ kind: "pause", epoch: this.engineEpoch });
      await this.persistSessionStrict();
      // RESUME RE-DRIVES A STUCK BOT, and this is the pod-policy-independent
      // half of the recovery. If a bot turn failed loudly, the shared-stack
      // cursor is left on a seat only the host can move: no human may decide
      // for it (`refusal_for` refuses a decision from any other seat), and
      // `ReplaceSeatWithBot` on a seat that is already a bot changes nothing.
      // The pick clock recovers it — but `startPickTimer` returns immediately
      // unless the published classification is Timed, so a CASUAL (or
      // all-at-once) pod had no recovery at all and was simply stranded.
      // Pause/Resume is a control the host always has.
      //
      // Contained, because a resume must not fail on the retry it is offering.
      const view = await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
      if (view.shared_stack && view.seats.some((seat) => seat.is_bot)) {
        try {
          await this.resolveBotPicks({ emit: false, persist: true });
          await this.broadcastViews();
        } catch (err) {
          const message = err instanceof Error ? err.message : String(err);
          this.emit({ type: "error", message: `Driving the bot seat failed again: ${message}` });
        }
      }
      this.reconcileEffectivePause();
    }).catch((error: unknown) => console.error("[P2PDraftHost] resume persistence failed:", error));
  }

  // ── Persistence (P2P-05) ──────────────────────────────────────────

  private isPersistenceFenced(): boolean {
    return (
      this.persistenceClosed
      || this.lifecycle === "retired"
      || this.lifecycle === "blocked"
      || this.lifecycle === "closed"
    );
  }

  private saveOwnedSnapshot(snapshot: PersistedDraftHostSession): Promise<void> {
    if (!this.persistenceId) return Promise.resolve();
    if (this.storage?.type === "transfer") {
      return this.storage.transfer.save(snapshot);
    }
    if (this.storage?.type === "owned") {
      return saveOwnedDraftHostSession(this.storage.owner, snapshot);
    }
    if (
      !this.installedViaTransaction
      && (this.lifecycle === "standalone" || this.lifecycle === "quiescing" || this.lifecycle === "quiesced")
    ) {
      return saveDraftHostSession(this.persistenceId, snapshot);
    }
    return Promise.reject(new Error("Persistent draft host lacks storage rights"));
  }

  private clearOwnedSnapshot(): Promise<void> {
    if (!this.persistenceId) return Promise.resolve();
    const owned = this.terminalOwner ?? (this.storage?.type === "owned" ? this.storage.owner : null);
    if (owned) {
      return clearOwnedDraftHostSession(owned);
    }
    if (this.storage?.type === "transfer") {
      return this.storage.transfer.clear();
    }
    if (!this.installedViaTransaction && this.lifecycle === "standalone") {
      return clearDraftHostSession(this.persistenceId);
    }
    return Promise.reject(new Error("Persistent draft host lacks storage rights"));
  }

  private markResultDirty(options?: { forceBackupUpload?: boolean }): void {
    if (!this.persistenceId || this.isPersistenceFenced()) return;
    if (this.resultState.kind === "blocked") return;
    if (this.resultState.kind === "dirty" || this.resultState.kind === "captured") {
      if (options?.forceBackupUpload) {
        this.resultState.forceBackupUpload = true;
      }
      return;
    }
    this.resultState = {
      kind: "dirty",
      generation: ++this.resultGeneration,
      storage: this.storage,
      persistenceId: this.persistenceId,
      engineEpoch: this.engineEpoch,
      forceBackupUpload: options?.forceBackupUpload ?? false,
    };
  }

  private assertResultBinding(result: HostResultBinding): void {
    if (
      !sameStorageBinding(result.storage, this.storage)
      || result.persistenceId !== (this.persistenceId ?? "")
      || result.engineEpoch !== this.engineEpoch
    ) {
      throw new Error("Stale draft host installation");
    }
  }

  /**
   * Whether a save is dropped because this host is closed. A retired or blocked
   * host throws instead: its connections are still open, and nothing that waited
   * for the save may be acknowledged.
   */
  private refusesSave(): boolean {
    this.assertInstallationHeld();
    return this.isPersistenceFenced();
  }

  private async savePendingResult(): Promise<void> {
    if (this.resultState.kind === "clean" || this.isPersistenceFenced()) return;
    if (this.resultState.kind === "blocked") {
      throw new Error(this.resultState.reason);
    }
    const result = this.resultState;
    this.assertResultBinding(result);

    let captured: Extract<HostResultState, { kind: "captured" }>;
    if (result.kind === "dirty") {
      let local = result.localSnapshot ?? structuredClone(this.buildPersistedSnapshot(null));
      result.localSnapshot = local;
      if (this.draftStarted && local.draftSessionJson === null) {
        if (result.deckRevision !== undefined && result.deckRevision !== this.deckAcceptanceRevision) {
          local = structuredClone(this.buildPersistedSnapshot(null));
          result.localSnapshot = local;
          result.deckRevision = this.deckAcceptanceRevision;
        }
        for (;;) {
          const deckRevision = this.deckAcceptanceRevision;
          const draftSessionJson = await this.adapter.exportSession();
          if (this.refusesSave()) return;
          this.assertResultBinding(result);
          if (this.resultState !== result) return;
          if (deckRevision === this.deckAcceptanceRevision) {
            captured = {
              kind: "captured",
              generation: result.generation,
              storage: result.storage,
              persistenceId: result.persistenceId,
              engineEpoch: result.engineEpoch,
              forceBackupUpload: result.forceBackupUpload,
              snapshot: structuredClone({ ...local, draftSessionJson }),
              deckRevision,
            };
            this.resultState = captured;
            break;
          }
          local = structuredClone(this.buildPersistedSnapshot(null));
          result.localSnapshot = local;
          result.deckRevision = this.deckAcceptanceRevision;
        }
      } else {
        captured = {
          kind: "captured",
          generation: result.generation,
          storage: result.storage,
          persistenceId: result.persistenceId,
          engineEpoch: result.engineEpoch,
          forceBackupUpload: result.forceBackupUpload,
          snapshot: structuredClone(local),
          deckRevision: result.deckRevision,
        };
        this.resultState = captured;
      }
    } else {
      captured = result;
    }

    await this.saveOwnedSnapshot(captured.snapshot);
    if (this.resultState !== captured) return;
    // The write landed, whatever has become of the host meanwhile.
    if (captured.deckRevision !== undefined) {
      this.persistedDeckAcceptanceRevision = captured.deckRevision;
    }
    this.resultState = { kind: "clean", generation: captured.generation };

    if (this.isPersistenceFenced() || this.lifecycle === "provisional") return;

    // Server backup upload (D-08, T-60-11: rate-limited to every N picks)
    if (captured.forceBackupUpload) {
      this.picksSinceLastBackup = P2PDraftHost.BACKUP_INTERVAL_PICKS;
    }
    this.picksSinceLastBackup++;
    if (
      this.backupEndpoint
      && captured.snapshot.draftStarted
      && this.picksSinceLastBackup >= P2PDraftHost.BACKUP_INTERVAL_PICKS
    ) {
      this.picksSinceLastBackup = 0;
      const waiting = this.waitingBackup !== null;
      this.waitingBackup = captured.snapshot;
      if (!waiting) this.backupUploads = this.backupUploads.then(() => this.uploadWaitingBackup());
    }
  }

  private readResultState(): HostResultState {
    return this.resultState;
  }

  private async flushPendingResult(): Promise<void> {
    if (this.resultState.kind === "blocked") {
      throw new Error(this.resultState.reason);
    }
    if (!this.persistenceId || this.refusesSave()) return;
    await this.persistQueue;
    const afterQueue = this.readResultState();
    if (afterQueue.kind === "blocked") {
      throw new Error(afterQueue.reason);
    }
    if (afterQueue.kind === "clean") {
      this.resumeInstallationTimers(this.failedHealGeneration !== afterQueue.generation);
      return;
    }
    await this.enqueuePersistSession(undefined, false, true);
    // The healed result may never have been published, whether or not the gate
    // is open now: the views are owed and the one drain delivers them.
    if (this.draftStarted) this.recordViews();
    if (this.canPublish()) {
      this.resumeInstallationTimers();
    }
  }

  private discardCompensatedResult(): void {
    if (this.resultState.kind === "clean" || this.resultState.kind === "blocked") return;
    if (this.isPersistenceFenced()) return;
    this.assertResultBinding(this.resultState);
    this.resultState = { kind: "clean", generation: this.resultState.generation };
    this.resumeInstallationTimers();
  }

  private blockUncompensatedResult(reason: string): void {
    const generation =
      this.resultState.kind === "clean"
        ? ++this.resultGeneration
        : this.resultState.generation;
    const snapshot =
      this.resultState.kind === "captured" || this.resultState.kind === "blocked"
        ? this.resultState.snapshot
        : undefined;
    this.resultState = {
      kind: "blocked",
      reason,
      generation,
      storage: this.storage,
      persistenceId: this.persistenceId ?? "",
      engineEpoch: this.engineEpoch,
      forceBackupUpload: false,
      ...(snapshot ? { snapshot } : {}),
    };
  }

  /**
   * Callers await this fence before making a host mutation externally visible.
   * Failed saves remain pending until retried or explicitly rolled back.
   */
  private persistSessionStrict(
    options: { forceBackupUpload?: boolean } = {},
  ): Promise<void> {
    if (this.resultState.kind === "blocked") {
      return Promise.reject(new Error(this.resultState.reason));
    }
    return this.enqueuePersistSession(
      undefined,
      options.forceBackupUpload ?? false,
      false,
    );
  }

  /**
   * Serializes snapshots while retaining a live queue after a failed write.
   * Callers enter through `persistSessionStrict` or `enqueuePersistSession`
   * and await the returned task so they may roll their mutation back on failure.
   */
  private enqueuePersistSession(
    snapshotAtMutation?: PersistedDraftHostSession,
    forceBackupUpload = false,
    flushOnly = false,
  ): Promise<void> {
    if (this.resultState.kind === "blocked") {
      return Promise.reject(new Error(this.resultState.reason));
    }
    try {
      if (!this.persistenceId || this.refusesSave()) return Promise.resolve();
    } catch (error) {
      return Promise.reject(error);
    }
    const capturedLocal = flushOnly
      ? undefined
      : structuredClone(snapshotAtMutation ?? this.buildPersistedSnapshot(null));
    const capturedDeckRevision = flushOnly ? undefined : this.deckAcceptanceRevision;
    const ownsInitialDirty =
      !flushOnly
      && this.pendingPersistRequests === 0
      && (
        this.resultState.kind === "clean"
        || (this.resultState.kind === "dirty" && this.resultState.localSnapshot === undefined)
      );
    if (ownsInitialDirty) {
      this.markResultDirty({ forceBackupUpload });
      if (this.resultState.kind === "dirty") {
        this.resultState.localSnapshot = capturedLocal;
        this.resultState.deckRevision = capturedDeckRevision;
      }
    }
    this.pendingPersistRequests++;
    const persist = this.persistQueue.then(async () => {
      try {
        if (this.resultState.kind === "blocked") {
          throw new Error(this.resultState.reason);
        }
        if (this.refusesSave()) return;
        if (ownsInitialDirty || flushOnly) {
          await this.savePendingResult();
          return;
        }
        if (this.resultState.kind !== "clean") {
          await this.savePendingResult();
          if (this.refusesSave()) return;
        }
        this.markResultDirty({ forceBackupUpload });
        if (this.resultState.kind === "dirty") {
          this.resultState.localSnapshot = capturedLocal;
          this.resultState.deckRevision = capturedDeckRevision;
        }
        await this.savePendingResult();
      } catch (error) {
        this.noteOwnerWriteFailure(error);
        throw error;
      } finally {
        this.pendingPersistRequests = Math.max(0, this.pendingPersistRequests - 1);
        this.resumeInstallationTimers();
      }
    });
    this.persistQueue = persist.catch((err) => {
      console.warn("[P2PDraftHost] persist failed:", err);
    });
    return persist;
  }

  /**
   * Gives up the installed storage owner. A result whose own save failed is held
   * by this host alone, so it gets one last save before the owner is released.
   * While a mutation runs, the result may still be one it is about to undo. A
   * record another tab has taken meanwhile is that tab's.
   */
  private releaseInstalledStorage(): void {
    const owner = this.installedStorageOwner;
    this.storage = null;
    if (!owner || owner === this.terminalOwner) return;
    const unsaved = this.resultState;
    if (unsaved.kind !== "captured" || this.pendingMutations > 0) {
      releaseDraftHostSession(owner);
      return;
    }
    this.persistQueue = this.persistQueue.then(async () => {
      if (this.resultState !== unsaved) {
        releaseDraftHostSession(owner);
        return;
      }
      try {
        await releaseDraftHostSessionAfterSave(owner, unsaved.snapshot);
      } catch (error) {
        console.warn("[P2PDraftHost] last save failed:", error);
      }
    });
  }

  private buildPersistedSnapshot(draftSessionJson: string | null): PersistedDraftHostSession {
    return {
      persistenceId: this.persistenceId!,
      roomCode: this.roomCode!,
      kind: this.kind,
      podSize: this.podSize,
      hostDisplayName: this.hostDisplayName,
      tournamentFormat: this.tournamentFormat,
      podPolicy: this.podPolicy,
      ...(this.draftSettings === undefined ? {} : { draftSettings: structuredClone(this.draftSettings) }),
      seatTokens: Object.fromEntries(this.seatTokens),
      seatNames: Object.fromEntries(this.seatNames),
      kickedTokens: [...this.kickedTokens],
      reconnectDeadlines: Object.fromEntries(this.reconnectDeadlines),
      expiredDisconnectedSeats: [...this.expiredDisconnectedSeats],
      draftStarted: this.draftStarted,
      manualPause: this.manualPause,
      draftCode: this.draftCode,
      draftSessionJson,
      poolInput: this.poolInput,
      matchBindings: [...this.matchBindings.values()],
      settlementOutbox: [...this.settlementOutbox.values()],
      settlementReceipts: [...this.settlementReceipts.entries()].map(
        ([matchId, receipt]) => ({ matchId, ...receipt }),
      ),
      intergameCommands: this.intergameCommands.snapshot(),
      bo3State: [...this.bo3State.entries()].map(([matchId, state]) => ({ matchId, ...state })),
      launchDigests: [...this.launchDigests.entries()].flatMap(([matchId, digests]) =>
        [...digests.entries()].map(([seat, digest]) => ({ matchId, seat, digest })),
      ),
      matchLaunches: [...this.matchLaunches.entries()].flatMap(([matchId, launches]) =>
        [...launches.entries()].map(([seat, launch]) => ({ matchId, seat, launch })),
      ),
      deckSubmissionReceipts: [...this.deckSubmissionReceipts.entries()].map(
        ([submissionId, receipt]) => ({ submissionId, ...receipt }),
      ),
      acceptedDeckOwners: [...this.acceptedDeckOwners.values()],
      perSeatWorkspaceSnapshots: Object.fromEntries(this.perSeatWorkspaceSnapshots),
    };
  }

  /**
   * Sends the waiting upload, unless the backup's delete was asked for meanwhile, or the
   * host was set down and the backup may be its successor's.
   */
  private async uploadWaitingBackup(): Promise<void> {
    const snapshot = this.waitingBackup;
    this.waitingBackup = null;
    if (!snapshot || this.backupEnded || this.isPersistenceFenced()) return;
    await this.uploadBackupSnapshot(snapshot);
  }

  /**
   * Upload a backup snapshot to the phase-server (best-effort, D-08).
   * Failures are silently logged — P2P works without server backup.
   */
  private async uploadBackupSnapshot(snapshot: PersistedDraftHostSession): Promise<void> {
    if (!this.backupEndpoint) return;
    try {
      const publicSnapshot = sanitizePublicBackup(snapshot);
      await fetch(`${this.backupEndpoint}/p2p-draft-backup`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          draft_code: this.draftCode,
          host_peer_id: this.hostPeerId,
          snapshot_json: JSON.stringify(publicSnapshot),
        }),
        signal: AbortSignal.timeout(P2PDraftHost.BACKUP_REQUEST_TIMEOUT_MS),
      });
    } catch (err) {
      console.warn("[P2PDraftHost] server backup upload failed:", err);
    }
  }

  /**
   * Delete the server backup on clean draft completion (best-effort). While the
   * installation is provisional the deletion is owed until it commits, so a
   * rolled-back installation leaves the backup intact.
   */
  private async cleanupServerBackup(): Promise<void> {
    if (!this.backupEndpoint || !this.draftStarted) return;
    if (this.lifecycle === "provisional") {
      this.recordOwed({ kind: "backupCleanup", epoch: this.engineEpoch });
      return;
    }
    this.owed.delete("backupCleanup");
    await this.deleteServerBackup();
  }

  /**
   * Best effort: no upload is sent once it was asked for, and it goes out only
   * after the open upload was answered or given up. Ends that ask while it is open
   * or after it succeeded share the one request; after it failed, a later end sends
   * another. An upload the host gave up may still reach the server after the
   * delete, which then leaves a backup for the server's own expiry to remove.
   */
  private deleteServerBackup(): Promise<void> {
    this.backupEnded = true;
    return this.backupDelete ??= this.sendBackupDelete().then((deleted) => {
      if (!deleted) this.backupDelete = null;
    });
  }

  /** Whether the server answered that it holds no backup of this draft any more. */
  private async sendBackupDelete(): Promise<boolean> {
    if (!this.backupEndpoint) return true;
    await this.backupUploads;
    try {
      const params = new URLSearchParams({ host_peer_id: this.hostPeerId });
      const response = await fetch(
        `${this.backupEndpoint}/p2p-draft-backup/${this.draftCode}?${params}`,
        { method: "DELETE", signal: AbortSignal.timeout(P2PDraftHost.BACKUP_REQUEST_TIMEOUT_MS) },
      );
      return response.ok || response.status === 404;
    } catch {
      return false;
    }
  }

  /**
   * Restore host state from a persisted snapshot.
   * Called before `initialize()` to rehydrate a crashed host.
   */
  async restoreFromPersisted(session: PersistedDraftHostSession): Promise<DraftPlayerView | null> {
    this.pickStep = null;
    this.clearOwedPublications();
    this.dispatchedIntergameCommands.clear();
    this.emittedBothSideboards.clear();
    this.pendingReceiptContinuationsPostSave.clear();
    this.pendingSharedStackPostSave = false;
    this.pendingBotTurnsPostSave = null;
    this.perSeatWorkspaceSnapshots = new Map(
      Object.entries(session.perSeatWorkspaceSnapshots ?? {}).map(([seat, state]) => [
        Number(seat),
        state,
      ]),
    );
    for (const [seatStr, token] of Object.entries(session.seatTokens)) {
      this.seatTokens.set(Number(seatStr), token);
    }
    for (const [seatStr, name] of Object.entries(session.seatNames)) {
      this.seatNames.set(Number(seatStr), name);
    }
    for (const token of session.kickedTokens) {
      this.kickedTokens.add(token);
    }
    for (const seat of session.expiredDisconnectedSeats ?? []) {
      this.expiredDisconnectedSeats.add(seat);
    }
    this.draftStarted = session.draftStarted;
    this.manualPause = session.manualPause ?? false;
    this.draftSettings = session.draftSettings === undefined ? undefined : structuredClone(session.draftSettings);
    this.draftCode = session.draftCode || this.draftCode;
    this.draftSeed = hashStringToSeed(session.draftCode || this.roomCode || "draft");
    for (const binding of session.matchBindings ?? []) {
      this.matchBindings.set(binding.matchId, binding);
    }
    for (const settlement of session.settlementOutbox ?? []) {
      this.settlementOutbox.set(settlement.receiptId, settlement);
    }
    for (const receipt of session.settlementReceipts ?? []) {
      this.settlementReceipts.set(receipt.matchId, {
        receiptId: receipt.receiptId,
        revision: receipt.revision,
      });
    }
    for (const record of session.acceptedDeckOwners ?? []) this.acceptedDeckOwners.set(record.seat, record);
    for (const receipt of session.deckSubmissionReceipts ?? []) {
      this.deckSubmissionReceipts.set(receipt.submissionId, {
        seat: receipt.seat,
        payloadFingerprint: receipt.payloadFingerprint,
        acceptedRevision: receipt.acceptedRevision,
      });
    }
    if (session.draftSessionJson && this.deckSubmissionReceipts.size > 0) {
      const restored = JSON.parse(session.draftSessionJson) as ExportedDraftSession;
      for (const deck of Object.values(restored.submitted_decks ?? {})) {
        const record = this.acceptedDeckOwners.get(deck.seat);
        if (record?.copySelection && record.sideboardCopyIds === undefined && deck.accepted_copy_partition) {
          this.acceptedDeckOwners.set(deck.seat, {
            ...record,
            sideboardCopyIds: deck.accepted_copy_partition.sideboard.map((copy) => copy.instance_id),
          });
        }

      }
    }
    this.intergameCommands = new IntergameCommandController(session.intergameCommands ?? []);
    this.intergameCommands.recover();
    for (const state of session.bo3State ?? []) {
      const { matchId, ...rest } = state;
      this.bo3State.set(matchId, { ...rest, decks: rest.decks ?? [] });
    }
    for (const { matchId, seat, digest } of session.launchDigests ?? []) {
      let digests = this.launchDigests.get(matchId);
      if (!digests) {
        digests = new Map();
        this.launchDigests.set(matchId, digests);
      }
      digests.set(seat, digest);
    }
    for (const { matchId, seat, launch } of session.matchLaunches ?? []) {
      const podBinding = this.matchBindings.get(matchId);
      const binding = launch.binding ?? podBinding;
      if (launch.type !== "Bot" && launch.roomAdmission &&
        (session.kind !== this.kind || !session.draftSessionJson
          || !ordinaryP2PDraftRoute(this.kind, launch.matchConfig)
          || !podBinding || !launch.binding || !this.sameBinding(podBinding, launch.binding)
          || launch.matchId !== matchId || !isDraftRoomLaunchForSeat(launch, seat))) {
        throw new Error("Retained draft room does not match the pod route");
      }
      if (!binding || binding.matchId !== matchId) continue;
      const recoveredLaunch = launch.binding ? launch : { ...launch, binding } as DraftMatchLaunch;
      let launches = this.matchLaunches.get(matchId);
      if (!launches) {
        launches = new Map();
        this.matchLaunches.set(matchId, launches);
      }
      launches.set(seat, recoveredLaunch);
      this.rememberMatchDecks(recoveredLaunch);
    }

    const recoveryStateChanged = this.armRecoveredGuestGrace(session.reconnectDeadlines);
    if (recoveryStateChanged) {
      // Persist the recovery transition from the original engine snapshot
      // before importing it. A second host crash during import therefore sees
      // this same absolute deadline rather than granting a fresh window.
      await this.enqueuePersistSession(this.buildPersistedSnapshot(session.draftSessionJson));
    }

    const draftSessionJson = session.draftSessionJson;
    if (draftSessionJson) {
      // Ready before the retained workspaces below are reconciled or delivered.
      if (!workspacePolicyPrepared()) await prepareWorkspacePolicy();
      const view = await this.awaitAdmittedHostView(() => this.adapter.importSession(draftSessionJson, 2));
      this.restoredDeckSubmission = view.p2p_deck_submission;
      const missingOwners = [...new Set([...this.deckSubmissionReceipts.values()].map(({ seat }) => seat))]
        .filter((seat) => !this.acceptedDeckOwners.has(seat));
      const commanderDecks = missingOwners.length > 0 && this.kind === "CommanderDraft"
        ? Object.values((await this.exportDraftSession()).submitted_decks ?? {}) : [];
      for (const seat of missingOwners) {
        const current = seat === 0 ? view : await this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(seat));
        if (!current.submitted_main_deck) continue;
        this.acceptedDeckOwners.set(seat, {
          seat, revision: 1, submissionId: this.latestDeckReceipt(seat)?.[0],
          mainDeck: current.submitted_main_deck,
          commanders: commanderDecks.find((deck) => deck.seat === seat)?.commanders ?? [],
          companion: current.submitted_companion ?? null,
        });
      }
      if (session.matchLaunches?.some(({ launch }) => launch.type !== "Bot" && launch.roomAdmission)
        && !usesExactP2PDraftDecks(view)) {
        throw new Error("Retained draft room does not match the pod route");
      }
      for (const seat of this.expiredDisconnectedSeats) {
        await this.awaitAdmittedHostView(() => this.adapter.setSeatConnected(seat, false));
      }
      if (this.reconcileRetainedWorkspace(0, view).changed) await this.persistSessionStrict();
      await this.recoverSettlementOutbox(view);
      if (this.rotateLegacyBotMatchAuthorities(view)) {
        await this.persistSessionStrict();
      }

      // The restored pod may predate the current lobby projection; load it
      // before the first pause reconciliation so the pick-clock decision below
      // is the engine's, not a fallback to the saved pod policy.
      await this.ensureLobbyMetadata();
      this.reconcileEffectivePause();

      const owes = committedStateOwes(view);
      if (owes === "launches") {
        await this.dispatchMatchLaunchesForSeat(view, 0);
      } else if (owes === "pairings") {
        // Two engine sites write `Pairing`: `apply_submit_deck` opens the
        // round-0 window once all decks are in, and `apply_advance_round` opens
        // each later one. Neither has generated the pairings the window exists
        // to produce — `apply_generate_pairings` is what generates them, and it
        // immediately leaves for `MatchInProgress`. So `Pairing` always means
        // "not generated yet".
        // `view.pairings` still holds the *previous* round's pairings here
        // (`compute_pairing_views` filters on `current_round`, which
        // `AdvanceRound` deliberately does not bump), so testing it for
        // emptiness made this branch dead for every round after the first.
        //
        // Widening it cannot generate a round twice: generating sets status to
        // `MatchInProgress`, so this branch cannot fire again for the same
        // round; and `AdvanceRound` requires `RoundComplete`, which the final
        // round never enters (it transitions straight to `Complete`), so there
        // is no round past the last one for this branch to invent.
        await this.generatePairingsInner();
        return this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
      } else if (owes === "draftTurns") {
        return await this.resumeDraftingAfterRestore(view);
      }

      return view;
    }

    return null;
  }

  /**
   * Hand a restored, still-DRAFTING pod back to whoever owes the next move.
   *
   * A restored snapshot can legitimately hold a state whose active seat is a
   * BOT, and this diff is what made that reachable: `handleSharedStackDecision`
   * persists the human's applied decision BEFORE it runs the bot turns, so the
   * durable snapshot between those two awaits describes a pod waiting on a bot.
   * Nothing else recovers it. The reducer refuses a decision from a non-active
   * seat, so no human can move for the bot; `frozenTimer` is in-memory only and
   * is not persisted, so no clock is re-armed; and `startPickTimer` returns
   * immediately unless the published classification is Timed. The pod would sit there
   * with no error, no timer and no legal move available to anybody.
   *
   * Gated on the ENGINE'S OWN discriminators, not on `kind`: `shared_stack` is
   * `None` for every non-Winston frame and outside `Drafting`, and `is_bot` is
   * the published seat flag the bot loop itself reads. A human-vs-human pod and
   * a pick-and-pass pod both fall straight through, and neither pays for the
   * procedure fetch or the card-data fetch below.
   *
   * The card database is loaded before the bot moves for the same reason
   * `startDraftInner` loads it: restore never calls that method, and
   * `draftPodHostAdapter`'s own fetch is gated on `Cube || CommanderDraft`, so
   * a restored Set-pool Winston pod would otherwise decide every remaining turn
   * with no card faces at all.
   *
   * `emit: false` because there is no per-pick event a decision can carry, and
   * no broadcast because `restoreFromPersisted` runs BEFORE `initialize()` —
   * there are no guest sessions yet. The returned view is the re-read one, so
   * the caller publishes where the bot chain actually stopped rather than the
   * bot-active state it was handed.
   */
  private async resumeDraftingAfterRestore(view: DraftPlayerView): Promise<DraftPlayerView> {
    if (!view.shared_stack || !view.seats.some((seat) => seat.is_bot)) return view;
    // `resolveBotPicks` dispatches on the PROCEDURE, which `initialize()` has
    // not fetched yet at this point — see `ensureProcedure`. Without this the
    // dispatch falls through to the `current_pack` loop, which is null for
    // every seat under this distribution, and the bot silently does not move.
    // CONTAINED, exactly as `replaceSeatWithBotInner` contains the same two
    // calls and for a sharper version of the same reason. `loadCardDatabaseForSharedStackBots`
    // fetches multiple megabytes over the network, so an offline reload or a
    // CDN blip throws here — and this throw would propagate out of
    // `restoreFromPersisted`, through `hostDraft`'s catch, which disposes the
    // pending host and rethrows. The snapshot is left untouched, still
    // describing a bot-active pod, so EVERY later attempt to re-host runs the
    // same failing path: one transient fetch failure would make an in-progress
    // draft permanently unhostable.
    //
    // Failing open costs only the bot's head start: the pod comes up with the
    // bot still to move, and the pick clock (Competitive) or a host control
    // recovers it. The engine also scores without a card database, degraded but
    // functional -- see `winston_decision_degrades_without_a_card_database` --
    // so there is nothing to fail closed FOR.
    try {
      const procedure = await this.ensureProcedure();
      await this.loadCardDatabaseForSharedStackBots(
        procedure.distribution,
        view.seats.filter((seat) => seat.is_bot).length,
      );
      await this.resolveBotPicks({ emit: false, persist: true });
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      this.emit({
        type: "error",
        message: `The pod was restored, but driving its bot seat failed: ${message}`,
      });
      return view;
    }
    return this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0));
  }

  /**
   * A recovered host is the first observer that knows its peers are gone. It
   * persists that absolute deadline before serving recovery, so another host
   * recovery cannot reset the grace clock. Snapshots from before this field
   * existed fail closed rather than guessing how much grace remained.
   */
  private armRecoveredGuestGrace(reconnectDeadlines: Record<number, number> | undefined): boolean {
    let changed = false;
    const now = Date.now();
    for (const seat of [...this.seatTokens.keys()]) {
      if (seat === 0 || this.expiredDisconnectedSeats.has(seat)) continue;
      if (reconnectDeadlines === undefined) {
        if (this.draftStarted) {
          this.expiredDisconnectedSeats.add(seat);
        } else {
          this.seatTokens.delete(seat);
          this.seatNames.delete(seat);
          this.perSeatWorkspaceSnapshots.delete(seat);
        }
        changed = true;
        continue;
      }

      const deadlineAt = reconnectDeadlines[seat] ?? now + this.gracePeriodMs;
      if (deadlineAt <= now) {
        this.reconnectDeadlines.delete(seat);
        if (this.draftStarted) {
          this.expiredDisconnectedSeats.add(seat);
        } else {
          this.seatTokens.delete(seat);
          this.seatNames.delete(seat);
          this.perSeatWorkspaceSnapshots.delete(seat);
        }
        changed = true;
        continue;
      }

      this.scheduleReconnectGrace(seat, deadlineAt);
      if (reconnectDeadlines[seat] === undefined) changed = true;
    }
    return changed;
  }

  /**
   * Old snapshots selected the lowest numbered seat as the settlement
   * authority, including bot seats. A bot cannot return a participant
   * settlement, so repair only the active human-versus-bot binding after the
   * restored engine view identifies its human participant. Completed and
   * future-round bindings intentionally retain their historical capability.
   */
  private rotateLegacyBotMatchAuthorities(view: DraftPlayerView): boolean {
    let changed = false;
    for (const pairing of view.pairings ?? []) {
      if (pairing.round !== view.current_round || pairing.status !== "InProgress") continue;

      const seatAIsBot = this.isBotSeatFromView(view, pairing.seat_a);
      const seatBIsBot = this.isBotSeatFromView(view, pairing.seat_b);
      if (seatAIsBot === seatBIsBot) continue;

      const binding = this.matchBindings.get(pairing.match_id);
      if (!binding || binding.round !== pairing.round) continue;

      const humanSeat = seatAIsBot ? pairing.seat_b : pairing.seat_a;
      const botSeat = seatAIsBot ? pairing.seat_a : pairing.seat_b;
      if (binding.matchAuthoritySeat !== botSeat) continue;

      this.matchBindings.set(pairing.match_id, { ...binding, matchAuthoritySeat: humanSeat });
      changed = true;
    }
    return changed;
  }

  /** Replays only write-ahead settlements that the restored draft still lacks. */
  private async recoverSettlementOutbox(view: DraftPlayerView): Promise<void> {
    for (const settlement of [...this.settlementOutbox.values()]) {
      const binding = this.matchBindings.get(settlement.binding.matchId);
      const pairing = view.pairings.find(
        (candidate) => candidate.match_id === settlement.binding.matchId,
      );
      if (!binding || !this.sameBinding(binding, settlement.binding) || !pairing) continue;
      if (pairing.status === "Pending" || pairing.status === "InProgress") {
        await this.reportMatchResult(settlement.binding.matchId, settlement.winnerSeat);
      }
      this.settlementReceipts.set(settlement.binding.matchId, {
        receiptId: settlement.receiptId,
        revision: settlement.binding.revision,
      });
      this.settlementOutbox.delete(settlement.receiptId);
    }
    await this.persistSessionStrict();
  }

  // ── Cleanup ────────────────────────────────────────────────────────

  dispose(): Promise<void> {
    if (this.disposal) return this.disposal;
    // Closing this synchronously is a write fence: `enqueuePersistSession` continuations
    // may already be queued, but none may snapshot or save after their host loses
    // ownership to a newer recovery using the same persistence ID.
    this.persistenceClosed = true;
    this.lifecycle = "closed";
    this.engineEpoch++;
    this.boundAdapter.retire?.();
    this.cancelDurabilityRetry();
    this.releaseInstalledStorage();
    const disposal = this.persistQueue;
    this.disposal = disposal;
    this.clearActiveTimer();
    this.closePreparedConnections();
    const unsubscribe = this.hostConnectionUnsub;
    this.hostConnectionUnsub = null;
    unsubscribe?.();
    for (const { timer } of this.disconnectedSeats.values()) {
      if (timer !== null) clearTimeout(timer);
    }
    this.disconnectedSeats.clear();
    this.deferredDisconnects.clear();
    this.clearOwedPublications();
    this.dispatchedIntergameCommands.clear();
    this.emittedBothSideboards.clear();
    this.pendingReceiptContinuationsPostSave.clear();
    this.pendingSharedStackPostSave = false;
    this.pendingBotTurnsPostSave = null;
    this.guestLandSuggestionReservations.clear();
    this.reconnectDeadlines.clear();
    this.bo3State.clear();
    this.matchDecks.clear();
    this.matchLaunches.clear();
    for (const session of this.guestSessions.values()) {
      session.close();
    }
    this.guestSessions.clear();
    this.listeners = [];
    this.retryTerminalClear();
    return disposal;
  }

  terminateDraft(): Promise<void> {
    if (this.terminalSettlement) return this.terminalSettlement;
    const terminal: Promise<void> = this.terminateOwnedDraft().then(() => {
      this.settleTerminalOutcome("deleted");
    }, (error: unknown) => {
      if (this.terminalSettlement === terminal) this.terminalSettlement = null;
      // A record another tab has taken over is not this host's to delete. Any
      // other block, such as a guest's command cut off by this end, is no reason
      // to stop trying.
      if (this.classifyOwnerWriteFailure(error) === "blocked") {
        this.terminalRetryStep = P2PDraftHost.DURABILITY_RETRY_DELAYS_MS.length;
        this.settleTerminalOutcome("takenOver");
      }
      this.retryTerminalClear();
      throw error;
    });
    this.terminalSettlement = terminal;
    return terminal;
  }

  /**
   * A rejected terminal clear keeps its storage owner and is tried again on the
   * schedule of a failed save, whether or not the page that asked for it is
   * still there. After the last try the owner is released, so the record it could
   * not delete can be opened again; until then a player's own Leave may still
   * end it. An end still under way comes back here itself if it fails.
   */
  private retryTerminalClear(): void {
    if (!this.terminalOwner || this.terminalSettlement || this.terminalRetryTimer !== null) return;
    const delay = P2PDraftHost.DURABILITY_RETRY_DELAYS_MS[this.terminalRetryStep];
    if (delay !== undefined) {
      this.terminalRetryStep++;
      this.terminalRetryTimer = setTimeout(() => {
        this.terminalRetryTimer = null;
        void this.terminateDraft().catch(() => {});
      }, delay);
    } else {
      this.releaseTerminalOwner(this.terminalOwner);
      this.settleTerminalOutcome("kept");
    }
  }

  private releaseTerminalOwner(owner: DraftHostSessionOwner): void {
    if (this.installedStorageOwner === owner) this.storage = null;
    releaseDraftHostSession(owner);
    this.terminalOwner = null;
  }

  private async terminateOwnedDraft(): Promise<void> {
    this.terminalOwner ??= this.installedStorageOwner;
    if (!this.terminalOwner && (this.lifecycle === "retired" || this.lifecycle === "blocked")) {
      throw new Error("Persistent draft host lacks storage rights");
    }
    // Fence queued non-terminal saves before awaiting guest notifications.
    this.persistenceClosed = true;
    for (const session of this.guestSessions.values()) {
      try {
        await session.send({ type: "draft_host_left", reason: "Host left the draft" });
      } catch (error) {
        // A disconnected guest cannot prevent notification of the remaining
        // guests or the terminal cleanup of the host's durable session.
        console.warn("[P2PDraftHost] termination notification failed:", error);
      }
    }
    await this.persistQueue;
    if (this.persistenceId) {
      try {
        await this.clearOwnedSnapshot();
      } catch (error) {
        this.blockOnOwnerWriteFailure(error);
        throw error;
      }
    }
    if (this.terminalOwner) this.releaseTerminalOwner(this.terminalOwner);
    void this.cleanupServerBackup();
    await this.dispose();
    try {
      this.hostPeer.destroy();
    } catch { /* best-effort */ }
  }

  // ── Helpers ────────────────────────────────────────────────────────

  private firstOpenSeat(): number | null {
    for (let i = 1; i < this.podSize; i++) {
      if (!this.seatTokens.has(i)) return i;
    }
    return null;
  }

  private occupiedSeatCount(): number {
    // Host (seat 0) + connected guests
    return 1 + this.seatTokens.size - (this.seatTokens.has(0) ? 0 : 0);
  }

  private buildSeatPublicViews(): SeatPublicView[] {
    const seats: SeatPublicView[] = [];
    for (let i = 0; i < this.podSize; i++) {
      seats.push({
        seat_index: i,
        display_name: this.seatNames.get(i) ?? "",
        is_bot: false,
        connected: i === 0 || this.guestSessions.has(i),
        has_submitted_deck: false,
        pick_status: "NotDrafting",
        active_pack_count: 0,
        // A LOBBY seat, before `StartDraft` exists to deal anything: nobody has
        // drafted a card yet, so this is 0 for the same reason the two fields
        // above it are their own "nothing is happening" values. Every drafting
        // view is engine-built and carries the real count.
        drafted_card_count: 0,
        face_up_draft_cards: [],
      });
    }
    return seats;
  }

  private buildLobbyView(): DraftPlayerView {
    // A null procedure means `buildLobbyView` ran before `initialize()`, which
    // is a programming error. Throw rather than default: a silent 40-card
    // fallback would advertise the CR 100.2b limited floor for a CR 903.13f(1)
    // 60-card format — exactly the class of defect the procedure read exists to
    // prevent.
    if (!this.procedure || !this.lobbyMetadata) {
      throw new Error("P2PDraftHost.buildLobbyView called before initialize()");
    }
    const {
      source,
      pack_count: packCount,
      pack_set_codes: packSetCodes,
      pick_clock: pickClock,
    } = this.lobbyMetadata;
    return {
      status: "Lobby",
      kind: this.kind,
      source,
      launch_capability: this.procedure.launch_capability,
      // From the SAME engine-published procedure as the capability above, so a
      // lobby view answers "is this a shared-stack pod" exactly as every
      // drafting view does.
      distribution: this.procedure.distribution,
      commanders_required: this.procedure.commanders_required,
      current_pack_number: 0,
      pick_number: 0,
      pass_direction: "Left",
      current_pack: null,
      // 0, not `procedure.cards_per_pick`: this mirrors exactly what
      // `filter_for_player` publishes for a seat with no pending pack. A
      // placeholder that disagrees with the real view is the [G6] defect class
      // this run has already paid for once.
      required_pick_count: 0,
      pick_selection_mode: this.procedure?.pick_selection_mode ?? "Direct",
      pool: [],
      draft_effects: [],
      pool_groups: EMPTY_DRAFT_POOL_GROUPS,
      seats: this.buildSeatPublicViews(),
      // NOT a `DraftProcedure` axis — the struct carries no pack-size field, so
      // this is a POOL property (`set_cards_per_pack` for a set pool,
      // `settings.cards_per_pack` for a cube), wrong for all five kinds equally
      // rather than wrong for CommanderDraft. This is a pre-draft placeholder
      // view that the real session view replaces once the draft starts; not a
      // missed kind-derived hardcode.
      cards_per_pack: LOBBY_PLACEHOLDER_CARDS_PER_PACK,
      // Mirrors what `filter_for_player` publishes for a session that has
      // opened nothing: `pack_size_sequence()` falls back to the uniform
      // `cards_per_pack` for every pack, and the lobby's own `cards_per_pack`
      // above is that uniform value. Sized to `packCount` so Cube overrides
      // and non-3-pack kinds agree with `pack_count`.
      pack_sizes: Array<number>(packCount).fill(
        LOBBY_PLACEHOLDER_CARDS_PER_PACK,
      ),
      // Engine-projected via `draft_lobby_metadata` -> `visible_pack_set_codes_for_source`.
      pack_set_codes: [...packSetCodes],
      // Zeroes, for the same reason the scalar below is 0: there is no
      // engine-derived step count to publish before a session exists, and 0 is
      // a value no reachable producer emits. Sized to `packCount` so the array
      // agrees with `pack_count`.
      pack_pick_steps: Array<number>(packCount).fill(0),
      // 0, not a step count: the lobby host has no session, and its own
      // `cards_per_pack` above is a POOL placeholder rather than a config
      // value — so there is no engine-derived answer to publish here. Deriving
      // one from `procedure.cards_per_pick` is refused: that is a second
      // authority for CR 903.13b's step rule in the display layer, the same
      // defect class as the seat-count literal this commit deletes above. `0`
      // is the one value no reachable producer publishes -- every path that
      // fills `DraftConfig.cards_per_pack` supplies at least 1 (an MTGJSON
      // slot-count sum, or the cube panel's clamped `min={1}`), so steps >= 1
      // -- and it therefore cannot be read as an engine answer. It is wrong
      // for all five kinds equally rather than right for four and wrong for
      // CommanderDraft.
      //
      // Note which precedent applies: `required_pick_count: 0` above justifies
      // its `0` as a value production DOES emit (a seat with no pending pack).
      // That ground does not transfer — there is no production state that
      // yields 0 steps. The ground here is `cards_per_pack`'s: an acknowledged
      // placeholder, wrong uniformly rather than kind-selectively.
      pick_steps_per_pack: 0,
      pack_count: packCount,
      min_deck_size: this.procedure.min_deck_size,
      addable_cards: ["Plains", "Island", "Swamp", "Mountain", "Forest"],
      timer_remaining_ms: null,
      standings: [],
      current_round: 0,
      next_pairing_round: 1,
      tournament_format: this.tournamentFormat,
      pod_policy: this.podPolicy,
      pick_clock: pickClock,
      post_draft_play: this.procedure.post_draft_play,
      pairings: [],
      match_config: this.procedure.match_config,
    };
  }

  /** Get the host's current view. */
  async getHostView(): Promise<DraftPlayerView> {
    return this.readInstalled(async () =>
      this.draftStarted
        ? this.awaitAdmittedHostView(() => this.adapter.getViewForSeat(0))
        : this.admittedLobbyView(),
    );
  }

  /** Whether the draft pod is full. */
  get isFull(): boolean {
    this.assertSynchronousDurableRead();
    return this.firstOpenSeat() === null;
  }

  /** Whether the draft has started. */
  get isStarted(): boolean {
    this.assertSynchronousDurableRead();
    return this.draftStarted;
  }

  /** Whether the draft is paused. */
  get isPaused(): boolean {
    this.assertSynchronousDurableRead();
    return this.paused;
  }

  /** The active timer type, if any. */
  get activeTimerContext(): "pick" | "sideboard" | "playdraw" | null {
    this.assertSynchronousDurableRead();
    return this.timerContext;
  }
}

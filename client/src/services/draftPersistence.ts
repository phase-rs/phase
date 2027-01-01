/**
 * Draft-specific persistence for P2P tournament sessions.
 *
 * Separate from `gamePersistence.ts` (which handles engine GameState)
 * because draft session data has a different shape and lifecycle:
 * - Host persists the full DraftSession JSON + seat tokens after every mutation (P2P-05)
 * - Guest persists the draft token at pod join time (P2P-04)
 *
 * Both use IndexedDB via idb-keyval for the same reasons as game persistence:
 * draft sessions can be large (8 players x 42 cards each = significant JSON).
 */

import { createStore, del, get, promisifyRequest, set, setMany } from "idb-keyval";

import { DRAFT_KINDS } from "../adapter/draft-adapter";
import type { DraftKind, DraftStatus, MultiplayerDraftSettings, PoolInput } from "../adapter/draft-adapter";
import {
  isPlainRecord,
  validateWorkspaceState,
  type DraftWorkspaceState,
} from "../components/draft/workspace/types";
import { isDraftRoomLaunchForSeat, validateAcceptedDraftDeckOwner, validateDraftDeckExactIntent, validateDraftDeckSubmission } from "../network/draftProtocol";
import type { AcceptedDraftDeckOwner, DraftDeckExactIntent, DraftMatchBinding, DraftMatchLaunch, DraftMatchSettlement } from "../network/draftProtocol";
import { parseRoomCode } from "../network/connection";
import { parseWebSocketUrl } from "../config/multiplayerServer";
import { ACTIVE_DRAFT_GUEST_KEY, ACTIVE_DRAFT_POD_KEY } from "../constants/storage";
import {
  runCrossTabTransaction,
  type CrossTabResource,
  type CrossTabTxnFailure,
  type CrossTabTxnOutcome,
  type RestoreRecordedRule,
} from "./crossTabTransaction";
import type { DraftIntergameCommand } from "./intergameCommandLedger";
import { sameFullSessionKey } from "./fullSessionKey";
import type { FullSessionKey } from "./multiplayerSession";

export type { PoolInput } from "../adapter/draft-adapter";

// ── Types ──────────────────────────────────────────────────────────────

/**
 * Persisted snapshot of a P2P draft host session.
 *
 * Written after every authoritative mutation (guest join, pick, deck submit,
 * kick) so a crashed/reloaded host can restore the draft pod.
 */
export interface PersistedDraftHostSession {
  persistenceId: string;
  roomCode: string;
  kind: Exclude<DraftKind, "Quick">;
  podSize: number;
  hostDisplayName: string;
  tournamentFormat: "Swiss" | "SingleElimination";
  podPolicy: "Competitive" | "Casual";
  /** Optional multiplayer draft settings captured at pod setup. */
  draftSettings?: MultiplayerDraftSettings;
  /** Seat index -> token. */
  seatTokens: Record<number, string>;
  /** Seat index -> display name. */
  seatNames: Record<number, string>;
  /** Tokens that were kicked — refused on reconnect. */
  kickedTokens: string[];
  /** Absolute reconnect deadline by seat. An absent field is legacy and cannot
   * safely establish a new recovery window. */
  reconnectDeadlines?: Record<number, number>;
  /** Seats whose reconnect grace elapsed while this host owned the pod. */
  expiredDisconnectedSeats?: number[];
  /** Whether StartDraft has been applied. */
  draftStarted: boolean;
  /** Host intent is separate from effective disconnect-induced pausing. */
  manualPause?: boolean;
  /** Draft code for display/identification. */
  draftCode: string;
  /** Serialized DraftSession JSON from draft-wasm. Null if draft hasn't started. */
  draftSessionJson: string | null;
  /** Pool source for re-initialization on resume (Set pool JSON or Cube list + settings). */
  poolInput: PoolInput;
  /** Pod-issued match capabilities, retained across host recovery. */
  matchBindings?: DraftMatchBinding[];
  /** Result receipts are written before the draft reducer observes them. */
  settlementOutbox?: DraftMatchSettlement[];
  settlementReceipts?: Array<{ matchId: string; receiptId: string; revision: number }>;
  /** Write-ahead Bo3 commands survive recovery without becoming replayable. */
  intergameCommands?: DraftIntergameCommand[];
  /** Host-owned intergame phase data; required to reject stale recovery writes. */
  bo3State?: Array<{
    matchId: string;
    seatA: number;
    seatB: number;
    submittedA: boolean;
    submittedB: boolean;
    loserSeat: number | null;
    gameNumber: number;
    score: { p0_wins: number; p1_wins: number; draws: number };
    /** Current deck partitions, used by the authoritative timeout default. */
    decks?: Array<{
      seat: number;
      main: Array<{ name: string; count: number }>;
      sideboard: Array<{ name: string; count: number }>;
    }>;
  }>;
  launchDigests?: Array<{ matchId: string; seat: number; digest: string }>;
  /** Full immutable launch records let a recovered host issue timeout commands
   * through the same launch-bound intergame ledger. */
  matchLaunches?: Array<{ matchId: string; seat: number; launch: DraftMatchLaunch }>;
  /** Durable idempotency ledger for participant deck-submission retries. */
  acceptedDeckOwners?: AcceptedDraftDeckOwner[];
  deckSubmissionReceipts?: Array<{
    seat: number;
    submissionId: string;
    payloadFingerprint: string;
    /** Absent in snapshots written before receipts retained their own revision. */
    acceptedRevision?: number;
  }>;
  /** Complete, validated workspace state per authoritative seat. */
  perSeatWorkspaceSnapshots?: Record<number, DraftWorkspaceState>;
  /**
   * Committed generation of this record, stamped by storage on every write and
   * never by the host. An absent field is the oldest generation.
   */
  generation?: number;
}

/**
 * Persisted guest token for draft reconnection.
 *
 * Saved at pod join time (P2P-04) so a guest whose tab crashes can
 * reopen and rejoin their seat.
 */
export interface PersistedDraftGuestSession {
  hostPeerId: string;
  draftToken: string;
  seatIndex: number;
  draftCode: string;
  /** Bound to the non-secret recovery pointer before reconnect is attempted. */
  roomCode: string;
  displayName: string;
  timestamp: number;
  /**
   * Non-secret name this private record shares with its public pointer.
   * Absent on a record written before records carried one; never written empty.
   */
  capabilityId?: string;
}

/** A participant-owned deck submission retained until the host acknowledges it. */
export interface PersistedDraftDeckSubmission extends DraftDeckExactIntent {
  hostPeerId: string;
  /** Display identity captured at submit time; it can change from lobby pending. */
  draftCode: string;
  /** Stable pod route, unlike the draft code generated at draft start. */
  roomCode: string;
  /** Capability identity prevents reusing an outbox after a seat is reissued. */
  draftToken: string;
  submissionId: string;
  mainDeck: string[];
  /**
   * CR 903.3: the commander designation this submission carried. Persisted
   * because `draft_submit_deck` REQUIRES it (draft protocol 17) — a reconnect
   * replay that omitted it would be refused by `validateSubmitDeck` on the
   * host, and `draftPeerSession`'s decode `.catch` would drop the frame
   * silently rather than surfacing an error.
   */
  commanders: string[];
  companion?: string | null;
  timestamp: number;
}

/** A non-secret, validated route back to a guest's persisted capability. */
export interface ActiveDraftGuestMeta {
  roomCode: string;
  displayName: string;
  hostPeerId: string;
  timestamp: number;
  /**
   * Non-secret name of the private record this pointer leads to. Absent on a
   * pointer written before records carried one; never written empty.
   */
  capabilityId?: string;
}

/** Stable identity of a guest recovery locator read from local storage. */
export interface ActiveDraftGuestMetaCapture {
  roomCode: string;
  displayName: string;
  hostPeerId: string;
  timestamp: number;
  /** Null for a pointer without a name. */
  capabilityId: string | null;
}

/**
 * One guest's durable recovery capability: the secret host-issued token and
 * the non-secret name its private record and public pointer share. The name is
 * null only for records written before records carried one.
 */
export interface DraftGuestCapability {
  readonly hostPeerId: string;
  readonly draftToken: string;
  readonly roomCode: string;
  readonly displayName: string;
  readonly capabilityId: string | null;
}

/** The fields that decide which stored private record a token owns. */
export type DraftGuestCapabilityOwner = Omit<DraftGuestCapability, "capabilityId">;

/** The fields that decide which stored deck outbox a token owns. */
export type DraftDeckSubmissionOwner = Pick<DraftGuestCapability, "hostPeerId" | "roomCode" | "draftToken">;

/** Non-mutating classification for guest recovery callers. */
export type ActiveDraftGuestLoadResult =
  | { type: "absent" }
  | { type: "invalid"; capture: ActiveDraftGuestMetaCapture | null }
  | { type: "present"; meta: ActiveDraftGuestMeta; capture: ActiveDraftGuestMetaCapture };

/** Which side of a server-hosted draft a native seat took when it was opened. */
export type NativeDraftParticipant = "host" | "guest";

/**
 * The secret half of a native draft seat's recovery capability, kept in
 * IndexedDB under its own name so no other seat's write can replace it.
 */
export interface NativeDraftCapabilityRecord {
  capabilityId: string;
  /** Canonical, as `canonicalNativeDraftEndpoint` returns it. */
  endpoint: string;
  draftCode: string;
  playerToken: string;
  seatIndex: number;
  participant: NativeDraftParticipant;
  timestamp: number;
  /**
   * The seat's current match, present only while one is held: from the
   * attachment that sent it until that match's terminal delivery is
   * acknowledged or a later attachment replaces it, or the record
   * itself ends; a terminal bootstrap that answers none keeps it.
   */
  matchCredential?: NativeDraftMatchCredential;
}

/** One match lifetime of a native seat and the Full player token its attachment sent for it. */
export interface NativeDraftMatchCredential {
  fullKey: FullSessionKey;
  fullToken: string;
}

/**
 * The non-secret route back to a native seat's private record. It shares the
 * guest pointer's key, told apart by its `transport` tag, and never carries
 * the seat token.
 */
export interface ActiveNativeDraftPointer {
  transport: "native";
  capabilityId: string;
  endpoint: string;
  draftCode: string;
  seatIndex: number;
  participant: NativeDraftParticipant;
  timestamp: number;
}

/** The exact stored text of a native pointer, as a reader saw it. */
export interface NativeDraftPointerCapture {
  raw: string;
}

/**
 * Non-mutating classification of the native pointer. A well-formed pointer
 * older than the guest window is `lapsed`, not `invalid`: the private record it
 * names stays valid while the server holds the seat, so a long Review stays
 * recoverable through it.
 */
export type ActiveNativeDraftLoadResult =
  | { type: "absent" }
  | { type: "invalid"; capture: NativeDraftPointerCapture }
  | { type: "present"; pointer: ActiveNativeDraftPointer; capture: NativeDraftPointerCapture }
  | { type: "lapsed"; pointer: ActiveNativeDraftPointer; capture: NativeDraftPointerCapture };

/** Non-mutating classification of the private record a native pointer names. */
export type NativeDraftCapabilityLoadResult =
  | { type: "absent" }
  | { type: "invalid" }
  | { type: "mismatch" }
  | { type: "present"; record: NativeDraftCapabilityRecord }
  | { type: "readFailure"; error: unknown };

/** What an exact clear of one native capability matches on. */
export interface NativeDraftCapabilityHold {
  readonly capabilityId: string;
  readonly endpoint: string;
  readonly draftCode: string;
  readonly playerToken: string;
}

/**
 * The native seat a pending command record belongs to. `endpoint` is the
 * canonical form of the adapter's server URL, or null when it has none: no
 * record can then be saved or read for it.
 */
export interface NativeDraftCommandSeat {
  readonly endpoint: string | null;
  readonly draftCode: string;
  readonly seatIndex: number;
  readonly playerToken: string;
}

/**
 * One native draft action as its seat saved it before its first send: the
 * stream generation and request id it was sent under, and the exact frame
 * text, which is resent and never rebuilt.
 */
export interface NativeDraftCommand extends NativeDraftCommandSeat {
  readonly generation: number;
  readonly requestId: number;
  readonly frame: string;
}

/**
 * The stored form of a seat's one pending command, kept under its seat
 * (endpoint, draft code and seat index), so every tab of the seat shares it.
 * Its `timestamp` records the save; the record's age never makes it stale,
 * since only the server's answer to the command settles it.
 */
export interface PendingNativeDraftCommand extends NativeDraftCommand {
  readonly endpoint: string;
  readonly timestamp: number;
}

/** Non-mutating classification of a seat's pending command record. */
export type PendingNativeDraftCommandLoadResult =
  | { type: "absent" }
  | { type: "invalid" }
  | { type: "present"; record: PendingNativeDraftCommand }
  | { type: "readFailure"; error: unknown };

export type ActiveDraftPodPhase =
  | "lobby"
  | "drafting"
  | "review"
  | "deckbuilding"
  | "pairing"
  | "matchInProgress"
  | "complete";

export interface ActiveDraftPodMeta {
  id: string;
  roomCode: string;
  kind: Exclude<DraftKind, "Quick">;
  podSize: number;
  hostDisplayName: string;
  tournamentFormat: "Swiss" | "SingleElimination";
  podPolicy: "Competitive" | "Casual";
  phase: ActiveDraftPodPhase;
  pickCount: number;
  updatedAt: number;
}

/** Stable identity captured before an asynchronous resume attempt. */
export interface ActiveDraftPodMetaCapture {
  id: string;
  roomCode: string;
  updatedAt: number;
}

export type ActiveDraftPodLoadResult =
  | { type: "absent" }
  | { type: "invalid"; capture: ActiveDraftPodMetaCapture | null }
  | { type: "present"; meta: ActiveDraftPodMeta; capture: ActiveDraftPodMetaCapture };

export type PersistedDraftHostSessionState = "live" | "terminal" | "invalid";

/**
 * Host recovery must keep absence, malformed storage, terminal history and an
 * IndexedDB failure distinct.  In particular, a read failure keeps the saved
 * record for a source-bound retry and does not authorize locator cleanup.
 * The loader reads a saved draft session only for its status; whether the
 * draft engine can restore it is the engine's own check. The loader returns
 * the parsed session and keeps no unparsed copy.
 */
export type DraftHostSessionLoadResult =
  | { type: "absent" }
  | { type: "invalid" }
  | { type: "terminal"; session: PersistedDraftHostSession }
  | { type: "admitted"; session: PersistedDraftHostSession }
  | { type: "readFailure"; error: unknown };

const PERSISTED_DRAFT_STATUS: Record<DraftStatus, PersistedDraftHostSessionState> = {
  Lobby: "live",
  Drafting: "live",
  Review: "live",
  Paused: "live",
  Deckbuilding: "live",
  Pairing: "live",
  MatchInProgress: "live",
  RoundComplete: "live",
  Complete: "terminal",
  Abandoned: "invalid",
};

// ── Store ──────────────────────────────────────────────────────────────

const DRAFT_HOST_PREFIX = "phase-draft-host:";
const DRAFT_GUEST_PREFIX = "phase-draft-guest:";
const DRAFT_SETTLEMENT_PREFIX = "phase-draft-settlement:";
const DRAFT_ROOM_LAUNCH_PREFIX = "phase-draft-room-launch:";
const DRAFT_INTERGAME_PREFIX = "phase-draft-intergame:";
const DRAFT_DECK_SUBMISSION_PREFIX = "phase-draft-deck-submission:";
const NATIVE_DRAFT_CAPABILITY_PREFIX = "phase-native-draft-capability:";
const NATIVE_DRAFT_COMMAND_PREFIX = "phase-native-draft-command:";
const HOST_SESSION_TTL_MS = 24 * 60 * 60 * 1000;
/** Guest token TTL — 4 hours matches the game session TTL. */
const GUEST_SESSION_TTL_MS = 4 * 60 * 60 * 1000;

export type RecoverableDraftRoomLaunch = Extract<DraftMatchLaunch, { type: "HumanHost" | "HumanGuest" }>;

export function draftMatchGameId(launch: DraftMatchLaunch): string {
  const room = launch.type === "Bot" ? undefined : launch.roomAdmission?.binding;
  return room
    ? `draft-match-${[room.match.podId, room.lifetime, launch.matchId].map(encodeURIComponent).join(":")}`
    : `draft-match-${launch.matchId}`;
}

export function isDraftRoomLaunchForRoute(
  launch: DraftMatchLaunch,
  gameId: string,
  seat: number,
): launch is RecoverableDraftRoomLaunch {
  return isDraftRoomLaunchForSeat(launch, seat) && gameId === draftMatchGameId(launch);
}

export async function saveDraftRoomLaunch(
  owner: PersistedDraftGuestSession,
  gameId: string,
  launch: RecoverableDraftRoomLaunch,
): Promise<void> {
  if (!owner.capabilityId || !launch.roomAdmission || !isDraftRoomLaunchForRoute(launch, gameId, owner.seatIndex)) {
    throw new Error("Draft room launch does not match the retained seat");
  }
  const key = `${DRAFT_ROOM_LAUNCH_PREFIX}${owner.capabilityId}:${gameId}`;
  const lifetime = launch.roomAdmission.binding.lifetime;
  await setMany([
    [key, lifetime],
    [`${key}:${lifetime}`, { draftToken: owner.draftToken, launch, timestamp: Date.now() }],
  ], getDraftStore());
}

export async function loadDraftRoomLaunch(
  owner: Pick<PersistedDraftGuestSession, "capabilityId" | "draftToken" | "seatIndex">,
  gameId: string,
): Promise<RecoverableDraftRoomLaunch | null> {
  if (!owner.capabilityId) return null;
  const key = `${DRAFT_ROOM_LAUNCH_PREFIX}${owner.capabilityId}:${gameId}`;
  const lifetime = await get<unknown>(key, getDraftStore());
  if (!isNonEmptyString(lifetime)) return null;
  const record = await get<{ draftToken: string; launch: RecoverableDraftRoomLaunch; timestamp: number }>(
    `${key}:${lifetime}`, getDraftStore(),
  );
  return record && record.draftToken === owner.draftToken
    && Date.now() - record.timestamp <= GUEST_SESSION_TTL_MS
    && record.launch?.roomAdmission?.binding.lifetime === lifetime
    && isDraftRoomLaunchForRoute(record.launch, gameId, owner.seatIndex)
    ? record.launch : null;
}

export async function clearDraftRoomLaunch(
  owner: Pick<PersistedDraftGuestSession, "capabilityId">, gameId: string, lifetime: string,
): Promise<void> {
  if (owner.capabilityId) {
    const key = `${DRAFT_ROOM_LAUNCH_PREFIX}${owner.capabilityId}:${gameId}`;
    await del(`${key}:${lifetime}`, getDraftStore());
    await removeDraftRecordIf(key, (value) => value === lifetime);
  }
}

let _store: ReturnType<typeof createStore> | undefined;

export function getDraftStore(): ReturnType<typeof createStore> {
  if (!_store) {
    _store = createStore("phase-draft-session", "phase-draft-session");
  }
  return _store;
}

// ── Host Persistence ───────────────────────────────────────────────────

declare const hostReservationBrand: unique symbol;
declare const hostOwnerBrand: unique symbol;
declare const hostTransferBrand: unique symbol;

export interface DraftHostSessionReservation {
  readonly [hostReservationBrand]: true;
}

export interface DraftHostSessionOwner {
  readonly [hostOwnerBrand]: true;
}

export interface DraftHostSessionRollback {
  commit(): DraftHostSessionOwner | null;
  block(error: unknown): void;
}

export interface DraftHostSessionTransfer {
  readonly [hostTransferBrand]: true;
  save(snapshot: PersistedDraftHostSession): Promise<void>;
  clear(): Promise<void>;
  commit(): DraftHostSessionOwner;
  checkpoint(): DraftHostSessionLoadResult;
  assertReady(): void;
  /**
   * Lands the staged write (if any) through the one conditional write.
   * `beforeLand` runs synchronously inside that write's decision, once the
   * write is certain to land; it is the point of no return for the caller.
   * A `landingMark` (the predecessor token of the locator publication this
   * record lands for) is written as the landing mark with a landing put.
   * Rejects with {@link DraftHostRecordConflictError} when the stored record is
   * no longer the checkpoint.
   */
  promote(beforeLand: () => void, landingMark?: string | null): Promise<void>;
  prepareRollback(): Promise<DraftHostSessionRollback>;
  rollback(): Promise<DraftHostSessionOwner | null>;
}

type HostStorageAuthority =
  | { type: "installed"; owner: DraftHostSessionOwner | null }
  | {
      type: "transfer";
      transfer: DraftHostSessionTransfer;
      reservation: DraftHostSessionReservation;
      predecessor: DraftHostSessionOwner | null;
    }
  | { type: "blocked"; checkpoint: unknown };

interface HostStorageLane {
  readonly key: string;
  tail: Promise<void>;
  pending: number;
  readonly reservations: Set<DraftHostSessionReservation>;
  authority: HostStorageAuthority;
  /** The stamp of the record this lane's installed owner last saw committed. */
  record: HostRecordStamp;
}

/** What a host record key holds, as far as writers need to compare it. */
type HostRecordStamp =
  | { type: "absent" }
  | { type: "record"; generation: number }
  | { type: "unreadable" };

/** A write that found a record other than the one its writer last committed. */
export class DraftHostRecordConflictError extends Error {
  constructor() {
    super("Draft host record changed since it was last committed");
    this.name = "DraftHostRecordConflictError";
  }
}

type HostRecordWrite =
  | { type: "put"; snapshot: PersistedDraftHostSession }
  | { type: "delete" };

function hostRecordStamp(stored: unknown): HostRecordStamp {
  if (stored === undefined || stored === null) return { type: "absent" };
  if (!isRecord(stored)) return { type: "unreadable" };
  if (stored.generation === undefined) return { type: "record", generation: 0 };
  return isPositiveSafeInteger(stored.generation)
    ? { type: "record", generation: stored.generation }
    : { type: "unreadable" };
}

function stampsMatch(expected: HostRecordStamp, actual: HostRecordStamp): boolean {
  switch (expected.type) {
    case "absent":
      return actual.type === "absent";
    case "record":
      return actual.type === "record" && actual.generation === expected.generation;
    case "unreadable":
      return false;
  }
}

/**
 * The one authority for writing the host record: the compare and the write are
 * one read-write transaction. `expected` is the stamp the writer last
 * committed, or `"stored"` for a writer that holds none and carries whatever
 * is stored forward. Resolves with the stamp the key holds afterwards, or null
 * when the stored record did not match and nothing was changed. A put stamps
 * one generation above the expectation; a delete also matches an absent key.
 * `write` may be a thunk read inside the decision, so a caller can stage the
 * write until the moment it lands. `beforeLand` runs inside the decision on
 * every path that goes on to put or delete (including a delete over an absent
 * key) and on no path that keeps the record; if it throws, nothing is written.
 * A put with a `landingMark` writes it as the landing mark in the same
 * transaction.
 */
async function writeHostRecordIf(
  key: string,
  expected: HostRecordStamp | "stored",
  planned: HostRecordWrite | (() => HostRecordWrite),
  beforeLand?: () => void,
  landingMark: string | null = null,
): Promise<HostRecordStamp | null> {
  let result: HostRecordStamp | null = null;
  await mutateDraftRecordIf(key, (stored) => {
    result = null;
    const actual = hostRecordStamp(stored);
    if (actual.type === "unreadable") return { type: "keep" };
    const write = typeof planned === "function" ? planned() : planned;
    // A delete of an already-absent key has nothing to protect.
    const deleteOfAbsent = write.type === "delete" && actual.type === "absent";
    if (!deleteOfAbsent && expected !== "stored" && !stampsMatch(expected, actual)) {
      return { type: "keep" };
    }
    beforeLand?.();
    if (write.type === "delete") {
      result = { type: "absent" };
      return { type: "delete" };
    }
    const value: Record<string, unknown> = { ...write.snapshot };
    delete value.generation;
    if (expected === "stored") {
      if (actual.type === "record" && actual.generation > 0) value.generation = actual.generation;
      result = { type: "record", generation: actual.type === "record" ? actual.generation : 0 };
    } else {
      const base = expected.type === "record" ? expected.generation : 0;
      const generation = base + 1;
      value.generation = generation;
      result = { type: "record", generation };
    }
    return landingMark
      ? { type: "put", value, beside: { key: ACTIVE_DRAFT_POD_LANDING_KEY, value: landingMark } }
      : { type: "put", value };
  });
  return result;
}

const hostStorageLanes = new Map<string, HostStorageLane>();
const hostReservations = new WeakMap<DraftHostSessionReservation, HostStorageLane>();
const hostOwners = new WeakMap<DraftHostSessionOwner, HostStorageLane>();

function hostStorageLane(id: string): HostStorageLane {
  const key = DRAFT_HOST_PREFIX + id;
  let lane = hostStorageLanes.get(key);
  if (!lane) {
    lane = {
      key,
      tail: Promise.resolve(),
      pending: 0,
      reservations: new Set(),
      authority: { type: "installed", owner: null },
      record: { type: "absent" },
    };
    hostStorageLanes.set(key, lane);
  }
  return lane;
}

function captureHostSnapshot(
  lane: HostStorageLane,
  snapshot: PersistedDraftHostSession,
): PersistedDraftHostSession {
  if (lane.key !== DRAFT_HOST_PREFIX + snapshot.persistenceId) {
    throw new Error("Draft host snapshot does not match its storage owner");
  }
  return structuredClone(snapshot);
}

function pruneHostStorageLane(lane: HostStorageLane): void {
  if (
    lane.pending === 0
    && lane.reservations.size === 0
    && lane.authority.type === "installed"
    && lane.authority.owner === null
    && hostStorageLanes.get(lane.key) === lane
  ) {
    hostStorageLanes.delete(lane.key);
  }
}

function enqueueHostStorage<T>(
  lane: HostStorageLane,
  operation: () => Promise<T>,
): Promise<T> {
  lane.pending++;
  const task = lane.tail.then(async () => {
    try {
      return await operation();
    } finally {
      lane.pending--;
      pruneHostStorageLane(lane);
    }
  });
  lane.tail = task.then(() => undefined, () => undefined);
  return task;
}

function installHostStorageOwner(lane: HostStorageLane): DraftHostSessionOwner {
  const owner = Object.freeze({}) as DraftHostSessionOwner;
  hostOwners.set(owner, lane);
  lane.authority = { type: "installed", owner };
  return owner;
}

function withHostStorageOwner<T>(
  owner: DraftHostSessionOwner,
  operation: (lane: HostStorageLane) => Promise<T>,
): Promise<T> {
  const lane = hostOwners.get(owner);
  if (!lane) return Promise.reject(new Error("Stale draft host storage owner"));
  return enqueueHostStorage(lane, async () => {
    if (lane.authority.type === "blocked") {
      throw new Error("Blocked draft host storage authority");
    }
    if (lane.authority.type !== "installed" || lane.authority.owner !== owner) {
      throw new Error("Stale draft host storage owner");
    }
    return operation(lane);
  });
}

function classifyDraftHostSession(raw: unknown): DraftHostSessionLoadResult {
  // IndexedDB deletion is represented by a nullish read.  Falsy values are
  // still values: they must pass through the structural classifier so a
  // corrupt `false`, `0`, or empty string cannot take the absent/guest
  // fallback route by truthiness.
  if (raw === undefined || raw === null) return { type: "absent" };
  if (!isPersistedDraftHostSession(raw)) return { type: "invalid" };
  const s = raw;

  const snapshots: Record<number, DraftWorkspaceState> = {};
  if (s.perSeatWorkspaceSnapshots !== undefined) {
    if (!isPlainRecord(s.perSeatWorkspaceSnapshots)) return { type: "invalid" };
    const rawSnapshots = s.perSeatWorkspaceSnapshots as unknown as Record<PropertyKey, unknown>;
    for (const key of Reflect.ownKeys(rawSnapshots)) {
      if (
        typeof key !== "string"
        || !Object.prototype.propertyIsEnumerable.call(rawSnapshots, key)
      ) {
        return { type: "invalid" };
      }
      const seat = Number(key);
      if (!Number.isSafeInteger(seat) || seat < 0 || String(seat) !== key) return { type: "invalid" };
      const snapshot = validateWorkspaceState(rawSnapshots[key]);
      if ("error" in snapshot) return { type: "invalid" };
      snapshots[seat] = snapshot;
    }
  }

  const session = { ...s, perSeatWorkspaceSnapshots: snapshots };

  const state = persistedDraftHostSessionState(session);
  if (state === "invalid") return { type: "invalid" };
  if (state === "terminal") return { type: "terminal", session };
  return { type: "admitted", session };
}

export function reserveDraftHostSession(id: string): DraftHostSessionReservation {
  const lane = hostStorageLane(id);
  const reservation = Object.freeze({}) as DraftHostSessionReservation;
  hostReservations.set(reservation, lane);
  lane.reservations.add(reservation);
  return reservation;
}

function assertHostStorageTransferReady(
  lane: HostStorageLane,
  reservation: DraftHostSessionReservation,
  expectedInstalled: DraftHostSessionOwner | null,
): void {
  if (lane.authority.type === "blocked") {
    throw new Error("Blocked draft host storage authority");
  }
  if (
    !lane.reservations.has(reservation)
    || lane.authority.type !== "installed"
    || lane.authority.owner !== expectedInstalled
  ) {
    throw new Error("Stale draft host reservation or installed owner");
  }
}

export function prepareDraftHostSessionTransfer(
  reservation: DraftHostSessionReservation,
  expectedInstalled: DraftHostSessionOwner | null,
): Promise<DraftHostSessionTransfer> {
  const lane = hostReservations.get(reservation);
  if (!lane) return Promise.reject(new Error("Stale draft host reservation"));
  return new Promise<DraftHostSessionTransfer>((resolveResult, rejectResult) => {
    void enqueueHostStorage(lane, async () => {
      try {
        assertHostStorageTransferReady(lane, reservation, expectedInstalled);
        const checkpoint = await get<unknown>(lane.key, getDraftStore());
        assertHostStorageTransferReady(lane, reservation, expectedInstalled);

        // A predecessor that still holds the record must find the stamp it
        // committed; otherwise another context has written since, and this
        // transfer would launder that newer record as its own checkpoint.
        const checkpointStamp = hostRecordStamp(checkpoint);
        if (expectedInstalled !== null && !stampsMatch(lane.record, checkpointStamp)) {
          lane.authority = { type: "blocked", checkpoint };
          throw new DraftHostRecordConflictError();
        }
        // The stamp the lane's record holds for this transfer: its checkpoint's
        // until a promotion lands the staged write.
        let recordStamp: HostRecordStamp = checkpointStamp;
        // Provisional writes are staged in memory (the last one wins) and reach
        // the record only through `promote`.
        let staged: HostRecordWrite | null = null;
        let promotion: "none" | "deciding" | "committing" | "landed" = "none";
        let promotionRun: Promise<void> | null = null;
        let rollbackPreparation: Promise<DraftHostSessionRollback> | null = null;
        let rollbackResult: Promise<DraftHostSessionOwner | null> | null = null;

        let releaseLane!: () => void;
        const completion = new Promise<void>((resolve) => {
          releaseLane = resolve;
        });
        let state: "active" | "finishing" | "finished" = "active";

        const finish = () => {
          if (state === "finished") return;
          state = "finished";
          lane.reservations.delete(reservation);
          releaseLane();
          pruneHostStorageLane(lane);
        };

        const requireActive = () => {
          if (
            state !== "active"
            || lane.authority.type !== "transfer"
            || lane.authority.transfer !== transfer
          ) {
            throw new Error("Stale draft host storage transfer");
          }
        };

        const stage = (write: () => HostRecordWrite): Promise<void> => {
          try {
            requireActive();
            if (promotion === "committing" || promotion === "landed") {
              throw new Error("Draft host transfer is promoting");
            }
            staged = write();
            return Promise.resolve();
          } catch (error) {
            return Promise.reject(error);
          }
        };

        const transfer: DraftHostSessionTransfer = Object.freeze({
          save(snapshot: PersistedDraftHostSession): Promise<void> {
            return stage(() => ({ type: "put", snapshot: captureHostSnapshot(lane, snapshot) }));
          },
          clear(): Promise<void> {
            return stage(() => ({ type: "delete" }));
          },
          checkpoint(): DraftHostSessionLoadResult {
            return classifyDraftHostSession(structuredClone(checkpoint));
          },
          assertReady(): void {
            requireActive();
          },
          promote(beforeLand: () => void, landingMark: string | null = null): Promise<void> {
            try {
              requireActive();
              if (promotion !== "none") throw new Error("Draft host transfer is already promoting");
            } catch (error) {
              return Promise.reject(error);
            }
            promotion = "deciding";
            // Set when the decision has not run within the bound: a decision
            // that runs later finds it first and lands nothing.
            let unanswered = false;
            const decide = () => {
              if (unanswered) throw new Error("Draft host record promotion unanswered");
              requireActive();
              // From here nothing may stage or roll back, not even `beforeLand`.
              promotion = "committing";
              beforeLand();
            };
            const run = (async () => {
              try {
                if (staged === null) {
                  decide();
                } else {
                  // The record and its landing mark land inside the locator's
                  // transaction, so no guarded decision over the stored locator
                  // reads around them.
                  const landed = await withDraftHostLocator(() => new Promise<HostRecordStamp | null>((resolve, reject) => {
                    const timer = setTimeout(() => {
                      if (promotion !== "deciding") return;
                      unanswered = true;
                      reject(new Error("Draft host record promotion unanswered"));
                    }, DRAFT_HOST_LOCATOR_READ_BOUND_MS);
                    writeHostRecordIf(lane.key, checkpointStamp, () => staged!, decide, landingMark)
                      .then(resolve, reject)
                      .finally(() => clearTimeout(timer));
                  }));
                  if (landed === null) throw new DraftHostRecordConflictError();
                  recordStamp = landed;
                }
                promotion = "landed";
              } catch (error) {
                promotion = "none";
                throw error;
              }
            })();
            promotionRun = run;
            return run;
          },
          commit(): DraftHostSessionOwner {
            transfer.assertReady();
            if (staged !== null && promotion !== "landed") {
              throw new Error("Draft host transfer has unpromoted writes");
            }
            lane.record = recordStamp;
            const owner = installHostStorageOwner(lane);
            finish();
            return owner;
          },
          prepareRollback(): Promise<DraftHostSessionRollback> {
            if (rollbackPreparation) return rollbackPreparation;
            try {
              requireActive();
              if (promotion === "committing" || promotion === "landed") {
                throw new Error("Draft host transfer is promoting");
              }
            } catch (error) {
              return Promise.reject(error);
            }
            state = "finishing";
            rollbackPreparation = (async () => {
              // A promotion still deciding finds the transfer no longer active
              // and writes nothing; wait for it to settle.
              await promotionRun?.catch(() => undefined);
              let outcome:
                | { owner: DraftHostSessionOwner | null }
                | { error: unknown }
                | null = null;
              return Object.freeze({
                commit(): DraftHostSessionOwner | null {
                  if (outcome !== null) {
                    if ("error" in outcome) throw outcome.error;
                    return outcome.owner;
                  }
                  if (
                    state !== "finishing"
                    || lane.authority.type !== "transfer"
                    || lane.authority.transfer !== transfer
                  ) {
                    throw new Error("Stale draft host storage transfer");
                  }
                  let restored: DraftHostSessionOwner | null = null;
                  lane.record = recordStamp;
                  if (expectedInstalled !== null) {
                    restored = installHostStorageOwner(lane);
                  } else {
                    lane.authority = { type: "installed", owner: null };
                  }
                  outcome = { owner: restored };
                  finish();
                  return restored;
                },
                block(error: unknown): void {
                  if (outcome !== null) return;
                  if (
                    state !== "finishing"
                    || lane.authority.type !== "transfer"
                    || lane.authority.transfer !== transfer
                  ) {
                    return;
                  }
                  outcome = { error };
                  lane.authority = { type: "blocked", checkpoint };
                  finish();
                },
              });
            })();
            return rollbackPreparation;
          },
          rollback(): Promise<DraftHostSessionOwner | null> {
            rollbackResult ??= transfer.prepareRollback().then((rollback) => rollback.commit());
            return rollbackResult;
          },
        }) as DraftHostSessionTransfer;

        lane.authority = {
          type: "transfer",
          transfer,
          reservation,
          predecessor: expectedInstalled,
        };
        resolveResult(transfer);
        await completion;
      } catch (error) {
        rejectResult(error);
      }
    });
  });
}

export async function saveOwnedDraftHostSession(
  owner: DraftHostSessionOwner,
  snapshot: PersistedDraftHostSession,
): Promise<void> {
  const lane = hostOwners.get(owner);
  if (!lane) throw new Error("Stale draft host storage owner");
  const captured = captureHostSnapshot(lane, snapshot);
  await withHostStorageOwner(owner, async (activeLane) => {
    let landed: HostRecordStamp | null;
    try {
      landed = await writeHostRecordIf(activeLane.key, activeLane.record, { type: "put", snapshot: captured });
    } catch (err) {
      console.warn("[saveDraftHostSession] IDB write failed:", err);
      throw err;
    }
    if (landed === null) {
      activeLane.authority = { type: "blocked", checkpoint: activeLane.record };
      throw new DraftHostRecordConflictError();
    }
    activeLane.record = landed;
  });
}

export async function clearOwnedDraftHostSession(
  owner: DraftHostSessionOwner,
): Promise<void> {
  await withHostStorageOwner(owner, async (lane) => {
    const landed = await writeHostRecordIf(lane.key, lane.record, { type: "delete" });
    if (landed === null) {
      lane.authority = { type: "blocked", checkpoint: lane.record };
      throw new DraftHostRecordConflictError();
    }
    lane.record = landed;
  });
}

export function releaseDraftHostSession(
  handle: DraftHostSessionReservation | DraftHostSessionOwner,
): boolean {
  const reservedLane = hostReservations.get(handle as DraftHostSessionReservation);
  if (reservedLane) {
    if (
      reservedLane.authority.type === "transfer"
      && reservedLane.authority.reservation === handle
    ) {
      return false;
    }
    const removed = reservedLane.reservations.delete(handle as DraftHostSessionReservation);
    pruneHostStorageLane(reservedLane);
    return removed;
  }
  const ownedLane = hostOwners.get(handle as DraftHostSessionOwner);
  if (
    !ownedLane
    || ownedLane.authority.type !== "installed"
    || ownedLane.authority.owner !== handle
  ) {
    return false;
  }
  ownedLane.authority = { type: "installed", owner: null };
  pruneHostStorageLane(ownedLane);
  return true;
}

/**
 * Gives an owner's last snapshot to its record and releases the owner, however
 * the write comes out. A record another context has written since is left as it
 * is, and does not block the lane: the owner that lost it is gone, so the next
 * one in this context starts from the record it finds.
 */
export async function releaseDraftHostSessionAfterSave(
  owner: DraftHostSessionOwner,
  snapshot: PersistedDraftHostSession,
): Promise<void> {
  try {
    await withHostStorageOwner(owner, async (lane) => {
      await writeHostRecordIf(lane.key, lane.record, { type: "put", snapshot: captureHostSnapshot(lane, snapshot) });
    });
  } finally {
    releaseDraftHostSession(owner);
  }
}

export async function saveDraftHostSession(
  id: string,
  session: PersistedDraftHostSession,
): Promise<void> {
  const lane = hostStorageLane(id);
  const captured = structuredClone(session);
  await enqueueHostStorage(lane, async () => {
    let landed: HostRecordStamp | null;
    try {
      landed = await writeHostRecordIf(lane.key, "stored", { type: "put", snapshot: captured });
    } catch (err) {
      console.warn("[saveDraftHostSession] IDB write failed:", err);
      throw err;
    }
    if (landed === null) throw new DraftHostRecordConflictError();
    lane.record = landed;
  });
}

export async function loadDraftHostSession(
  id: string,
): Promise<DraftHostSessionLoadResult> {
  try {
    const raw = await get<unknown>(
      DRAFT_HOST_PREFIX + id,
      getDraftStore(),
    );
    return classifyDraftHostSession(raw);
  } catch (error) {
    return { type: "readFailure", error };
  }
}

export async function clearDraftHostSession(id: string): Promise<void> {
  const lane = hostStorageLane(id);
  await enqueueHostStorage(lane, async () => {
    try {
      const landed = await writeHostRecordIf(lane.key, "stored", { type: "delete" });
      if (landed !== null) lane.record = landed;
    } catch { /* best-effort */ }
  });
}

// ── Active Host Meta ──────────────────────────────────────────────────

/**
 * Why a locator is published: a start installs a pod over whatever the stored
 * locator leads to; a recovery reinstalls the pod the stored locator led to
 * when it was resolved.
 */
export type DraftHostLocatorPurpose = "start" | "recovery";

export interface DraftHostLocatorPublication {
  readonly previous: string | null;
  readonly next: string;
  /** The token of the predecessor this publication records, or `null` when it records none. */
  readonly predecessorToken: string | null;
  readonly purpose: DraftHostLocatorPurpose;
}

export function captureDraftHostLocator(): string | null {
  return localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
}

/**
 * Prepares a locator publication. With a `predecessor`, the published locator
 * also records the last committed pod it replaces, under a token fresh to this
 * publication, until the publication is settled. The predecessor written is
 * decided again when the publication is written.
 */
export function prepareDraftHostLocator(
  previous: string | null,
  meta: ActiveDraftPodMeta,
  predecessor: ActiveDraftPodMeta | null = null,
  purpose: DraftHostLocatorPurpose = "start",
): DraftHostLocatorPublication {
  return locatorPublication(
    previous,
    meta,
    predecessor === null ? null : { token: crypto.randomUUID(), pod: withoutPredecessor(predecessor) },
    purpose,
  );
}

function locatorPublication(
  previous: string | null,
  meta: ActiveDraftPodMeta,
  recorded: DraftHostLocatorPredecessor | null,
  purpose: DraftHostLocatorPurpose,
): DraftHostLocatorPublication {
  if (recorded === null) {
    return Object.freeze({ previous, next: JSON.stringify(meta), predecessorToken: null, purpose });
  }
  return Object.freeze({
    previous,
    next: JSON.stringify({ ...withoutPredecessor(meta), predecessor: recorded }),
    predecessorToken: recorded.token,
    purpose,
  });
}

/** A host-locator step was refused before its body ran, so it wrote nothing. */
export class DraftHostLocatorUnavailable extends Error {
  constructor(reason: string) {
    super(`Draft host locator unavailable: ${reason}`);
    this.name = "DraftHostLocatorUnavailable";
  }
}

/**
 * Runs `body` inside the host locator's cross-tab transaction. A stale view
 * skips the body rather than writing a recorded value, because other writers
 * change the locator outside this transaction. A skipped body wrote nothing and
 * throws `DraftHostLocatorUnavailable`.
 */
async function withDraftHostLocator<T>(body: () => T | Promise<T>): Promise<T> {
  try {
    const result = await runCrossTabTransaction(ACTIVE_DRAFT_POD_RESOURCE, body, "run-unguarded");
    if (result.status === "skipped") throw new DraftHostLocatorUnavailable(result.reason);
    return result.value;
  } finally {
    announceActiveDraftPodChange();
  }
}

/**
 * How long a record read taken inside the host locator's transaction may go
 * unanswered. With the transaction's own storage steps it stays inside the
 * lock wait of the next waiting step.
 */
export const DRAFT_HOST_LOCATOR_READ_BOUND_MS = 1000;

/**
 * Bounds a read taken inside the host locator's transaction. A read that does
 * not answer in time rejects; it is never read as an absent record.
 */
function boundDraftHostLocatorRead<T>(read: Promise<T>): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const unanswered = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => reject(new Error("Draft host locator read unanswered")), DRAFT_HOST_LOCATOR_READ_BOUND_MS);
  });
  return Promise.race([read, unanswered]).finally(() => clearTimeout(timer));
}

/**
 * Writes a prepared locator publication. Inside the locator's transaction the
 * stored locator is resolved again, at the moment of the write: a recovery is
 * written only while the stored locator still leads to the pod it recovers,
 * and every publication records as its predecessor what the stored locator
 * leads to then, not what it led to when the publication was prepared. A
 * record read that fails or does not answer refuses the publication. The
 * stored text is compared again right before the write, because progress
 * writes do not take the transaction. `onWrite` receives the publication as
 * written, before the write.
 */
export function publishDraftHostLocator(
  publication: DraftHostLocatorPublication,
  onWrite?: (written: DraftHostLocatorPublication) => void,
): Promise<void> {
  return withDraftHostLocator(() => {
    if (captureDraftHostLocator() !== publication.previous) {
      throw new Error("Draft host locator changed");
    }
    const lead = leadOfStoredLocator(
      publication.previous,
      (meta) => boundDraftHostLocatorRead(resolveActiveDraftPod(meta, loadDraftHostSession)),
    );
    // A locator without a recorded predecessor is decided without a read, so
    // the write stays synchronous.
    if (lead instanceof Promise) return lead.then((resolved) => writeDraftHostLocator(publication, resolved, onWrite));
    return writeDraftHostLocator(publication, lead, onWrite);
  });
}

function writeDraftHostLocator(
  publication: DraftHostLocatorPublication,
  lead: StoredLocatorLead,
  onWrite: ((written: DraftHostLocatorPublication) => void) | undefined,
): void {
  const next = JSON.parse(publication.next) as ActiveDraftPodMeta;
  if (publication.purpose === "recovery" && (lead === null || lead.pod.id !== next.id)) {
    throw new Error("Draft host locator changed");
  }
  const recorded = lead?.recorded ?? null;
  const prepared = publication.predecessorToken === null ? null : locatorPredecessor(next)?.pod ?? null;
  const unchanged = prepared === null || recorded === null
    ? prepared === recorded
    : prepared.id === recorded.id && prepared.roomCode === recorded.roomCode && prepared.updatedAt === recorded.updatedAt;
  const written = unchanged
    ? publication
    : locatorPublication(
      publication.previous,
      withoutPredecessor(next),
      recorded === null ? null : { token: publication.predecessorToken ?? crypto.randomUUID(), pod: recorded },
      publication.purpose,
    );
  if (captureDraftHostLocator() !== publication.previous) {
    throw new Error("Draft host locator changed");
  }
  onWrite?.(written);
  localStorage.setItem(ACTIVE_DRAFT_POD_KEY, written.next);
  if (captureDraftHostLocator() !== written.next) {
    throw new Error("Draft host locator changed during publication");
  }
}

/** Restores the previous locator only when the stored value is the one this installation wrote. */
export function restoreDraftHostLocator(publication: DraftHostLocatorPublication): Promise<void> {
  return withDraftHostLocator(() => {
    if (captureDraftHostLocator() !== publication.next) return;
    if (publication.previous === null) {
      localStorage.removeItem(ACTIVE_DRAFT_POD_KEY);
    } else {
      localStorage.setItem(ACTIVE_DRAFT_POD_KEY, publication.previous);
    }
    if (captureDraftHostLocator() !== publication.previous) {
      throw new Error("Draft host locator compensation failed");
    }
  });
}

/**
 * What an unfinished publication records in its locator: the last committed
 * pod it replaces, and the token of the publication that recorded it.
 */
interface DraftHostLocatorPredecessor {
  token: string;
  pod: ActiveDraftPodMeta;
}

export type DraftHostSessionLoader = (id: string) => Promise<DraftHostSessionLoadResult>;

/** Which pod a locator leads to, with that pod's record as the loader read it. */
export interface ActiveDraftPodResolution {
  readonly pod: ActiveDraftPodMeta;
  readonly loaded: DraftHostSessionLoadResult;
  readonly via: "locator" | "predecessor";
}

/**
 * The one rule for which pod a locator leads to. The locator's own record
 * leads unless the publication looks unfinished: its record is absent, or is
 * an admitted record naming another pod identity. Only then does a recorded
 * predecessor lead, and only when its own record is admitted and names it, or
 * cannot be read (a read failure keeps it as the recovery source). An ended or
 * invalid record behind a locator is that pod's end, never an unfinished
 * publication, and an ended predecessor is never followed. A locator whose
 * own record is absent after landing under its recorded predecessor's token
 * (the landing mark) belongs to a pod that ended, so its predecessor is not
 * followed either.
 */
export async function resolveActiveDraftPod(
  meta: ActiveDraftPodMeta,
  load: DraftHostSessionLoader,
): Promise<ActiveDraftPodResolution> {
  const own = await load(meta.id);
  const unfinished = own.type === "absent" || (own.type === "admitted" && !recordNamesPod(own, meta));
  const predecessor = unfinished ? locatorPredecessor(meta) : null;
  if (predecessor !== null) {
    if (own.type === "absent") {
      // A record that landed under this predecessor's token and is now
      // absent ended; its publication is not unfinished. A mark that cannot
      // be read is a read failure of the locator's own pod.
      let mark: unknown;
      try {
        mark = await get<unknown>(ACTIVE_DRAFT_POD_LANDING_KEY, getDraftStore());
      } catch (error) {
        return { pod: meta, loaded: { type: "readFailure", error }, via: "locator" };
      }
      if (mark === predecessor.token) return { pod: meta, loaded: own, via: "locator" };
    }
    const prior = await load(predecessor.pod.id);
    if (prior.type === "readFailure" || recordNamesPod(prior, predecessor.pod)) {
      return { pod: predecessor.pod, loaded: prior, via: "predecessor" };
    }
  }
  return { pod: meta, loaded: own, via: "locator" };
}

/**
 * The predecessor a new publication records over `previous`: what a reader
 * would find there, never a locator that carries its own predecessor, so the
 * stored value nests one level at most. A locator without a predecessor is
 * recorded as it is, without reading its record. A predecessor whose record
 * cannot be read refuses the installation before it publishes anything.
 */
export async function resolveDraftHostLocatorPredecessor(
  previous: string | null,
  load: DraftHostSessionLoader,
): Promise<ActiveDraftPodMeta | null> {
  const lead = await leadOfStoredLocator(previous, (meta) => resolveActiveDraftPod(meta, load));
  return lead?.recorded ?? null;
}

/** The pod a stored locator leads to, and the predecessor a publication over it records. */
type StoredLocatorLead = { pod: ActiveDraftPodMeta; recorded: ActiveDraftPodMeta | null } | null;

/**
 * What a stored locator leads to. Absent or unreadable text leads nowhere. A
 * locator without a recorded predecessor leads to its own pod and is recorded
 * as it is, without reading its record, and is answered at once. Only a
 * locator that carries a predecessor is resolved by the one rule through
 * `resolve`; it is recorded only when that pod's record is admitted and names
 * it, and a read failure there throws.
 */
function leadOfStoredLocator(
  text: string | null,
  resolve: (meta: ActiveDraftPodMeta) => Promise<ActiveDraftPodResolution>,
): StoredLocatorLead | Promise<StoredLocatorLead> {
  if (text === null) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return null;
  }
  if (!readableActiveDraftPodMeta(parsed)) return null;
  if (!isRecord((parsed as ActiveDraftPodMeta & { predecessor?: unknown }).predecessor)) {
    return { pod: parsed, recorded: parsed };
  }
  return resolve(parsed).then(({ pod, loaded }) => {
    if (loaded.type === "readFailure") {
      throw loaded.error instanceof Error ? loaded.error : new Error(String(loaded.error));
    }
    return { pod, recorded: recordNamesPod(loaded, pod) ? withoutPredecessor(pod) : null };
  });
}

/**
 * Removes this publication's recorded predecessor once its record has landed
 * or before its record is deleted. Only the stored locator of this pod (id and
 * room code) whose predecessor carries this publication's token is settled,
 * and only that field changes: progress writes and other publications,
 * including one of the same pod from another tab, are left as they are.
 */
export async function settleDraftHostLocator(publication: DraftHostLocatorPublication): Promise<void> {
  const token = publication.predecessorToken;
  if (token === null) return;
  const own = JSON.parse(publication.next) as ActiveDraftPodMeta;
  if (storedLocatorCarrying(own, token) === null) return;
  await withDraftHostLocator(() => {
    const stored = storedLocatorCarrying(own, token);
    if (stored === null) return;
    const { predecessor: _settled, ...settled } = stored;
    localStorage.setItem(ACTIVE_DRAFT_POD_KEY, JSON.stringify(settled));
  });
}

/** The stored locator, when it is `pod`'s and its predecessor carries `token`. */
function storedLocatorCarrying(pod: ActiveDraftPodMeta, token: string): Record<string, unknown> | null {
  const raw = captureDraftHostLocator();
  if (raw === null) return null;
  try {
    const value: unknown = JSON.parse(raw);
    if (!isRecord(value) || value.id !== pod.id || value.roomCode !== pod.roomCode) return null;
    return isRecord(value.predecessor) && value.predecessor.token === token ? value : null;
  } catch {
    return null;
  }
}

/** A locator's recorded predecessor, when it is well formed, readable and settled itself. */
function locatorPredecessor(meta: ActiveDraftPodMeta): DraftHostLocatorPredecessor | null {
  const field: unknown = (meta as ActiveDraftPodMeta & { predecessor?: unknown }).predecessor;
  if (!isRecord(field) || !isNonEmptyString(field.token)) return null;
  const pod = field.pod;
  if (!readableActiveDraftPodMeta(pod) || Object.prototype.hasOwnProperty.call(pod, "predecessor")) return null;
  return { token: field.token, pod };
}

function withoutPredecessor(meta: ActiveDraftPodMeta): ActiveDraftPodMeta {
  const { predecessor: _recorded, ...settled } = meta as ActiveDraftPodMeta & { predecessor?: unknown };
  return settled;
}

function recordNamesPod(loaded: DraftHostSessionLoadResult, pod: ActiveDraftPodMeta): boolean {
  return loaded.type === "admitted"
    && loaded.session.persistenceId === pod.id
    && loaded.session.roomCode === pod.roomCode;
}

export function saveActiveDraftPod(meta: ActiveDraftPodMeta): void {
  localStorage.setItem(ACTIVE_DRAFT_POD_KEY, JSON.stringify(meta));
  announceActiveDraftPodChange();
}

const activeDraftPodListeners = new Set<{ readonly notify: () => void }>();

/** Tells this tab's listeners that the stored host locator may lead elsewhere; another tab raises no storage event here. */
function announceActiveDraftPodChange(): void {
  for (const listener of [...activeDraftPodListeners]) listener.notify();
}

/**
 * Calls `listener` whenever where the stored host locator leads may have
 * changed: a write of the locator, and a step of the locator's transaction,
 * which a record's landing is, whether this tab or another made it. Another
 * tab's step is seen through the locator resource's generation, which every
 * step publishes; with no lock manager no generation is published, so another
 * tab's landing is not seen. Returns the unsubscribe.
 */
export function onActiveDraftPodChange(listener: () => void): () => void {
  const entry = { notify: listener };
  const onStorage = (event: StorageEvent) => {
    if (event.key === null || event.key === ACTIVE_DRAFT_POD_KEY || event.key === ACTIVE_DRAFT_POD_GENERATION_KEY) {
      listener();
    }
  };
  activeDraftPodListeners.add(entry);
  window.addEventListener("storage", onStorage);
  return () => {
    activeDraftPodListeners.delete(entry);
    window.removeEventListener("storage", onStorage);
  };
}

export function loadActiveDraftPod(): ActiveDraftPodMeta | null {
  const result = inspectActiveDraftPod();
  return result.type === "present" ? result.meta : null;
}

/**
 * The pod the saved-pod resume opens, for a surface that shows it: the stored
 * locator resolved by the one rule with the saved-host loader, or `null` when
 * no readable locator is stored. It reads only.
 */
export async function loadResolvedActiveDraftPod(): Promise<ActiveDraftPodMeta | null> {
  const meta = loadActiveDraftPod();
  return meta === null ? null : (await resolveActiveDraftPod(meta, loadDraftHostSession)).pod;
}

/**
 * Reads active-host metadata without mutating it. Resume owns deletion because
 * the record can change while IndexedDB is being read.
 */
export function inspectActiveDraftPod(): ActiveDraftPodLoadResult {
  try {
    const raw = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
    if (!raw) return { type: "absent" };
    const value: unknown = JSON.parse(raw);
    const capture = activeDraftPodCapture(value);
    if (!readableActiveDraftPodMeta(value)) {
      return { type: "invalid", capture };
    }
    return { type: "present", meta: value, capture: activeDraftPodCapture(value)! };
  } catch {
    return { type: "invalid", capture: null };
  }
}

export function clearActiveDraftPod(): void {
  localStorage.removeItem(ACTIVE_DRAFT_POD_KEY);
  announceActiveDraftPodChange();
}

// ── Active Guest Meta ─────────────────────────────────────────────────

/** What a guest seat publishes as its pointer; the write stamps the time. */
export type ActiveDraftGuestPublication = Omit<ActiveDraftGuestMeta, "timestamp" | "capabilityId"> & {
  capabilityId: string;
};

/** The pointer a publication writes, stamped now; null for one that does not validate. */
function activeDraftGuestPointer(meta: ActiveDraftGuestPublication): ActiveDraftGuestMeta | null {
  const roomCode = parseRoomCode(meta.roomCode);
  const displayName = meta.displayName.trim();
  if (!roomCode || !displayName || !meta.hostPeerId.trim() || !isNonEmptyString(meta.capabilityId)) {
    return null;
  }
  return {
    roomCode,
    displayName,
    hostPeerId: meta.hostPeerId,
    timestamp: Date.now(),
    capabilityId: meta.capabilityId,
  };
}

/**
 * The room code and display name are enough to reconnect, but never confer a
 * seat. The opaque draft token stays in IndexedDB under the expected host id.
 * Writes over whatever is stored. Settles once a native seat's record this
 * pointer replaces is dealt with.
 */
function publishGuestBody(step: PointerStep, meta: ActiveDraftGuestPublication): Promise<void> {
  const written = activeDraftGuestPointer(meta);
  return written === null ? Promise.resolve() : replaceActiveDraftPointer(step, JSON.stringify(written));
}

/**
 * A guest seat's publication written over whatever is stored, inside the
 * recovery-pointer transaction; otherwise as `ActiveDraftPointerTxn.publishGuest`.
 * Settles once a native record the pointer replaces is dealt with, after the
 * transaction ends. Rejects with `ActiveDraftPointerUnavailableError`, writing
 * nothing, when the transaction cannot run or its result cannot be recorded
 * (a write it cannot undo stays until a later step restores the recorded
 * pointer), and as the write does.
 */
export async function saveActiveDraftGuest(meta: ActiveDraftGuestPublication): Promise<void> {
  const removal = committedPointerStep(await withActiveDraftPointer((txn) => txn.publishGuest(meta)));
  await removal;
}

/**
 * Writes a guest seat's pointer only while the stored pointer is still
 * `standsOn`, read and written in one synchronous step, and returns the
 * capture of what it wrote; null when it wrote nothing. The text it replaces
 * is a guest pointer, which names no native record. Throws as the write does.
 */
function republishGuestBody(
  step: PointerStep,
  standsOn: ActiveDraftGuestMetaCapture,
  meta: ActiveDraftGuestPublication,
): ActiveDraftGuestMetaCapture | null {
  const written = activeDraftGuestPointer(meta);
  if (written === null) return null;
  const settled = replaceActiveDraftPointerIfCurrent(step, JSON.stringify(written), (stored) => {
    const current = storedGuestCapture(stored);
    return current !== null && sameActiveDraftGuestCapture(current, standsOn);
  });
  return settled === null ? null : activeDraftGuestCapture(written);
}

/**
 * A guest seat's republication compared and written inside the
 * recovery-pointer transaction; otherwise as `ActiveDraftPointerTxn.republishGuest`.
 * Resolves to the capture of what it wrote, or null when it wrote nothing.
 * Rejects with `ActiveDraftPointerUnavailableError`, writing nothing, when the
 * transaction cannot run or its result cannot be recorded (a write it cannot
 * undo stays until a later step restores the recorded pointer), and as the
 * write does.
 */
export async function republishActiveDraftGuest(
  standsOn: ActiveDraftGuestMetaCapture,
  meta: ActiveDraftGuestPublication,
): Promise<ActiveDraftGuestMetaCapture | null> {
  return committedPointerStep(await withActiveDraftPointer((txn) => txn.republishGuest(standsOn, meta)));
}

/** Whether two guest captures are the same stored pointer, capability included. */
export function sameActiveDraftGuestCapture(
  left: ActiveDraftGuestMetaCapture,
  right: ActiveDraftGuestMetaCapture,
): boolean {
  return left.roomCode === right.roomCode
    && left.displayName === right.displayName
    && left.hostPeerId === right.hostPeerId
    && left.timestamp === right.timestamp
    && left.capabilityId === right.capabilityId;
}

/** The guest capture of a stored pointer's text: null for none, unparseable or tagged text. */
function storedGuestCapture(raw: string | null): ActiveDraftGuestMetaCapture | null {
  if (raw === null) return null;
  try {
    return activeDraftGuestCapture(JSON.parse(raw));
  } catch {
    return null;
  }
}

function activeDraftGuestCapture(value: unknown): ActiveDraftGuestMetaCapture | null {
  if (!isActiveDraftGuestMeta(value)) return null;
  return {
    roomCode: value.roomCode,
    displayName: value.displayName,
    hostPeerId: value.hostPeerId,
    timestamp: value.timestamp,
    capabilityId: value.capabilityId ?? null,
  };
}

/** Inspects the guest recovery locator without removing malformed or expired data. */
export function inspectActiveDraftGuest(): ActiveDraftGuestLoadResult {
  try {
    const raw = localStorage.getItem(ACTIVE_DRAFT_GUEST_KEY);
    if (!raw) return { type: "absent" };
    const value: unknown = JSON.parse(raw);
    // A tagged record belongs to its transport's reader, never to this one.
    if (isRecord(value) && hasTransportTag(value)) return { type: "absent" };
    if (!isActiveDraftGuestMeta(value)) return { type: "invalid", capture: null };
    const capture = activeDraftGuestCapture(value);
    if (!capture || Date.now() - capture.timestamp > GUEST_SESSION_TTL_MS) {
      return { type: "invalid", capture };
    }
    return { type: "present", meta: value, capture };
  } catch {
    return { type: "invalid", capture: null };
  }
}

/** Reads the guest recovery locator; malformed or expired storage is left as it is. */
export function loadActiveDraftGuest(): ActiveDraftGuestMeta | null {
  const active = inspectActiveDraftGuest();
  return active.type === "present" ? active.meta : null;
}

/** Clears guest metadata only when it still matches a previously inspected locator. */
function clearGuestIfCurrentBody(capture: ActiveDraftGuestMetaCapture): void {
  try {
    const raw = localStorage.getItem(ACTIVE_DRAFT_GUEST_KEY);
    if (!raw) return;
    const currentCapture = activeDraftGuestCapture(JSON.parse(raw));
    if (currentCapture !== null && sameActiveDraftGuestCapture(currentCapture, capture)) {
      localStorage.removeItem(ACTIVE_DRAFT_GUEST_KEY);
    }
  } catch {
    // A malformed replacement is not evidence that this caller owns it.
  }
}

/**
 * Clears guest metadata only when it still matches a previously inspected
 * locator, compared and removed inside the recovery-pointer transaction. A
 * transaction that cannot run leaves the pointer.
 */
export async function clearActiveDraftGuestIfCurrent(capture: ActiveDraftGuestMetaCapture): Promise<void> {
  await withActiveDraftPointer((pointer) => pointer.clearGuestIfCurrent(capture));
}

/**
 * Removes a stored pointer that reads as no guest pointer at all (no capture
 * can name it), and nothing else: a pointer any reader can use stays.
 */
function clearUnreadableGuestBody(): void {
  const active = inspectActiveDraftGuest();
  if (active.type !== "invalid" || active.capture !== null) return;
  try {
    if (localStorage.getItem(ACTIVE_DRAFT_GUEST_KEY) === null) return;
    localStorage.removeItem(ACTIVE_DRAFT_GUEST_KEY);
  } catch {
    // Unavailable storage is not evidence that the stored text is unreadable.
  }
}

/**
 * Clears a stored guest pointer that cannot be read as one, inspected and
 * removed inside the recovery-pointer transaction, so a pointer another writer
 * stored after the caller's own inspection stays. A transaction that cannot
 * run leaves the pointer.
 */
export async function clearActiveDraftGuest(): Promise<void> {
  await withActiveDraftPointer((pointer) => pointer.clearUnreadableGuest());
}

/** Do not erase a newer pod's host locator when an older pod is ended. */
export function clearActiveDraftPodFor(persistenceId: string): void {
  const current = inspectActiveDraftPod();
  if (current.type !== "absent" && current.capture?.id === persistenceId) clearActiveDraftPod();
}

/** Clears stale metadata only when it is still the record this caller read. */
export function clearActiveDraftPodIfCurrent(capture: ActiveDraftPodMetaCapture): void {
  try {
    const raw = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
    if (!raw) return;
    const current: unknown = JSON.parse(raw);
    const currentCapture = activeDraftPodCapture(current);
    if (
      currentCapture?.id === capture.id &&
      currentCapture.roomCode === capture.roomCode &&
      currentCapture.updatedAt === capture.updatedAt
    ) {
      clearActiveDraftPod();
    }
  } catch {
    // A malformed replacement is not evidence that this caller owns it.
  }
}

/** What a reader's guarded clear did with the stored host locator. */
export type DraftHostLocatorClear =
  | { type: "cleared" }
  | { type: "missing" }
  | { type: "kept"; capture: ActiveDraftPodMetaCapture };

/**
 * Clears the stored host locator a reader found nothing to resume behind,
 * deciding again inside the locator's transaction. The locator stays when it
 * is no longer the one the reader captured, when the one rule now leads to an
 * admitted record that names its pod (its record landed since), or when that
 * question cannot be answered (a read failure, a read that does not answer
 * within the bound, or a refused transaction). A kept result carries the
 * stored locator as read right before returning; a locator that is gone by
 * then is reported missing, and nothing is removed for it.
 */
export async function clearActiveDraftPodIfUnresumable(
  capture: ActiveDraftPodMetaCapture,
  load: DraftHostSessionLoader,
): Promise<DraftHostLocatorClear> {
  try {
    return await withDraftHostLocator(async (): Promise<DraftHostLocatorClear> => {
      const read = inspectActiveDraftPod();
      if (
        read.type !== "present"
        || read.capture.id !== capture.id
        || read.capture.roomCode !== capture.roomCode
        || read.capture.updatedAt !== capture.updatedAt
      ) {
        return storedLocatorKept();
      }
      const text = captureDraftHostLocator();
      try {
        const { pod, loaded } = await boundDraftHostLocatorRead(resolveActiveDraftPod(read.meta, load));
        if (loaded.type === "readFailure" || recordNamesPod(loaded, pod)) return storedLocatorKept();
      } catch {
        return storedLocatorKept();
      }
      if (captureDraftHostLocator() !== text) return storedLocatorKept();
      localStorage.removeItem(ACTIVE_DRAFT_POD_KEY);
      return { type: "cleared" };
    });
  } catch {
    return storedLocatorKept();
  }
}

/** The stored host locator as a clear that removes nothing leaves it. */
function storedLocatorKept(): DraftHostLocatorClear {
  const stored = inspectActiveDraftPod();
  return stored.type === "present" ? { type: "kept", capture: stored.capture } : { type: "missing" };
}

/**
 * The host snapshot, not the UI progress cache, decides whether a pod can be
 * resumed. A lobby has not created a WASM session yet, so its null JSON is a
 * valid live state only before `draftStarted`.
 */
export function persistedDraftHostSessionState(
  session: PersistedDraftHostSession,
): PersistedDraftHostSessionState {
  if (typeof session.draftStarted !== "boolean") return "invalid";
  if (!session.draftStarted) {
    return session.draftSessionJson === null ? "live" : "invalid";
  }
  if (typeof session.draftSessionJson !== "string") return "invalid";

  try {
    const value: unknown = JSON.parse(session.draftSessionJson);
    if (!isRecord(value) || typeof value.status !== "string") return "invalid";
    if (!Object.prototype.hasOwnProperty.call(PERSISTED_DRAFT_STATUS, value.status)) return "invalid";
    return PERSISTED_DRAFT_STATUS[value.status as DraftStatus];
  } catch {
    return "invalid";
  }
}

function isActiveDraftPodMeta(value: unknown): value is ActiveDraftPodMeta {
  if (!isRecord(value)) return false;
  return (
    typeof value.id === "string" && value.id.length > 0 &&
    isCanonicalRoomCode(value.roomCode) &&
    isDraftKind(value.kind) &&
    isPositiveInteger(value.podSize) &&
    typeof value.hostDisplayName === "string" &&
    (value.tournamentFormat === "Swiss" || value.tournamentFormat === "SingleElimination") &&
    (value.podPolicy === "Competitive" || value.podPolicy === "Casual") &&
    (value.phase === "lobby" || value.phase === "drafting" || value.phase === "review" || value.phase === "deckbuilding" ||
      value.phase === "pairing" || value.phase === "matchInProgress" || value.phase === "complete") &&
    isNonnegativeInteger(value.pickCount) &&
    isPositiveFiniteNumber(value.updatedAt)
  );
}

/** A well-formed host locator that has not expired. */
function readableActiveDraftPodMeta(value: unknown): value is ActiveDraftPodMeta {
  return isActiveDraftPodMeta(value) && Date.now() - value.updatedAt <= HOST_SESSION_TTL_MS;
}

function isActiveDraftGuestMeta(value: unknown): value is ActiveDraftGuestMeta {
  if (!isRecord(value) || hasTransportTag(value)) return false;
  return isCanonicalRoomCode(value.roomCode)
    && isNonEmptyString(value.displayName)
    && isNonEmptyString(value.hostPeerId)
    && isPositiveFiniteNumber(value.timestamp)
    && isOptionalCapabilityId(value.capabilityId);
}

function isOptionalCapabilityId(value: unknown): value is string | undefined {
  return value === undefined || isNonEmptyString(value);
}

/**
 * IndexedDB is a user-controlled boundary. Validate every persisted field the
 * recovery path reads before rebuilding host configuration or passing the
 * snapshot into the P2P host; a type assertion here would turn bad storage
 * into a resume-time exception.
 */
function isAcceptedDeckOwnerList(value: unknown, podSize: number): boolean {
  if (value === undefined) return true;
  if (!Array.isArray(value) || value.length > podSize) return false;
  try {
    const records = Array.from(value, validateAcceptedDraftDeckOwner);
    return records.every(({ seat }) => seat < podSize)
      && new Set(records.map(({ seat }) => seat)).size === records.length;
  } catch {
    return false;
  }
}

const MAX_DRAFT_REVIEW_SECONDS = 86_400;

function hasOnlyOwnEnumerableKeys(value: Record<string, unknown>, allowed: readonly string[]): boolean {
  const keys = Reflect.ownKeys(value);
  return keys.every(
    (key) => typeof key === "string"
      && Object.prototype.propertyIsEnumerable.call(value, key)
      && allowed.includes(key),
  );
}

function isBoundedInteger(value: unknown, maximum: number): value is number {
  return typeof value === "number"
    && Number.isSafeInteger(value)
    && value >= 0
    && value <= maximum;
}

function isSelectionPolicy(value: unknown): boolean {
  if (!isPlainRecord(value)) return false;
  if (!hasOnlyOwnEnumerableKeys(value, ["burns_per_pick", "discard_threshold"])) return false;
  return isBoundedInteger(value.burns_per_pick, 255)
    && isBoundedInteger(value.discard_threshold, 255);
}

function isMultiplayerDraftSettings(value: unknown): value is MultiplayerDraftSettings {
  if (!isPlainRecord(value)) return false;
  if (!hasOnlyOwnEnumerableKeys(value, ["selection_policy", "review_seconds"])) return false;
  return (value.selection_policy === undefined || isSelectionPolicy(value.selection_policy))
    && (value.review_seconds === undefined || isBoundedInteger(value.review_seconds, MAX_DRAFT_REVIEW_SECONDS));
}

function isPersistedDraftHostSession(value: unknown): value is PersistedDraftHostSession {
  if (!isRecord(value)) return false;
  const { podSize } = value;
  return (
    isNonEmptyString(value.persistenceId) &&
    isCanonicalRoomCode(value.roomCode) &&
    isDraftKind(value.kind) &&
    isPositiveInteger(podSize) &&
    isNonEmptyString(value.hostDisplayName) &&
    (value.tournamentFormat === "Swiss" || value.tournamentFormat === "SingleElimination") &&
    (value.podPolicy === "Competitive" || value.podPolicy === "Casual") &&
    (value.draftSettings === undefined || isMultiplayerDraftSettings(value.draftSettings)) &&
    isSeatStringRecord(value.seatTokens) &&
    isSeatStringRecord(value.seatNames) &&
    Array.isArray(value.kickedTokens) && value.kickedTokens.every((token) => typeof token === "string") &&
    (value.reconnectDeadlines === undefined || isSeatDeadlineRecord(value.reconnectDeadlines)) &&
    (value.expiredDisconnectedSeats === undefined ||
      (Array.isArray(value.expiredDisconnectedSeats) && value.expiredDisconnectedSeats.every(isNonnegativeInteger))) &&
    typeof value.draftStarted === "boolean" &&
    (value.manualPause === undefined || typeof value.manualPause === "boolean") &&
    (value.generation === undefined || isPositiveSafeInteger(value.generation)) &&
    // A live pre-draft lobby has no generated draft code yet; the host uses
    // the room code as its seed fallback until StartDraft assigns one.
    typeof value.draftCode === "string" &&
    (value.draftSessionJson === null || typeof value.draftSessionJson === "string") &&
    isPoolInput(value.poolInput) &&
    isOptionalRecordArray(value.matchBindings) &&
    isOptionalRecordArray(value.settlementOutbox) &&
    isOptionalRecordArray(value.settlementReceipts) &&
    isOptionalRecordArray(value.intergameCommands) &&
    (value.deckSubmissionReceipts === undefined || (
      Array.isArray(value.deckSubmissionReceipts) &&
      Array.from(value.deckSubmissionReceipts).every((receipt) => isRecord(receipt) &&
        isNonnegativeInteger(receipt.seat) && receipt.seat < podSize &&
        isNonEmptyString(receipt.submissionId) && isNonEmptyString(receipt.payloadFingerprint) &&
        (receipt.acceptedRevision === undefined || (isNonnegativeInteger(receipt.acceptedRevision)
          && Number.isSafeInteger(receipt.acceptedRevision) && receipt.acceptedRevision > 0)))
    )) &&
    isAcceptedDeckOwnerList(value.acceptedDeckOwners, podSize) &&
    isOptionalRecordArray(value.bo3State) &&
    isOptionalRecordArray(value.launchDigests) &&
    isOptionalRecordArray(value.matchLaunches)
  );
}

/**
 * The kinds a persisted pod may carry, DERIVED from `DRAFT_KINDS` rather than
 * restated beside it.
 *
 * `"Quick"` is excluded because a Quick draft is single-player against bots and
 * is never persisted as a P2P host session; that exclusion is expressed once,
 * here, as a filter over the authority.
 */
const PERSISTABLE_DRAFT_KINDS: readonly Exclude<DraftKind, "Quick">[] = DRAFT_KINDS.filter(
  (kind): kind is Exclude<DraftKind, "Quick"> => kind !== "Quick",
);

/**
 * IndexedDB is untrusted, so the kind is validated rather than asserted.
 *
 * Folds `PERSISTABLE_DRAFT_KINDS` instead of enumerating the kinds inline:
 * TypeScript never checks a type-guard BODY against the union in its
 * `value is …` clause, so a hand-written chain here would keep compiling —
 * and keep refusing — after `DRAFT_KINDS` grew. The symptom is silent: a
 * persisted host session of the new kind is classified corrupt and discarded
 * on resume, with no error raised anywhere.
 */
function isDraftKind(value: unknown): value is Exclude<DraftKind, "Quick"> {
  return PERSISTABLE_DRAFT_KINDS.some((kind) => kind === value);
}

function isPoolInput(value: unknown): value is PoolInput {
  if (!isRecord(value) || !isRecord(value.data)) return false;
  if (value.type === "Set") {
    // Two spellings reach here. The live one is a `SetPackSequence`: the
    // distinct pools plus the pack-ordered sequence naming which fills each
    // booster. A pod persisted before multi-set pods existed carries one
    // serialized pool under `set_pool_json`; draft-wasm still promotes that to
    // the one-element sequence it meant, so a host mid-lobby across the upgrade
    // resumes instead of having its snapshot discarded as corrupt.
    if (isSetPackSequence(value.data)) return true;
    return typeof value.data.set_pool_json === "string" && isJsonRecord(value.data.set_pool_json);
  }
  if (value.type === "Chaos") {
    return (
      Array.isArray(value.data.pools) &&
      value.data.pools.every(isRecord) &&
      Array.isArray(value.data.candidate_codes) &&
      value.data.candidate_codes.length > 0 &&
      value.data.candidate_codes.every(isNonEmptyString)
    );
  }
  if (value.type !== "Cube") return false;
  const settings = value.data.cube_draft_settings;
  return (
    isNonEmptyString(value.data.cube_list_text) &&
    isNonEmptyString(value.data.cube_name) &&
    isRecord(settings) &&
    isPositiveU8(settings.pod_size) &&
    isPositiveU8(settings.pack_count) &&
    isPositiveU8(settings.cards_per_pack) &&
    isPositiveInteger(settings.min_deck_size) &&
    isRecord(settings.addable_cards) &&
    (settings.addable_cards.policy === "StandardBasics" ||
      settings.addable_cards.policy === "CustomOnly" ||
      settings.addable_cards.policy === "StandardBasicsPlusCustom") &&
    Array.isArray(settings.addable_cards.custom) &&
    settings.addable_cards.custom.every((card) => typeof card === "string")
  );
}

/**
 * A pack sequence carries one pool object per distinct set and one set code per
 * booster. The sequence must be non-empty — a pod that named no booster has no
 * pool at all — and every entry a string, since draft-wasm resolves each
 * against the supplied pools by name.
 */
function isSetPackSequence(data: Record<string, unknown>): boolean {
  return (
    Array.isArray(data.pools) &&
    data.pools.every(isRecord) &&
    Array.isArray(data.sequence) &&
    data.sequence.length > 0 &&
    data.sequence.every((code) => typeof code === "string")
  );
}

function isSeatStringRecord(value: unknown): value is Record<number, string> {
  return isRecord(value) && Object.entries(value).every(([seat, token]) => isPositiveSeat(seat) && typeof token === "string");
}

function isSeatDeadlineRecord(value: unknown): value is Record<number, number> {
  return isRecord(value) && Object.entries(value).every(
    ([seat, deadline]) => isPositiveSeat(seat) && isPositiveFiniteNumber(deadline),
  );
}

function isPositiveSeat(value: string): boolean {
  const seat = Number(value);
  return Number.isInteger(seat) && seat >= 0 && String(seat) === value;
}

function isOptionalRecordArray(value: unknown): boolean {
  return value === undefined || (Array.isArray(value) && value.every(isRecord));
}

function isNonEmptyString(value: unknown): value is string {
  return typeof value === "string" && value.trim().length > 0;
}

function isPositiveInteger(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value > 0;
}

function isPositiveU8(value: unknown): value is number {
  return isPositiveInteger(value) && value <= 255;
}

function isNonnegativeInteger(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0;
}

function isPositiveFiniteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value) && value > 0;
}

function isJsonRecord(value: string): boolean {
  try {
    return isRecord(JSON.parse(value));
  } catch {
    return false;
  }
}

function activeDraftPodCapture(value: unknown): ActiveDraftPodMetaCapture | null {
  if (!isRecord(value) || typeof value.id !== "string" || !isCanonicalRoomCode(value.roomCode) ||
    !isPositiveFiniteNumber(value.updatedAt)) {
    return null;
  }
  return { id: value.id, roomCode: value.roomCode, updatedAt: value.updatedAt };
}

function isCanonicalRoomCode(value: unknown): value is string {
  return typeof value === "string" && parseRoomCode(value) === value;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

/** An untagged pointer is a P2P guest's; any own `transport` key names another reader. */
function hasTransportTag(value: Record<string, unknown>): boolean {
  return Object.prototype.hasOwnProperty.call(value, "transport");
}

// ── Guest Persistence ──────────────────────────────────────────────────

export async function saveDraftGuestSession(
  hostPeerId: string,
  data: {
    draftToken: string;
    seatIndex: number;
    draftCode: string;
    roomCode: string;
    displayName: string;
    capabilityId: string;
  },
): Promise<void> {
  const roomCode = parseRoomCode(data.roomCode);
  const displayName = data.displayName.trim();
  if (!roomCode) throw new Error("Invalid draft room code");
  if (!displayName) throw new Error("Draft display name is required");
  if (!isNonEmptyString(data.capabilityId)) throw new Error("Draft recovery capability is required");
  const session: PersistedDraftGuestSession = {
    hostPeerId,
    draftToken: data.draftToken,
    seatIndex: data.seatIndex,
    draftCode: data.draftCode,
    roomCode,
    displayName,
    timestamp: Date.now(),
    capabilityId: data.capabilityId,
  };
  try {
    await set(DRAFT_GUEST_PREFIX + hostPeerId, session, getDraftStore());
  } catch (err) {
    console.warn("[saveDraftGuestSession] IDB write failed:", err);
    throw err;
  }
}

export async function loadDraftGuestSession(
  hostPeerId: string,
  identity?: Pick<ActiveDraftGuestMeta, "roomCode" | "displayName" | "capabilityId">,
): Promise<PersistedDraftGuestSession | null> {
  try {
    const session = await get<PersistedDraftGuestSession>(
      DRAFT_GUEST_PREFIX + hostPeerId,
      getDraftStore(),
    );
    if (!session || !isPersistedDraftGuestSession(session) || session.hostPeerId !== hostPeerId) return null;
    // An expired record stays; the next admission at this key replaces it.
    if (Date.now() - session.timestamp > GUEST_SESSION_TTL_MS) return null;
    if (identity && (session.roomCode !== identity.roomCode || session.displayName !== identity.displayName)) {
      return null;
    }
    // A pointer that names a capability binds only the record carrying that name.
    if (identity?.capabilityId !== undefined && session.capabilityId !== identity.capabilityId) return null;
    return session;
  } catch {
    return null;
  }
}

/**
 * Whether a stored private record is a live record of this owner's token,
 * room and display name. Expired and malformed records are owned by nobody.
 */
function ownsDraftGuestRecord(value: unknown, owner: DraftGuestCapabilityOwner): value is PersistedDraftGuestSession {
  return isPersistedDraftGuestSession(value)
    && Date.now() - value.timestamp <= GUEST_SESSION_TTL_MS
    && value.hostPeerId === owner.hostPeerId
    && value.draftToken === owner.draftToken
    && value.roomCode === parseRoomCode(owner.roomCode)
    && value.displayName === owner.displayName.trim();
}

/**
 * Reads the capability name the stored private record gives this token, or
 * null when no live record at the owner's key belongs to it. Read only.
 */
export async function loadDraftGuestCapability(
  owner: DraftGuestCapabilityOwner,
): Promise<DraftGuestCapability | null> {
  try {
    const record = await get<unknown>(DRAFT_GUEST_PREFIX + owner.hostPeerId, getDraftStore());
    if (!ownsDraftGuestRecord(record, owner)) return null;
    return {
      hostPeerId: owner.hostPeerId,
      draftToken: owner.draftToken,
      roomCode: owner.roomCode,
      displayName: owner.displayName,
      capabilityId: record.capabilityId ?? null,
    };
  } catch {
    return null;
  }
}

/** What {@link mutateDraftRecordIf} does with the record it read. */
type DraftRecordChange =
  | { type: "put"; value: unknown; beside?: { key: string; value: unknown } }
  | { type: "delete" }
  | { type: "keep" };

/**
 * The one authority for changing a draft record only if what is stored still
 * allows it: one read-write transaction reads `key`, `decide` answers what to
 * do with that value, and the write lands in the same transaction, so a record
 * written in between is never replaced or erased by a stale decision. A put
 * may carry one companion value `beside` it, put in the same transaction. Resolves
 * with the change made once its transaction completes (at once for `keep`).
 * Every failure rejects: a failed read, a `decide` that throws, a write that
 * throws, and a transaction that errors or aborts (an explicit abort carries
 * no error, so it rejects with one naming the abort).
 */
function mutateDraftRecordIf(
  key: string,
  decide: (stored: unknown) => DraftRecordChange,
): Promise<DraftRecordChange["type"]> {
  return getDraftStore()("readwrite", (store) => new Promise<DraftRecordChange["type"]>((resolve, reject) => {
    const read = store.get(key);
    read.onerror = () => reject(read.error);
    read.onsuccess = () => {
      let change: DraftRecordChange;
      try {
        change = decide(read.result);
        if (change.type === "keep") {
          resolve("keep");
          return;
        }
        // Guarded: a write that throws here would otherwise leave this
        // promise pending while its transaction aborts.
        if (change.type === "put") {
          store.put(change.value, key);
          if (change.beside) store.put(change.beside.value, change.beside.key);
        } else {
          store.delete(key);
        }
      } catch (error) {
        reject(error);
        return;
      }
      promisifyRequest(store.transaction).then(
        () => resolve(change.type),
        (error: unknown) => reject(error ?? new Error("The draft record transaction was aborted")),
      );
    };
  }));
}

/**
 * Deletes the record at `key` only if `owns` holds for the value read in the
 * same read-write transaction, so a record written in between is never erased.
 * Any failure, including IndexedDB being unavailable, keeps the record.
 */
async function removeDraftRecordIf(
  key: string,
  owns: (value: unknown) => boolean,
): Promise<"removed" | "kept"> {
  try {
    const change = await mutateDraftRecordIf(key, (value) => (owns(value) ? { type: "delete" } : { type: "keep" }));
    return change === "delete" ? "removed" : "kept";
  } catch {
    return "kept";
  }
}

/**
 * Removes a guest's private record and public pointer only where each
 * provably belongs to this capability; malformed, expired and ambiguous
 * storage stays.
 */
export async function clearDraftGuestRecovery(capability: DraftGuestCapability): Promise<void> {
  const removal = await removeDraftRecordIf(
    DRAFT_GUEST_PREFIX + capability.hostPeerId,
    (value) => ownsDraftGuestRecord(value, capability)
      && (value.capabilityId ?? null) === capability.capabilityId,
  );
  // The pointer is read and removed inside one recovery-pointer transaction.
  await withActiveDraftPointer((pointer) => {
    const active = inspectActiveDraftGuest();
    if (active.type !== "present") return;
    const { capture } = active;
    if (
      capture.hostPeerId !== capability.hostPeerId
      || capture.roomCode !== parseRoomCode(capability.roomCode)
      || capture.displayName !== capability.displayName.trim()
    ) return;
    const namesThisCapability = capture.capabilityId !== null
      ? capture.capabilityId === capability.capabilityId
      // An unnamed pointer leads to whatever record sits at its key, so it is
      // this capability's only when this clear has just removed its unnamed record.
      : capability.capabilityId === null && removal === "removed";
    if (namesThisCapability) pointer.clearGuestIfCurrent(capture);
  });
}

// ── Recovery-Pointer Transaction ──────────────────────────────────────

/**
 * The recovery pointer's generation counter, and the record of the generation
 * each step committed with the pointer text it left. Both are non-secret and
 * kept in the draft store beside the records the pointer leads to, so clearing
 * that store resets them; the counter is also kept in `localStorage`.
 */
const ACTIVE_DRAFT_POINTER_GENERATION_KEY = "phase-active-draft-pointer-generation";
const ACTIVE_DRAFT_POINTER_RECORD_KEY = "phase-active-draft-pointer-record";

/** The host locator's generation counter, kept beside the draft records and in `localStorage`. */
const ACTIVE_DRAFT_POD_GENERATION_KEY = "phase-active-draft-pod-generation";

/**
 * The landing mark: the predecessor token of the latest host record that
 * landed for a publication recording a predecessor. It is written in that
 * record's own transaction and never removed, so a locator whose record is
 * absent and whose predecessor carries this token belongs to a pod that ended.
 */
export const ACTIVE_DRAFT_POD_LANDING_KEY = "phase-active-draft-pod-landing";

const ACTIVE_DRAFT_POD_RESOURCE: CrossTabResource = {
  lockName: "phase-active-draft-pod",
  localGenerationKey: ACTIVE_DRAFT_POD_GENERATION_KEY,
  generationStore: getDraftStore,
  generationKey: ACTIVE_DRAFT_POD_GENERATION_KEY,
  staleView: { kind: "adopt-committed" },
};

const ACTIVE_DRAFT_POINTER_RESOURCE: CrossTabResource<RestoreRecordedRule> = {
  lockName: "phase-active-draft-pointer",
  localGenerationKey: ACTIVE_DRAFT_POINTER_GENERATION_KEY,
  generationStore: getDraftStore,
  generationKey: ACTIVE_DRAFT_POINTER_GENERATION_KEY,
  staleView: {
    kind: "restore-recorded",
    view: {
      recordKey: ACTIVE_DRAFT_POINTER_RECORD_KEY,
      read: () => localStorage.getItem(ACTIVE_DRAFT_GUEST_KEY),
      // A plain write, removing no private record: rolling forward, the step
      // that left the recorded pointer removes the record its own write
      // displaced once its result is recorded; rolling back, the record an
      // unrecorded step's pointer named is left unreachable, as when a tab
      // closes before publishing.
      write: (value) => {
        if (value === null) localStorage.removeItem(ACTIVE_DRAFT_GUEST_KEY);
        else localStorage.setItem(ACTIVE_DRAFT_GUEST_KEY, value);
      },
    },
  },
};

/**
 * The recovery pointer's operations, valid only inside the one body they were
 * handed to: each throws, and acts on nothing, once that body has returned.
 * Each compares and writes exactly as its exported counterpart describes.
 */
export interface ActiveDraftPointerTxn {
  publishNative(pointer: ActiveNativeDraftPointer): Promise<void>;
  republishNative(capture: NativeDraftPointerCapture, pointer: ActiveNativeDraftPointer): NativeDraftRepublication;
  publishGuest(meta: ActiveDraftGuestPublication): Promise<void>;
  republishGuest(
    standsOn: ActiveDraftGuestMetaCapture,
    meta: ActiveDraftGuestPublication,
  ): ActiveDraftGuestMetaCapture | null;
  clearGuestIfCurrent(capture: ActiveDraftGuestMetaCapture): void;
  clearNativeIfCurrent(capture: NativeDraftPointerCapture): boolean;
  clearUnreadableGuest(): void;
  /** Runs `undo` if this step's write is reverted because its result could not be recorded. */
  onReverted(undo: () => void): void;
}

export type ActiveDraftPointerTxnResult<T> = CrossTabTxnOutcome<RestoreRecordedRule, T, CrossTabTxnFailure>;

/** Why a recovery-pointer step did not take effect. */
export type ActiveDraftPointerFailure = CrossTabTxnFailure | "result-unrecorded";

/**
 * The step a pointer write belongs to. An effect registered with
 * `afterRecorded` starts only once the step's result is recorded; the returned
 * promise settles when it has run, or at once, unrun, when the step is reverted.
 */
interface PointerStep {
  afterRecorded(effect: () => Promise<void>): Promise<void>;
}

/** A recovery-pointer step was refused before it ran, or reverted after it. */
export class ActiveDraftPointerUnavailableError extends Error {
  readonly reason: ActiveDraftPointerFailure;
  constructor(reason: ActiveDraftPointerFailure) {
    super(`Recovery pointer unavailable: ${reason}`);
    this.name = "ActiveDraftPointerUnavailableError";
    this.reason = reason;
  }
}

/**
 * Runs `body` inside the cross-tab recovery-pointer transaction: under its
 * exclusive lock, once this tab's storage shows every earlier step any tab
 * committed, or, when it does not within its bound, once this tab has written
 * into its storage the pointer the last step recorded, so another tab's step
 * lands wholly before `body` or wholly after it. `body` is synchronous, and it
 * reaches the pointer only through the capability it is handed; it never calls
 * an exported pointer function, whose own lock request would wait on this one.
 * A promise `body` returns is not awaited under the lock. A transaction whose
 * view can be neither confirmed nor restored skips `body`, and a throw from
 * `body` rejects. A step whose body changed the pointer but whose result
 * cannot be recorded is reverted: its pointer write is undone (or, when the
 * undo throws, left until a later step restores the recorded pointer), the record
 * removals its write would start never run, the undos its body registered
 * run, and it ends as `reverted`; a removal a kept step's write started runs
 * once its result is recorded. With no lock manager `body`
 * runs unguarded at the call, and nothing orders it against another tab.
 */
export async function withActiveDraftPointer<T>(
  body: (pointer: ActiveDraftPointerTxn) => T,
): Promise<ActiveDraftPointerTxnResult<T>> {
  const deferred: Array<(kept: boolean) => void> = [];
  const undos: Array<() => void> = [];
  const step: PointerStep = {
    afterRecorded: (effect) => new Promise<void>((resolve, reject) => {
      deferred.push((kept) => {
        if (kept) effect().then(resolve, reject);
        else resolve();
      });
    }),
  };
  const result = await runCrossTabTransaction(ACTIVE_DRAFT_POINTER_RESOURCE, () => {
    let open = true;
    const scoped = <A extends unknown[], R>(operation: (...args: A) => R) => (...args: A): R => {
      if (!open) throw new Error("Recovery-pointer transaction already ended");
      return operation(...args);
    };
    const inStep = <A extends unknown[], R>(operation: (step: PointerStep, ...args: A) => R) =>
      scoped((...args: A): R => operation(step, ...args));
    const pointer: ActiveDraftPointerTxn = {
      publishNative: inStep(publishNativeBody),
      republishNative: inStep(republishNativeBody),
      publishGuest: inStep(publishGuestBody),
      republishGuest: inStep(republishGuestBody),
      clearGuestIfCurrent: scoped(clearGuestIfCurrentBody),
      clearNativeIfCurrent: scoped(clearNativeIfCurrentBody),
      clearUnreadableGuest: scoped(clearUnreadableGuestBody),
      onReverted: scoped((undo: () => void) => {
        undos.push(undo);
      }),
    };
    try {
      // Boxed, so a removal the body started settles outside the lock, and a
      // throw rejects only once the step's result is recorded or reverted.
      return { ok: true, value: body(pointer) } as const;
    } catch (error) {
      return { ok: false, error } as const;
    } finally {
      open = false;
    }
  }, "run-unguarded");
  if (result.status === "skipped") return result;
  const kept = result.status === "committed";
  for (const settle of deferred) settle(kept);
  if (!kept) for (const undo of undos) undo();
  const boxed = result.value;
  if (!boxed.ok) throw boxed.error;
  return result.status === "committed"
    ? { status: "committed", value: boxed.value }
    : { status: "reverted", value: boxed.value };
}

/** The value of a step that ran and was kept; any other step rejects. */
function committedPointerStep<T>(result: ActiveDraftPointerTxnResult<T>): T {
  if (result.status === "skipped") throw new ActiveDraftPointerUnavailableError(result.reason);
  if (result.status === "reverted") throw new ActiveDraftPointerUnavailableError("result-unrecorded");
  return result.value;
}

// ── Native Draft Capability ───────────────────────────────────────────

/**
 * The one form a native draft endpoint is stored and compared in: a ws/wss
 * address `parseWebSocketUrl` accepts, with no userinfo and no query, as its
 * serialized `href`. Null for anything else. Each output maps to itself.
 */
export function canonicalNativeDraftEndpoint(value: string): string | null {
  const url = parseWebSocketUrl(value.trim());
  // The query is tested on `href` rather than `search`, which is "" for a bare
  // trailing "?" that still serializes. With any fragment already refused, a
  // literal "?" in the serialized form can only be the query delimiter, since
  // a "?" in the path or userinfo percent-encodes to %3F.
  if (!url || url.username !== "" || url.password !== "" || url.href.includes("?")) return null;
  return url.href;
}

function isCanonicalNativeEndpoint(value: unknown): value is string {
  return typeof value === "string" && canonicalNativeDraftEndpoint(value) === value;
}

function isNativeDraftParticipant(value: unknown): value is NativeDraftParticipant {
  return value === "host" || value === "guest";
}

function isNativeDraftCapabilityRecord(value: unknown): value is NativeDraftCapabilityRecord {
  return isRecord(value)
    && isNonEmptyString(value.capabilityId)
    && isCanonicalNativeEndpoint(value.endpoint)
    && isNonEmptyString(value.draftCode)
    && isNonEmptyString(value.playerToken)
    && isNonnegativeInteger(value.seatIndex)
    && isNativeDraftParticipant(value.participant)
    && isPositiveFiniteNumber(value.timestamp);
}

/**
 * The match credential a stored value holds, total over any input: null for
 * anything that is not one. A malformed credential never makes its seat's
 * record unreadable; it reads as none.
 */
function nativeDraftMatchCredentialOf(value: unknown): NativeDraftMatchCredential | null {
  if (!isRecord(value) || !isRecord(value.fullKey)) return null;
  const { game_code: gameCode, generation } = value.fullKey;
  if (!isNonEmptyString(gameCode) || !isPositiveSafeInteger(generation) || !isNonEmptyString(value.fullToken)) {
    return null;
  }
  return { fullKey: { game_code: gameCode, generation }, fullToken: value.fullToken };
}

/** Whether `value` is the well-formed record of exactly this hold's seat. */
function isNativeDraftCapabilityOf(
  value: unknown,
  hold: NativeDraftCapabilityHold,
): value is NativeDraftCapabilityRecord {
  return isNativeDraftCapabilityRecord(value)
    && value.capabilityId === hold.capabilityId
    && value.playerToken === hold.playerToken
    && value.endpoint === hold.endpoint
    && value.draftCode === hold.draftCode;
}

/** The record without its match credential: what a cleared credential leaves stored. */
function withoutMatchCredential(record: NativeDraftCapabilityRecord): NativeDraftCapabilityRecord {
  const { matchCredential: _cleared, ...seat } = record;
  return seat;
}

/**
 * Holds `credential` as the seat's current match, replacing any earlier one,
 * or removes the held one for null; only in this hold's own record, which
 * any other stored value keeps unchanged. Never rejects: a failed read or
 * write keeps the stored record as it is.
 */
export async function bindNativeDraftMatch(
  hold: NativeDraftCapabilityHold,
  credential: NativeDraftMatchCredential | null,
): Promise<void> {
  try {
    await mutateDraftRecordIf(NATIVE_DRAFT_CAPABILITY_PREFIX + hold.capabilityId, (stored) => {
      if (!isNativeDraftCapabilityOf(stored, hold)) return { type: "keep" };
      if (credential === null && stored.matchCredential === undefined) return { type: "keep" };
      const seat = withoutMatchCredential(stored);
      return { type: "put", value: credential === null ? seat : { ...seat, matchCredential: credential } };
    });
  } catch {
    // Kept: the server holds the delivery, and the next attachment binds again.
  }
}

/**
 * Removes the seat's held match credential only when it names exactly
 * `fullKey`, so releasing an earlier match never removes a later one. Never
 * rejects: a failed read or write keeps the stored record as it is.
 */
export async function releaseNativeDraftMatch(
  hold: NativeDraftCapabilityHold,
  fullKey: FullSessionKey,
): Promise<void> {
  try {
    await mutateDraftRecordIf(NATIVE_DRAFT_CAPABILITY_PREFIX + hold.capabilityId, (stored) => {
      if (!isNativeDraftCapabilityOf(stored, hold)) return { type: "keep" };
      const held = nativeDraftMatchCredentialOf(stored.matchCredential);
      if (held === null || !sameFullSessionKey(held.fullKey, fullKey)) return { type: "keep" };
      return { type: "put", value: withoutMatchCredential(stored) };
    });
  } catch {
    // Kept: a later retrieval asks again.
  }
}

/** The match credential this hold's record holds; none for any other record or a failed read. */
export async function loadNativeDraftMatch(
  hold: NativeDraftCapabilityHold,
): Promise<NativeDraftMatchCredential | null> {
  try {
    const stored = await get<unknown>(NATIVE_DRAFT_CAPABILITY_PREFIX + hold.capabilityId, getDraftStore());
    return isNativeDraftCapabilityOf(stored, hold) ? nativeDraftMatchCredentialOf(stored.matchCredential) : null;
  } catch {
    return null;
  }
}

function isActiveNativeDraftPointer(value: unknown): value is ActiveNativeDraftPointer {
  return isRecord(value)
    && value.transport === "native"
    && isNonEmptyString(value.capabilityId)
    && isCanonicalNativeEndpoint(value.endpoint)
    && isNonEmptyString(value.draftCode)
    && isNonnegativeInteger(value.seatIndex)
    && isNativeDraftParticipant(value.participant)
    && isPositiveFiniteNumber(value.timestamp);
}

/**
 * Commits a native seat's secret half and returns the pointer that leads to
 * it, without writing that pointer: only the installed owner publishes it.
 * A match credential is written only when one is given. Throws on invalid
 * input or a failed write.
 */
export async function saveNativeDraftCapability(
  input: Omit<NativeDraftCapabilityRecord, "timestamp">,
): Promise<ActiveNativeDraftPointer> {
  const matchCredential = nativeDraftMatchCredentialOf(input.matchCredential);
  const record: NativeDraftCapabilityRecord = {
    capabilityId: input.capabilityId,
    endpoint: input.endpoint,
    draftCode: input.draftCode,
    playerToken: input.playerToken,
    seatIndex: input.seatIndex,
    participant: input.participant,
    timestamp: Date.now(),
    ...(matchCredential === null ? {} : { matchCredential }),
  };
  if (!isNativeDraftCapabilityRecord(record)) throw new Error("Invalid native draft recovery capability");
  await set(NATIVE_DRAFT_CAPABILITY_PREFIX + record.capabilityId, record, getDraftStore());
  return {
    transport: "native",
    capabilityId: record.capabilityId,
    endpoint: record.endpoint,
    draftCode: record.draftCode,
    seatIndex: record.seatIndex,
    participant: record.participant,
    timestamp: record.timestamp,
  };
}

/**
 * The capability a stored pointer's text names, read as a native pointer:
 * null for any text that is not one or names none. A malformed or expired
 * native pointer still names its capability.
 */
function nativePointerCapabilityId(raw: string | null): string | null {
  if (raw === null) return null;
  let value: unknown;
  try {
    value = JSON.parse(raw);
  } catch {
    return null;
  }
  return isRecord(value) && value.transport === "native" && isNonEmptyString(value.capabilityId)
    ? value.capabilityId
    : null;
}

/**
 * Removes a native seat's private record once no pointer leads to it. The
 * stored pointer is read in the same step as the delete, so a pointer that
 * names this capability again by then, its own resume's, keeps the record.
 * Unavailable storage keeps it.
 */
async function removeUnnamedNativeDraftCapability(capabilityId: string): Promise<void> {
  await removeDraftRecordIf(
    NATIVE_DRAFT_CAPABILITY_PREFIX + capabilityId,
    (value) => value !== undefined
      && nativePointerCapabilityId(localStorage.getItem(ACTIVE_DRAFT_GUEST_KEY)) !== capabilityId,
  );
}

/**
 * The one write of the tab's recovery pointer, over `stored`, the text it
 * replaces; throws as the write does. A native pointer it replaces leaves its
 * seat's private record with no route back, so the returned promise settles
 * once that record is removed or kept, which waits for the step's result to
 * be recorded, and settles at once, keeping it, when the step is reverted.
 */
function writeActiveDraftPointerOver(step: PointerStep, stored: string | null, text: string): Promise<void> {
  const replaced = nativePointerCapabilityId(stored);
  localStorage.setItem(ACTIVE_DRAFT_GUEST_KEY, text);
  return replaced === null
    ? Promise.resolve()
    : step.afterRecorded(() => removeUnnamedNativeDraftCapability(replaced));
}

/** Writes the tab's one recovery pointer over whatever is stored. */
function replaceActiveDraftPointer(step: PointerStep, text: string): Promise<void> {
  let stored: string | null;
  try {
    stored = localStorage.getItem(ACTIVE_DRAFT_GUEST_KEY);
  } catch {
    stored = null;
  }
  return writeActiveDraftPointerOver(step, stored, text);
}

/**
 * Writes the tab's one recovery pointer only when `isCurrent` holds for the
 * stored text, reading, deciding and writing in one synchronous step; null
 * when it wrote nothing. A read it cannot make throws, as the write does: it
 * is no evidence that the stored pointer is current.
 */
function replaceActiveDraftPointerIfCurrent(
  step: PointerStep,
  text: string,
  isCurrent: (stored: string | null) => boolean,
): Promise<void> | null {
  const stored = localStorage.getItem(ACTIVE_DRAFT_GUEST_KEY);
  if (!isCurrent(stored)) return null;
  return writeActiveDraftPointerOver(step, stored, text);
}

/** A native pointer's stored text, its fields in their stored order. */
function nativePointerText(pointer: ActiveNativeDraftPointer): string {
  return JSON.stringify({
    transport: "native",
    capabilityId: pointer.capabilityId,
    endpoint: pointer.endpoint,
    draftCode: pointer.draftCode,
    seatIndex: pointer.seatIndex,
    participant: pointer.participant,
    timestamp: pointer.timestamp,
  });
}

/**
 * Writes a native pointer over whatever is stored; one that does not validate
 * is not written. Settles once a native record the pointer replaces is dealt with.
 */
function publishNativeBody(step: PointerStep, pointer: ActiveNativeDraftPointer): Promise<void> {
  if (!isActiveNativeDraftPointer(pointer)) return Promise.resolve();
  return replaceActiveDraftPointer(step, nativePointerText(pointer));
}

/**
 * Writes a native pointer over whatever is stored, inside the recovery-pointer
 * transaction; one that does not validate is not written. Settles once a
 * native record the pointer replaces is dealt with, after the transaction
 * ends. Rejects with `ActiveDraftPointerUnavailableError`, writing nothing,
 * when the transaction cannot run or its result cannot be recorded (a write it
 * cannot undo stays until a later step restores the recorded pointer), and as
 * the write does.
 */
export async function publishActiveNativeDraft(pointer: ActiveNativeDraftPointer): Promise<void> {
  const removal = committedPointerStep(await withActiveDraftPointer((txn) => txn.publishNative(pointer)));
  await removal;
}

/**
 * Inspects the native pointer without mutating it. Anything not tagged
 * `native` is absent to this reader; a tagged record that is malformed is
 * invalid, and a well-formed one older than the guest window is lapsed.
 */
export function inspectActiveNativeDraft(): ActiveNativeDraftLoadResult {
  let raw: string | null;
  try {
    raw = localStorage.getItem(ACTIVE_DRAFT_GUEST_KEY);
  } catch {
    return { type: "absent" };
  }
  if (raw === null) return { type: "absent" };
  let value: unknown;
  try {
    value = JSON.parse(raw);
  } catch {
    return { type: "absent" };
  }
  if (!isRecord(value) || !hasTransportTag(value) || value.transport !== "native") return { type: "absent" };
  const capture: NativeDraftPointerCapture = { raw };
  if (!isActiveNativeDraftPointer(value)) return { type: "invalid", capture };
  return {
    type: Date.now() - value.timestamp > GUEST_SESSION_TTL_MS ? "lapsed" : "present",
    pointer: {
      transport: "native",
      capabilityId: value.capabilityId,
      endpoint: value.endpoint,
      draftCode: value.draftCode,
      seatIndex: value.seatIndex,
      participant: value.participant,
      timestamp: value.timestamp,
    },
    capture,
  };
}

/**
 * Reads the private record a native pointer names. Never mutates. The record
 * carries no age bound of its own: its seat token is valid exactly while the
 * server holds the seat, and the server refuses a reattach to a pod it no
 * longer holds.
 */
export async function loadNativeDraftCapability(
  pointer: ActiveNativeDraftPointer,
): Promise<NativeDraftCapabilityLoadResult> {
  let value: unknown;
  try {
    value = await get<unknown>(NATIVE_DRAFT_CAPABILITY_PREFIX + pointer.capabilityId, getDraftStore());
  } catch (error) {
    return { type: "readFailure", error };
  }
  if (value === undefined) return { type: "absent" };
  if (!isNativeDraftCapabilityRecord(value)) return { type: "invalid" };
  if (
    value.capabilityId !== pointer.capabilityId
    || value.endpoint !== pointer.endpoint
    || value.draftCode !== pointer.draftCode
    || value.seatIndex !== pointer.seatIndex
    || value.participant !== pointer.participant
  ) {
    return { type: "mismatch" };
  }
  return { type: "present", record: value };
}

// ── Native Draft Pending Command ──────────────────────────────────────

/** The one key of a seat's pending command record. */
function nativeDraftCommandKey(seat: NativeDraftCommandSeat & { endpoint: string }): string {
  return NATIVE_DRAFT_COMMAND_PREFIX + JSON.stringify([seat.endpoint, seat.draftCode, seat.seatIndex]);
}

function isPositiveSafeInteger(value: unknown): value is number {
  return Number.isSafeInteger(value) && (value as number) > 0;
}

/** Whether `frame` is a `DraftAction` frame naming the record's draft, request id and generation. */
function draftCommandFrameMatches(
  frame: string,
  command: Pick<NativeDraftCommand, "draftCode" | "requestId" | "generation">,
): boolean {
  let parsed: unknown;
  try {
    parsed = JSON.parse(frame);
  } catch {
    return false;
  }
  if (!isRecord(parsed) || parsed.type !== "DraftAction" || !isRecord(parsed.data)) return false;
  const { data } = parsed;
  return data.draft_code === command.draftCode
    && data.request_id === command.requestId
    && data.stream_generation === command.generation
    && isRecord(data.action);
}

/** A well-formed pending command record, whose frame matches its fields; its age is not judged here. */
function isPendingNativeDraftCommand(value: unknown): value is PendingNativeDraftCommand {
  return isRecord(value)
    && isCanonicalNativeEndpoint(value.endpoint)
    && isNonEmptyString(value.draftCode)
    && isNonnegativeInteger(value.seatIndex)
    && isNonEmptyString(value.playerToken)
    && isPositiveSafeInteger(value.generation)
    && isPositiveSafeInteger(value.requestId)
    && typeof value.frame === "string"
    && isPositiveFiniteNumber(value.timestamp)
    && draftCommandFrameMatches(value.frame, {
      draftCode: value.draftCode,
      requestId: value.requestId,
      generation: value.generation,
    });
}

/**
 * Saves a seat's pending command before its first send, in one transaction
 * with the read of the record it replaces. Throws on invalid input before any
 * transaction. A stored record of the same token at a newer generation is
 * kept and the save answers `"superseded"`: another tab holds the seat under
 * a newer attachment. Anything else at the key (nothing, an invalid record,
 * another token's, or the same token's at an equal or older generation) is
 * replaced, and the save answers `"saved"` once its transaction completes.
 * Any storage failure rejects.
 */
export async function savePendingNativeDraftCommand(
  input: NativeDraftCommand,
): Promise<"saved" | "superseded"> {
  const record = {
    endpoint: input.endpoint,
    draftCode: input.draftCode,
    seatIndex: input.seatIndex,
    playerToken: input.playerToken,
    generation: input.generation,
    requestId: input.requestId,
    frame: input.frame,
    timestamp: Date.now(),
  };
  if (!isPendingNativeDraftCommand(record)) throw new Error("Invalid native draft command record");
  const change = await mutateDraftRecordIf(nativeDraftCommandKey(record), (stored) => (
    isPendingNativeDraftCommand(stored)
      && stored.playerToken === record.playerToken
      && stored.generation > record.generation
      ? { type: "keep" }
      : { type: "put", value: record }
  ));
  return change === "keep" ? "superseded" : "saved";
}

/**
 * Reads a seat's pending command record. Never mutates. A malformed record,
 * or one whose frame or fields do not match the seat, is `invalid`; another
 * token's record is `absent` for this seat, and so is everything for a seat
 * with no canonical endpoint, which is not read. Its age is not judged: the
 * record stays eligible for as long as its seat's native capability loads,
 * and the server's definitive answer to the command clears it.
 */
export async function loadPendingNativeDraftCommand(
  seat: NativeDraftCommandSeat,
): Promise<PendingNativeDraftCommandLoadResult> {
  const { endpoint } = seat;
  if (!isCanonicalNativeEndpoint(endpoint)) return { type: "absent" };
  let value: unknown;
  try {
    value = await get<unknown>(nativeDraftCommandKey({ ...seat, endpoint }), getDraftStore());
  } catch (error) {
    return { type: "readFailure", error };
  }
  if (value === undefined) return { type: "absent" };
  if (
    !isPendingNativeDraftCommand(value)
    || value.endpoint !== endpoint
    || value.draftCode !== seat.draftCode
    || value.seatIndex !== seat.seatIndex
  ) {
    return { type: "invalid" };
  }
  if (value.playerToken !== seat.playerToken) return { type: "absent" };
  return { type: "present", record: value };
}

/**
 * Removes a seat's pending command record only when it is exactly this
 * command: the same token, generation and request id. Anything else at the
 * key stays, and so does everything when IndexedDB is unavailable.
 */
export async function clearPendingNativeDraftCommand(
  command: Omit<NativeDraftCommand, "frame">,
): Promise<void> {
  const { endpoint } = command;
  if (!isCanonicalNativeEndpoint(endpoint)) return;
  await removeDraftRecordIf(
    nativeDraftCommandKey({ ...command, endpoint }),
    (value) => isPendingNativeDraftCommand(value)
      && value.playerToken === command.playerToken
      && value.generation === command.generation
      && value.requestId === command.requestId,
  );
}

/**
 * What a native republication did. Either way `settled` settles once the
 * private records it may remove are dealt with.
 */
export type NativeDraftRepublication =
  | { readonly status: "published"; readonly settled: Promise<void> }
  | { readonly status: "superseded"; readonly settled: Promise<void> };

/**
 * Writes `pointer` only while the stored text is still `capture`, read and
 * written in one synchronous step. Otherwise it writes and removes nothing of
 * the stored pointer's, and removes this capability's record only once no
 * pointer names it. Throws on a pointer that does not validate or names
 * another capability than the capture, and as the read or the write does.
 */
function republishNativeBody(
  step: PointerStep,
  capture: NativeDraftPointerCapture,
  pointer: ActiveNativeDraftPointer,
): NativeDraftRepublication {
  if (!isActiveNativeDraftPointer(pointer) || nativePointerCapabilityId(capture.raw) !== pointer.capabilityId) {
    throw new Error("Invalid native draft recovery pointer");
  }
  const settled = replaceActiveDraftPointerIfCurrent(
    step,
    nativePointerText(pointer),
    (stored) => stored === capture.raw,
  );
  return settled === null
    ? {
        status: "superseded",
        settled: step.afterRecorded(() => removeUnnamedNativeDraftCapability(pointer.capabilityId)),
      }
    : { status: "published", settled };
}

/**
 * A native republication compared and written inside the recovery-pointer
 * transaction; otherwise as `ActiveDraftPointerTxn.republishNative`. Rejects
 * with `ActiveDraftPointerUnavailableError`, writing nothing, when the
 * transaction cannot run or its result cannot be recorded (a write it cannot
 * undo stays until a later step restores the recorded pointer), and on what
 * the republication throws.
 */
export async function republishActiveNativeDraft(
  capture: NativeDraftPointerCapture,
  pointer: ActiveNativeDraftPointer,
): Promise<NativeDraftRepublication> {
  return committedPointerStep(await withActiveDraftPointer((txn) => txn.republishNative(capture, pointer)));
}

/**
 * Removes the native pointer only when its stored text is still the captured
 * text, and says whether it did.
 */
function clearNativeIfCurrentBody(capture: NativeDraftPointerCapture): boolean {
  try {
    if (localStorage.getItem(ACTIVE_DRAFT_GUEST_KEY) !== capture.raw) return false;
    localStorage.removeItem(ACTIVE_DRAFT_GUEST_KEY);
    return true;
  } catch {
    // Unavailable storage is not evidence that this caller owns the pointer.
    return false;
  }
}

/**
 * Removes the native pointer only when its stored text is still the captured
 * text, compared and removed inside the recovery-pointer transaction, and
 * says whether it did. A transaction that cannot run, or whose result cannot
 * be recorded, removes nothing (a removal it cannot undo stays until a later
 * step restores the recorded pointer).
 */
export async function clearActiveNativeDraftIfCurrent(capture: NativeDraftPointerCapture): Promise<boolean> {
  const cleared = await withActiveDraftPointer((pointer) => pointer.clearNativeIfCurrent(capture));
  return cleared.status === "committed" && cleared.value;
}

/**
 * Clears a native pointer a resume cannot use (malformed, or leading to an
 * absent, invalid or mismatched record) when its stored text is still the
 * captured text, and then the private record it names, which no pointer leads
 * to any more.
 */
export async function clearUnusableNativeDraft(capture: NativeDraftPointerCapture): Promise<void> {
  if (!(await clearActiveNativeDraftIfCurrent(capture))) return;
  const capabilityId = nativePointerCapabilityId(capture.raw);
  if (capabilityId !== null) await removeUnnamedNativeDraftCapability(capabilityId);
}

/**
 * The guest's exact-clear rule for a native capability: its private record
 * goes only when it is a well-formed record of this token and name, whatever
 * its age, and a pointer naming this capability, current or lapsed, goes
 * whatever record sits behind it. Malformed and another token's records stay.
 */
export async function clearNativeDraftCapability(hold: NativeDraftCapabilityHold): Promise<void> {
  await removeDraftRecordIf(
    NATIVE_DRAFT_CAPABILITY_PREFIX + hold.capabilityId,
    (value) => isNativeDraftCapabilityOf(value, hold),
  );
  // The pointer is read and removed inside one recovery-pointer transaction.
  await withActiveDraftPointer((txn) => {
    const active = inspectActiveNativeDraft();
    if (active.type !== "present" && active.type !== "lapsed") return;
    const { pointer, capture } = active;
    if (
      pointer.capabilityId === hold.capabilityId
      && pointer.endpoint === hold.endpoint
      && pointer.draftCode === hold.draftCode
    ) {
      txn.clearNativeIfCurrent(capture);
    }
  });
}

/**
 * Writes the deck command before it enters the transport.  The key is owned by
 * the participant (not the pod), so a host reload or a dropped DataChannel
 * cannot turn an accepted deck into a lost UI submission.
 */
export async function saveDraftDeckSubmission(
  hostPeerId: string,
  submission: Omit<PersistedDraftDeckSubmission, "hostPeerId" | "timestamp">,
): Promise<void> {
  const roomCode = parseRoomCode(submission.roomCode);
  if (!roomCode) throw new Error("Invalid draft room code");
  const value: PersistedDraftDeckSubmission = {
    hostPeerId,
    draftCode: submission.draftCode,
    roomCode,
    draftToken: submission.draftToken,
    submissionId: submission.submissionId,
    mainDeck: [...submission.mainDeck],
    commanders: [...submission.commanders],
    ...(submission.companion !== undefined ? { companion: submission.companion } : {}),
    ...validateDraftDeckExactIntent({ ...submission }),
    timestamp: Date.now(),
  };
  await set(`${DRAFT_DECK_SUBMISSION_PREFIX}${hostPeerId}`, value, getDraftStore());
}

export async function loadDraftDeckSubmission(
  hostPeerId: string,
  identity?: Pick<PersistedDraftDeckSubmission, "roomCode" | "draftToken">,
): Promise<PersistedDraftDeckSubmission | null> {
  try {
    const roomCode = identity && parseRoomCode(identity.roomCode);
    if (identity && !roomCode) return null;
    const value = await get<unknown>(
      `${DRAFT_DECK_SUBMISSION_PREFIX}${hostPeerId}`,
      getDraftStore(),
    );
    if (!isPersistedDraftDeckSubmission(value) || value.hostPeerId !== hostPeerId) return null;
    if (identity && (value.roomCode !== roomCode || value.draftToken !== identity.draftToken)) {
      return null;
    }
    return value;
  } catch {
    return null;
  }
}

/**
 * Removes the outbox only when it is this owner's and, given a submission id,
 * only that submission; anything else at the key, malformed storage included,
 * stays, and so does everything when IndexedDB is unavailable.
 */
export async function clearDraftDeckSubmission(
  owner: DraftDeckSubmissionOwner,
  submissionId?: string,
): Promise<void> {
  await removeDraftRecordIf(
    `${DRAFT_DECK_SUBMISSION_PREFIX}${owner.hostPeerId}`,
    (value) => isPersistedDraftDeckSubmission(value)
      && value.hostPeerId === owner.hostPeerId
      && value.roomCode === parseRoomCode(owner.roomCode)
      && value.draftToken === owner.draftToken
      && (submissionId === undefined || value.submissionId === submissionId),
  );
}

function isPersistedDraftDeckSubmission(value: unknown): value is PersistedDraftDeckSubmission {
  if (!isRecord(value)) return false;
  try {
    // An outbox is replayable only if its deck intent passes the wire decoder.
    validateDraftDeckSubmission(value);
  } catch {
    return false;
  }
  return typeof value.hostPeerId === "string"
    && isNonEmptyString(value.draftCode)
    && isCanonicalRoomCode(value.roomCode)
    && isNonEmptyString(value.draftToken);
}

function isPersistedDraftGuestSession(value: unknown): value is PersistedDraftGuestSession {
  if (!isRecord(value)) return false;
  return isNonEmptyString(value.hostPeerId)
    && isNonEmptyString(value.draftToken)
    && isNonnegativeInteger(value.seatIndex)
    && typeof value.draftCode === "string"
    && isCanonicalRoomCode(value.roomCode)
    && isNonEmptyString(value.displayName)
    && isPositiveFiniteNumber(value.timestamp)
    && isOptionalCapabilityId(value.capabilityId);
}

/** A participant-owned outbox survives a reload until the pod host acks it. */
export async function saveDraftSettlementOutbox(settlement: DraftMatchSettlement): Promise<void> {
  try {
    await set(draftSettlementKey(settlement.binding), settlement, getDraftStore());
  } catch (err) {
    console.warn("[draftPersistence] settlement outbox write failed:", err);
  }
}

export async function loadDraftSettlementOutbox(
  binding: DraftMatchBinding,
): Promise<DraftMatchSettlement | null> {
  try {
    const settlement = await get<DraftMatchSettlement>(draftSettlementKey(binding), getDraftStore());
    return settlement && sameSettlementBinding(settlement.binding, binding) ? settlement : null;
  } catch {
    return null;
  }
}

export async function clearDraftSettlementOutbox(binding: DraftMatchBinding): Promise<void> {
  try {
    await del(draftSettlementKey(binding), getDraftStore());
  } catch {
    /* best-effort; retry remains safe */
  }
}

/** Participant-owned journal retained until every command is receipted. */
export async function saveDraftIntergameCommands(
  matchId: string,
  commands: DraftIntergameCommand[],
): Promise<void> {
  try {
    await set(DRAFT_INTERGAME_PREFIX + matchId, commands, getDraftStore());
  } catch (err) {
    console.warn("[draftPersistence] intergame command write failed:", err);
  }
}

export async function loadDraftIntergameCommands(matchId: string): Promise<DraftIntergameCommand[]> {
  try {
    return await get<DraftIntergameCommand[]>(DRAFT_INTERGAME_PREFIX + matchId, getDraftStore()) ?? [];
  } catch {
    return [];
  }
}

export async function clearDraftIntergameCommands(matchId: string): Promise<void> {
  try {
    await del(DRAFT_INTERGAME_PREFIX + matchId, getDraftStore());
  } catch {
    /* best-effort */
  }
}

function draftSettlementKey(binding: DraftMatchBinding): string {
  return `${DRAFT_SETTLEMENT_PREFIX}${binding.podId}:${binding.matchId}`;
}

/** Legacy or cross-round outboxes are never eligible for settlement replay. */
function sameSettlementBinding(left: DraftMatchBinding, right: DraftMatchBinding): boolean {
  return left.podId === right.podId
    && left.matchId === right.matchId
    && left.round === right.round
    && left.sessionKey === right.sessionKey
    && left.lease === right.lease
    && left.nonce === right.nonce
    && left.revision === right.revision
    && left.matchAuthoritySeat === right.matchAuthoritySeat;
}

export { isDraftRoomLaunchForSeat } from "../network/draftProtocol";

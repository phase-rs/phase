import { del, delMany, get, keys, promisifyRequest, set, setMany, update } from "idb-keyval";

import type {
  EngineAdapter,
  FormatConfig,
  GameState,
  MatchConfig,
  PersistedGameState,
  PlayerId,
} from "../adapter/types";
import { decodeTrustedCheckpoint, isCustomGameFormat } from "../adapter/types";
import { formatMetadata } from "../data/formatRegistry";
import type { SeatState } from "../multiplayer/seatTypes";
import {
  clearWsSession,
  matchesStoredWsSession,
  type FullSessionKey,
  type WsSessionIdentity,
} from "./multiplayerSession";
import { sameFullSessionKey } from "./fullSessionKey";
import { ACTIVE_GAME_CHANGED_EVENT, notifyActiveGameChange } from "./activeGameChange";
import type { P2PSessionKey } from "./p2pSession";
import type { DraftRoomHostAdmission } from "../network/draftProtocol";
import { isValidP2PTerminalResult, loadP2PTerminalResult, type P2PTerminalResult } from "./p2pTerminalResult";
import { ACTIVE_GAME_KEY, GAME_CHECKPOINTS_PREFIX, GAME_KEY_PREFIX } from "../constants/storage";
import { getGameStore, isTerminalPersistedState } from "./gamePersistenceStore";
import type { SaveReply, SaveRequest } from "./gamePersistenceWorker";

/** Snapshot of an AI seat's configuration at game-start time. `deckId` is read
 *  once, at a fresh game start, to pick the seat's deck (`null` = Random;
 *  absent = fall back to the single-player preferences). After start the
 *  per-seat deck is baked into the engine's persisted `GameState`, so on resume
 *  `deckId` is informational only. `difficulty` is load-bearing at both points:
 *  the AI controller needs it on resume to reconstruct the per-seat policy. */
export interface AiSeatMeta {
  difficulty: string;
  deckId?: string | null;
  deckName?: string | null;
}

/**
 * Credentials to reconnect a suspended native-engine solo (AI) game.
 *
 * Native games are server-authoritative: the game state lives in the local
 * phase-server's `games.db`, never in IndexedDB. The player token is issued
 * once at game creation and is the reconnect security boundary — it lives only
 * client-side, so it must be persisted here for the game to be resumable.
 * Presence of this field is what marks an `ActiveGameMeta` as a native resume
 * (which has no local `saveGame` snapshot to validate against).
 */
export interface NativeSoloSession {
  gameCode: string;
  playerId: PlayerId;
  playerToken: string;
  fullKey: FullSessionKey;
  /** Set once this game's terminal delivery is committed locally. The pointer
   *  then recovers only that result (re-display and ACK retry) and never
   *  reconnects to gameplay; it is removed when the server acknowledges. */
  terminalOnly?: true;
}

/** The server-issued identity a native solo pointer was saved for. */
export type NativeSoloSessionIdentity = Pick<NativeSoloSession, "gameCode" | "playerToken" | "fullKey">;

export interface ActiveGameMeta {
  id: string;
  mode: "ai" | "local" | "online" | "p2p-host" | "p2p-join";
  /** Default AI difficulty — retained for back-compat and for 2-player URL
   *  routing. When `aiSeats` is present it is the authoritative per-seat
   *  source; `difficulty` mirrors `aiSeats[0].difficulty`. */
  difficulty: string;
  /** Per-AI-seat config for multi-opponent AI games. Absent for online/P2P
   *  modes and for pre-migration saved games. */
  aiSeats?: AiSeatMeta[];
  /** Full setup-time format config for local games that started outside the
   *  dedicated setup page. URL params carry the format name; this preserves
   *  custom knobs like player count limits, starting life, and deck size. */
  formatConfig?: FormatConfig;
  /** Bare 5-char room code for P2P guest resume. */
  p2pRoomCode?: string;
  /** Present for native-engine solo (AI) games hosted by the local
   *  phase-server. Its presence marks this pointer as a native resume; on
   *  resume the client reconnects to the server session rather than loading a
   *  local snapshot. Absent for in-browser (WASM) AI games. */
  nativeSession?: NativeSoloSession;
  /** The launch URL's `pile` param; absent = the default pile. */
  pile?: string;
  /** The launch URL's `first` param; absent = random. */
  first?: "play" | "draw";
}

/**
 * Persistent snapshot of a P2P host session so a reloaded/crashed host
 * can resume the game on the same room code. Mirrors the server-side
 * `PersistedSession` pattern in `server-core::persist`:
 *
 * - The engine's trusted state envelope lives in a separate IDB record via
 *   `saveGame` (written on every action). This record is only written on
 *   lifecycle events (guest join, reconnect, game start, kick, elim).
 * - `playerTokens` is keyed by PlayerId numeric value so non-contiguous
 *   seats (e.g., pre-game disconnect + rejoin) round-trip correctly.
 * - `kickedTokens` and `eliminatedSeats` preserve security / semantic
 *   invariants across restart — without them, a kicked guest could
 *   reconnect on a resumed host, and a conceded guest could re-enter
 *   the seat the engine thinks is eliminated.
 */
export interface PersistedP2PHostSession {
  gameId: string;
  /** Bare 5-char room code; the PeerJS prefix is reattached by `hostRoom`. */
  roomCode: string;
  /** Stable authority identity. A resumed host claims a fresh incarnation. */
  sessionKey: P2PSessionKey;
  brokerGameCode?: string;
  useBroker: boolean;
  /** PlayerId.0 → token. PlayerId 0 is the host's own slot. */
  playerTokens: Record<number, string>;
  /** PlayerId.0 → deck submitted by that guest (pre-game data). */
  guestDecks: Record<number, unknown>;
  /**
   * PlayerId.0 → display name the guest sent with its deck. A reconnecting
   * guest's `reconnect` frame carries no name, so the host's copy is the only
   * one that survives a host refresh. Optional: sessions saved before this
   * field existed resume with commander/fallback labels.
   */
  guestNames?: Record<number, string>;
  /** PlayerId.0 → resolved AI deck for AI-controlled seats. */
  aiDecks?: Record<number, unknown>;
  /** Tokens that were kicked — refused on reconnect on resume. */
  kickedTokens: string[];
  /** PlayerId.0 values that conceded. */
  eliminatedSeats: number[];
  playerCount: number;
  formatConfig?: FormatConfig;
  matchConfig?: MatchConfig;
  hostDeckData: unknown;
  /** True once `initializeGame` has run; false while still in lobby. */
  gameStarted: boolean;
  seatState?: SeatState;
  draftRoom?: {
    admission: DraftRoomHostAdmission;
    recoverUntil: number;
    tokenAuthenticated?: true;
    closed?: true;
  };
  /**
   * Native AI driver failure retained so reconnecting guests receive the same
   * terminal fault after the resumed host has restored their state snapshot.
   */
  nativeAiDriverFault?: NativeAiDriverFault;
  /**
   * Present when the desktop host delegated authority to its local
   * phase-server. The server persists the game state; IndexedDB retains only
   * the opaque credentials needed to reconnect each host-local viewer.
   */
  nativeSession?: NativeP2PServerSession;
}

export interface NativeAiDriverFault {
  id: number;
  revision: number;
  message: string;
}

export interface NativeP2PServerSession {
  gameCode: string;
  fullKey: FullSessionKey;
  /** Native player token keyed by the matching P2P player id. */
  playerTokens: Record<number, string>;
}

type LegacyDeckSizeType = "Minimum" | "Exactly";

function asRecord(value: unknown): Record<string, unknown> | undefined {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown>
    : undefined;
}

/** Resolve the old numeric field's discriminant from engine-authored rules. */
function legacyDeckSizeType(
  formatConfig: Record<string, unknown>,
): LegacyDeckSizeType | undefined {
  const format = formatConfig.format;
  if (typeof format !== "string") return undefined;

  const builtInMetadata = formatMetadata(format as FormatConfig["format"]);
  if (builtInMetadata) return builtInMetadata.default_config.deck_size.type;

  if (!isCustomGameFormat(format)) return undefined;
  const structural = asRecord(asRecord(formatConfig.custom_rules)?.structural);
  const deckSize = asRecord(structural?.deck_size);
  return deckSize?.type === "Minimum" || deckSize?.type === "Exactly"
    ? deckSize.type
    : undefined;
}

/**
 * Convert the pre-Commander-Draft save spelling of FormatConfig.deck_size.
 *
 * Protocol v42 changed this field from a bare number to DeckSizeRule. Network
 * peers are version-gated, but IndexedDB saves survive upgrades and have no
 * protocol handshake to reject them. A legacy local save therefore reached
 * Rust deserialization with e.g. `deck_size: 100` and was discarded by the
 * resume fallback. The engine registry (for built-ins) or persisted engine
 * custom rules supplies the discriminant; without either authority the old
 * value is left untouched so engine restore fails closed rather than guessing.
 */
function normalizeLegacyDeckSizeRule(
  formatConfig: Record<string, unknown>,
): Record<string, unknown> {
  if (!Number.isInteger(formatConfig.deck_size)) return formatConfig;

  const magnitude = formatConfig.deck_size as number;
  const variant = legacyDeckSizeType(formatConfig);
  if (!variant) return formatConfig;
  return {
    ...formatConfig,
    deck_size: { type: variant, data: magnitude },
  };
}

/** Normalize only the persisted state boundary; never mutate the IDB object. */
export function migratePersistedGameState<T extends PersistedGameState>(state: T): T {
  const envelope = "state" in state;
  const gameState = (envelope ? state.state : state) as GameState;
  const formatConfig = gameState.format_config;
  if (!formatConfig || typeof formatConfig !== "object") return state;

  const rawFormatConfig = formatConfig as unknown as Record<string, unknown>;
  const normalized = normalizeLegacyDeckSizeRule(rawFormatConfig);
  if (normalized === rawFormatConfig) return state;

  const nextState = { ...gameState, format_config: normalized as unknown as FormatConfig };
  return (envelope ? { ...state, state: nextState } : nextState) as T;
}

const P2P_HOST_KEY_PREFIX = "phase-p2p-host:";
const FULL_TERMINAL_CLEANUP_PREFIX = "phase-full-terminal-cleanup:";

export interface FullTerminalCleanupDelivery {
  recipient: PlayerId;
  deliveryId: string;
  credential: string;
}

/** Cleanup authority contains no private final view and cannot resume gameplay. */
export interface FullTerminalCleanupObligation {
  gameId: string;
  p2pSessionKey: P2PSessionKey;
  p2pTerminalId: string;
  p2pResult: P2PTerminalResult;
  fullKey: FullSessionKey;
  terminalRevision: number;
  deliveries: FullTerminalCleanupDelivery[];
}

const gameWriteQueues = new Map<string, Promise<void>>();

// A worker opens its IDB transaction after the page posts the save. Hold an
// exclusive origin-wide lock through its acknowledgement. Other operations
// share the lock so a resume can still supersede an unadmitted local write.
function withCheckpointLock<T>(gameId: string, mode: LockMode, operation: () => Promise<T>): Promise<T> {
  const locks = globalThis.navigator?.locks;
  return locks ? locks.request(GAME_KEY_PREFIX + gameId, { mode }, operation) : operation();
}

/** Serialize lifecycle writes so a delayed autosave cannot follow terminal cleanup. */
async function withGameWriteLock<T>(
  gameId: string, operation: () => Promise<T>, { mode = "shared", retryRefusal = false }: {
    mode?: LockMode; retryRefusal?: boolean;
  } = {},
): Promise<T> {
  const previous = gameWriteQueues.get(gameId);
  let release!: () => void;
  const next = new Promise<void>((resolve) => { release = resolve; });
  const queued = previous ? previous.then(() => next) : next;
  gameWriteQueues.set(gameId, queued);
  // Request the first lock immediately. Later local writes queue behind it.
  if (previous) await previous;
  try {
    if (!retryRefusal) return await withCheckpointLock(gameId, mode, operation);
    // Keep the same local queue position. Never repeat an admitted operation,
    // even if its transaction or worker subsequently fails.
    let admitted = false;
    try {
      return await withCheckpointLock(gameId, mode, () => {
        admitted = true;
        return operation();
      });
    } catch (error) {
      if (admitted) throw error;
      return await withCheckpointLock(gameId, mode, operation);
    }
  } finally {
    release();
    if (gameWriteQueues.get(gameId) === queued) gameWriteQueues.delete(gameId);
  }
}

function cleanupKey(gameId: string): string {
  return FULL_TERMINAL_CLEANUP_PREFIX + gameId;
}

function isValidCleanupObligation(value: unknown, gameId?: string): value is FullTerminalCleanupObligation {
  if (!value || typeof value !== "object") return false;
  const owner = value as Partial<FullTerminalCleanupObligation>;
  const result = owner.p2pResult;
  const fullKey = owner.fullKey;
  const deliveries = owner.deliveries;
  if (
    typeof owner.gameId !== "string"
    || owner.gameId.length === 0
    || (gameId !== undefined && owner.gameId !== gameId)
    || owner.p2pSessionKey !== result?.key
    || owner.p2pTerminalId !== result?.terminalId
    || owner.terminalRevision !== result?.revision
    || !isValidP2PTerminalResult(result)
    || result.recipient !== 0
    || !fullKey
    || typeof fullKey.game_code !== "string"
    || fullKey.game_code.length === 0
    || !Number.isSafeInteger(fullKey.generation)
    || fullKey.generation <= 0
    || !Array.isArray(deliveries)
    || deliveries.length === 0
  ) return false;
  const recipients = new Set<number>();
  const ids = new Set<string>();
  for (const delivery of deliveries) {
    if (
      !delivery
      || !Number.isSafeInteger(delivery.recipient)
      || delivery.recipient < 0
      || typeof delivery.deliveryId !== "string"
      || delivery.deliveryId.length === 0
      || ids.has(delivery.deliveryId)
      || typeof delivery.credential !== "string"
      || delivery.credential.length === 0
      || recipients.has(delivery.recipient)
      || Object.prototype.hasOwnProperty.call(delivery, "finalView")
    ) return false;
    recipients.add(delivery.recipient);
    ids.add(delivery.deliveryId);
  }
  return recipients.has(0);
}

async function hasTerminalCleanup(gameId: string): Promise<boolean> {
  return await get<unknown>(cleanupKey(gameId), getGameStore()) !== undefined;
}

// Document lifetime: replacing or disposing an engine must not cancel an admitted save.
const SAVE_ACK_TIMEOUT_MS = 20_000;
let workerStarted = false;
let readyWorker: Worker | undefined;
let nextSaveId = 0;
const pendingSaves = new Map<number, { resolve(saved: boolean): void; reject(error: Error): void }>();

function disableSaveWorker(worker: Worker, failure: Error): void {
  readyWorker = undefined;
  worker.onmessage = worker.onerror = worker.onmessageerror = null;
  // Stop the writer BEFORE rejecting any request and releasing its Web Lock.
  // Already-open IDB transactions precede subsequent reads. Never replay them.
  worker.terminate();
  for (const pending of pendingSaves.values()) pending.reject(failure);
  pendingSaves.clear();
}

function startSaveWorker(): void {
  if (workerStarted) return;
  workerStarted = true;
  let worker: Worker;
  try {
    worker = new Worker(new URL("./gamePersistenceWorker.ts", import.meta.url), { type: "module" });
  } catch {
    return;
  }
  const disable = () => disableSaveWorker(worker, new Error("Game save worker failed"));
  worker.onerror = disable;
  worker.onmessageerror = disable;
  worker.onmessage = ({ data }: MessageEvent<SaveReply>) => {
    if (data.type === "ready") {
      readyWorker = worker;
      return;
    }
    if (data.type === "unavailable") return disable();
    const pending = pendingSaves.get(data.id);
    if (!pending) return;
    pendingSaves.delete(data.id);
    if (data.type === "error") pending.reject(new Error(data.message));
    else pending.resolve(data.saved);
  };
}

// ── Game State (IndexedDB) ──────────────────────────────────────────────

export async function saveGame(gameId: string, state: PersistedGameState): Promise<void> {
  if (isTerminalPersistedState(state)) {
    // A terminal StateUpdate can arrive before its recipient-specific GameOver
    // envelope. The latter carries the terminal access record, so this path
    // must not clear resumable state before that record has been committed.
    return;
  }
  try {
    await withGameWriteLock(gameId, async () => {
      if (await blocksLocalSave(gameId)) return;
      await set(GAME_KEY_PREFIX + gameId, state, getGameStore());
    });
  } catch (err) {
    console.warn("[saveGame] IndexedDB write failed:", err);
  }
}

// Retirement can interrupt the pre-admission lookup, never the posted save.
// Otherwise a queued exclusive writer can keep a successor read behind a
// canceled resume that still holds a shared lock.
async function canAdmitLocalSave(gameId: string, retired: AbortSignal): Promise<boolean> {
  if (retired.aborted) return false;
  let cancel!: () => void;
  const canceled = new Promise<boolean>((resolve) => { cancel = () => resolve(false); });
  retired.addEventListener("abort", cancel);
  try {
    return await Promise.race([blocksLocalSave(gameId).then((pending) => !pending), canceled]);
  } finally {
    retired.removeEventListener("abort", cancel);
  }
}

/** Write already-captured trusted bytes only while their local session owns the save. */
export async function saveOwnedLocalGame(
  gameId: string,
  state: PersistedGameState | string,
  ownsWrite: () => boolean,
  prunedCheckpoints?: PersistedGameState[],
  retired?: AbortSignal,
): Promise<boolean> {
  if (typeof state !== "string" && isTerminalPersistedState(state)) return false;
  // Choose before queuing: a worker becoming ready during a shared operation
  // must not turn that operation into an uncoordinated worker save.
  let worker: Worker | undefined;
  if (typeof state === "string" && prunedCheckpoints === undefined && globalThis.navigator?.locks) {
    startSaveWorker();
    worker = readyWorker;
  }
  return withGameWriteLock(gameId, async () => {
    if (!ownsWrite()) return false;
    const allowed = retired && globalThis.navigator?.locks
      ? await canAdmitLocalSave(gameId, retired)
      : !await blocksLocalSave(gameId);
    if (!allowed || retired?.aborted || !ownsWrite()) return false;
    if (typeof state === "string") {
      if (worker && worker === readyWorker) {
        const id = ++nextSaveId;
        const result = new Promise<boolean>((resolve, reject) => pendingSaves.set(id, { resolve, reject }));
        try {
          worker.postMessage({ id, key: GAME_KEY_PREFIX + gameId, json: state } satisfies SaveRequest);
          const postedTo = worker;
          const timeout = setTimeout(() => {
            disableSaveWorker(postedTo, new Error("Game save worker timed out"));
          }, SAVE_ACK_TIMEOUT_MS);
          return result.finally(() => clearTimeout(timeout));
        } catch {
          // A synchronous throw means the message was never queued.
          pendingSaves.delete(id);
        }
      }
      state = decodeTrustedCheckpoint(state);
      if (isTerminalPersistedState(state)) return false;
    }
    const store = getGameStore();
    if (prunedCheckpoints === undefined) {
      await set(GAME_KEY_PREFIX + gameId, state, store);
    } else {
      await setMany([
        [GAME_KEY_PREFIX + gameId, state],
        [GAME_CHECKPOINTS_PREFIX + gameId, prunedCheckpoints],
      ], store);
    }
    return true;
  }, { mode: worker ? "exclusive" : "shared" });
}

/**
 * Writes a known-resumable authority snapshot. Resume initialization uses this
 * strict boundary before a host may publish or accept a reconnect: swallowing
 * a failed write there could replay an already-consumed automation session.
 */
export async function saveResumableGameStrict(
  gameId: string,
  state: PersistedGameState,
): Promise<void> {
  if (isTerminalPersistedState(state)) {
    throw new Error("Refusing to retain a terminal game as resumable state");
  }
  await withGameWriteLock(gameId, async () => {
    if (await blocksLocalSave(gameId)) {
      throw new Error("Terminal cleanup is pending; gameplay cannot be resumed");
    }
    await set(GAME_KEY_PREFIX + gameId, state, getGameStore());
  });
}

/**
 * Persist the engine's trusted envelope whenever this adapter owns an engine;
 * adapters that only hold a public remote view retain the legacy raw snapshot.
 */
export async function saveAuthoritativeGame(
  gameId: string,
  adapter: EngineAdapter,
  fallbackState: GameState,
): Promise<void> {
  await saveGame(gameId, await authoritativePersistenceState(adapter, fallbackState));
}

/** Commit the engine-authored initial snapshot before a fresh game can start. */
export async function saveAuthoritativeGameStrict(
  gameId: string,
  adapter: EngineAdapter,
  fallbackState: GameState,
): Promise<void> {
  await saveResumableGameStrict(gameId, await authoritativePersistenceState(adapter, fallbackState));
}

/**
 * Capture the engine-authored trusted envelope for a persistence boundary
 * (saves, undo checkpoints). Rendered screen states are viewer projections
 * (`wire_projection`) that the restore ingress fails closed on, so anything
 * that may later be restored must come from this boundary. Returns null when
 * the adapter holds no local engine — callers push/save nothing restorable
 * rather than an unrestorable projection.
 */
export async function captureTrustedCheckpoint(
  adapter: EngineAdapter,
): Promise<PersistedGameState | null> {
  const trustedJson = await adapter.exportPersistenceState?.();
  return trustedJson ? JSON.parse(trustedJson) as PersistedGameState : null;
}

async function authoritativePersistenceState(
  adapter: EngineAdapter,
  fallbackState: GameState,
): Promise<PersistedGameState> {
  return (await captureTrustedCheckpoint(adapter)) ?? fallbackState;
}

// A pending local concession must survive Back and reload. Keep the intent
// separate from the active pointer, which another game can replace.
const pendingDiscards = new Set<string>();
const discardKey = (gameId: string) => "phase-conceded:" + gameId;

export function markConceded(gameId: string): void {
  // sessionStorage can survive a reload even if the origin-wide quota is full.
  pendingDiscards.add(gameId);
  for (const storage of ["localStorage", "sessionStorage"] as const) {
    try {
      window[storage].setItem(discardKey(gameId), "1");
      break;
    } catch { /* retain at least the current document's intent */ }
  }
}

export class GameDiscarded extends Error {}

async function wasConceded(gameId: string): Promise<boolean> {
  return needsDiscard(gameId) || await get(discardKey(gameId), getGameStore()) === true;
}

async function blocksLocalSave(gameId: string): Promise<boolean> {
  const [terminal, conceded] = await Promise.all([hasTerminalCleanup(gameId), wasConceded(gameId)]);
  return terminal || conceded;
}

export function needsDiscard(gameId: string): boolean {
  if (pendingDiscards.has(gameId)) return true;
  for (const storage of ["localStorage", "sessionStorage"] as const) {
    try {
      if (window[storage].getItem(discardKey(gameId)) === "1") return true;
    } catch { /* try the other store */ }
  }
  return false;
}

// A read may have queued before Concede. Recheck after admission and after
// the IDB read. Exclusive cleanup must run outside the shared lock.
const discarded = Symbol("discarded checkpoint");
async function readCheckpoint<T>(gameId: string, read: () => Promise<T>): Promise<T | typeof discarded> {
  if (needsDiscard(gameId)) return discarded;
  return withCheckpointLock<T | typeof discarded>(gameId, "shared", async () => {
    if (needsDiscard(gameId)) return discarded;
    const value = await read();
    return await wasConceded(gameId) ? discarded : value;
  });
}

async function readSavedGame(gameId: string, strict: boolean): Promise<PersistedGameState | null> {
  const saved = await readCheckpoint(gameId, () => {
    const record = readGameRecord(gameId);
    return strict ? record : record.catch(() => null);
  });
  if (saved !== discarded) return saved;
  if (needsDiscard(gameId)) await clearGameStrict(gameId);
  throw new GameDiscarded();
}

export function loadGame(gameId: string): Promise<PersistedGameState | null> {
  return readSavedGame(gameId, false);
}

/** Read a saved game without interpreting an IndexedDB failure as absence. */
export function loadGameStrict(gameId: string): Promise<PersistedGameState | null> {
  return readSavedGame(gameId, true);
}

async function readGameRecord(gameId: string): Promise<PersistedGameState | null> {
  const state = await get<PersistedGameState>(GAME_KEY_PREFIX + gameId, getGameStore());
  return state === undefined ? null : migratePersistedGameState(state);
}

/** Do not roll back to the turn ring on an unconfirmed primary lookup. */
export function loadGameForRecovery(gameId: string): Promise<PersistedGameState | null> {
  return loadGameStrict(gameId).catch(() => loadGameStrict(gameId));
}

/** Best-effort callers still need the pointer if cleanup did not commit. */
export async function clearGame(gameId: string): Promise<void> {
  try {
    await clearGameStrict(gameId);
  } catch { /* keep the pointer available for retry */ }
}

/** Remove every game-scoped record before reusing a game ID for a fresh start. */
export async function clearGameStrict(gameId: string): Promise<void> {
  const pointer = activeGamePointerToken();
  // Publish retirement before waiting on the lock. Without this durable
  // fence a queued sibling writer could recreate the game after deletion.
  // Do not clear any records or the temporary intent if publication fails.
  if (needsDiscard(gameId)) await set(discardKey(gameId), true, getGameStore());
  // The active pointer changes only after the snapshot, its history and the
  // host binding commit together. The terminal cleanup obligation is separate.
  await withGameWriteLock(gameId, () => delMany([
    GAME_CHECKPOINTS_PREFIX + gameId, P2P_HOST_KEY_PREFIX + gameId, GAME_KEY_PREFIX + gameId,
  ], getGameStore()), { mode: "exclusive", retryRefusal: true });
  pendingDiscards.delete(gameId);
  for (const storage of ["localStorage", "sessionStorage"] as const) {
    try { window[storage].removeItem(discardKey(gameId)); } catch { /* storage denied */ }
  }
  if (!ownsActiveGame(gameId, pointer)) return;
  if (await hasTerminalCleanup(gameId)) return;
  if (ownsActiveGame(gameId, pointer)) clearActiveGame();
}

export async function saveFullTerminalCleanupStrict(
  obligation: FullTerminalCleanupObligation,
): Promise<void> {
  if (!isValidCleanupObligation(obligation)) {
    throw new Error("Invalid Full terminal cleanup obligation");
  }
  await withGameWriteLock(obligation.gameId, async () => {
    const key = cleanupKey(obligation.gameId);
    const existing = await get<unknown>(key, getGameStore());
    if (existing !== undefined) {
      if (JSON.stringify(existing) !== JSON.stringify(obligation)) {
        throw new Error("Conflicting Full terminal cleanup obligation");
      }
      return;
    }
    await set(key, obligation, getGameStore());
  });
}

export async function loadFullTerminalCleanupStrict(
  gameId: string,
): Promise<FullTerminalCleanupObligation | null> {
  const value = await get<unknown>(cleanupKey(gameId), getGameStore());
  if (value === undefined) return null;
  if (!isValidCleanupObligation(value, gameId)) {
    throw new Error("Stored Full terminal cleanup obligation is invalid");
  }
  return value;
}

export async function listFullTerminalCleanupStrict(): Promise<FullTerminalCleanupObligation[]> {
  const store = getGameStore();
  const matchingKeys = (await keys(store)).filter((key): key is string =>
    typeof key === "string" && key.startsWith(FULL_TERMINAL_CLEANUP_PREFIX),
  );
  const owners = await Promise.all(matchingKeys.map(async (key) => {
    const value = await get<unknown>(key, store);
    const gameId = key.slice(FULL_TERMINAL_CLEANUP_PREFIX.length);
    if (!isValidCleanupObligation(value, gameId)) {
      throw new Error("Stored Full terminal cleanup obligation is invalid");
    }
    return value;
  }));
  return owners;
}

export async function clearFullTerminalCleanupStrict(gameId: string): Promise<void> {
  await withGameWriteLock(gameId, async () => {
    await del(cleanupKey(gameId), getGameStore());
  });
  const active = loadActiveGame();
  if (active?.id === gameId) clearActiveGame();
}

// ── P2P Host Session (IndexedDB) ────────────────────────────────────────

function draftRoomClosureKey(gameId: string, lifetime: string): string {
  return `phase-draft-room-close:${JSON.stringify([gameId, lifetime])}`;
}

export function retainDraftRoomClosure(gameId: string, lifetime: string, recoverUntil: number): void {
  const key = draftRoomClosureKey(gameId, lifetime);
  if (localStorage.getItem(key) === null) localStorage.setItem(key, String(recoverUntil));
}

function readDraftRoomClosure(gameId: string, lifetime: string): number | null | undefined {
  try {
    const stored = localStorage.getItem(draftRoomClosureKey(gameId, lifetime));
    if (stored === "closed") return null; // Legacy fence without a deadline.
    if (!stored) return undefined;
    const recoverUntil = Number(stored);
    return Number.isSafeInteger(recoverUntil) ? recoverUntil : undefined;
  } catch {
    return undefined;
  }
}

export function hasRetainedDraftRoomClosure(gameId: string, lifetime: string): boolean {
  return readDraftRoomClosure(gameId, lifetime) !== undefined;
}

export function loadDraftRoomHostSessionStrict(gameId: string): Promise<PersistedP2PHostSession | null> {
  return withGameWriteLock(gameId, () => loadP2PHostSessionStrict(gameId));
}

export function assertDraftRoomHostBinding(
  saved: PersistedP2PHostSession,
  room: DraftRoomHostAdmission,
  roomCode: string,
): void {
  if (saved.draftRoom?.admission.guestVerifier !== room.guestVerifier
    || saved.draftRoom?.admission.binding.lifetime !== room.binding.lifetime
    || saved.draftRoom?.admission.binding.hostEndpoint?.roomId !== room.binding.hostEndpoint?.roomId
    || saved.draftRoom?.admission.binding.hostEndpoint?.proofKey !== room.binding.hostEndpoint?.proofKey
    || saved.roomCode !== roomCode) {
    throw new Error("Retained game host does not match the draft room");
  }
}

type DraftRoomHostStart =
  | { type: "fresh" }
  | { type: "unavailable" }
  | { type: "closed"; session: PersistedP2PHostSession | null; recoverUntil: number | null }
  | { type: "resume"; session: PersistedP2PHostSession; state: PersistedGameState | null };

export function loadDraftRoomHostStartStrict(
  gameId: string,
  room: DraftRoomHostAdmission,
  roomCode: string,
  ownsLease: () => boolean,
): Promise<DraftRoomHostStart> {
  return withGameWriteLock(gameId, async () => {
    const assertLease = () => {
      if (!ownsLease()) throw new Error("Draft room authority is no longer current");
    };
    assertLease();
    const session = await loadP2PHostSessionStrict(gameId);
    if (session) assertDraftRoomHostBinding(session, room, roomCode);
    const closedDecision = (): DraftRoomHostStart | undefined => {
      const retained = readDraftRoomClosure(gameId, room.binding.lifetime);
      if (session?.draftRoom?.closed || retained !== undefined) {
        return { type: "closed", session, recoverUntil: session?.draftRoom?.recoverUntil ?? retained ?? null };
      }
      return undefined;
    };
    assertLease();
    const closed = closedDecision();
    if (closed) return closed;
    if (!session) return { type: "fresh" };

    const state = session.gameStarted ? await readGameRecord(gameId) : null;
    const terminal = await loadP2PTerminalResult(session.sessionKey);
    assertLease();
    const closedAfterRead = closedDecision();
    if (closedAfterRead) return closedAfterRead;
    if (terminal) return { type: "unavailable" };
    if (session.gameStarted && !state) throw new Error("Draft room is missing its game checkpoint");
    return { type: "resume", session, state };
  });
}

export async function saveDraftRoomHostStrict(
  session: PersistedP2PHostSession,
  ownsWrite: () => boolean,
  state?: PersistedGameState,
): Promise<void> {
  const { gameId } = session;
  await withGameWriteLock(gameId, () => getGameStore()("readwrite", (store) => {
    const committed = promisifyRequest(store.transaction);
    const checked = new Promise<void>((resolve, reject) => {
      const key = P2P_HOST_KEY_PREFIX + gameId;
      const cleanup = store.get(cleanupKey(gameId));
      const previous = store.get(key);
      previous.onsuccess = () => {
        const retained = previous.result as PersistedP2PHostSession | undefined;
        // A new session must never displace a room that appeared before this
        // transaction, even if its own session lease is still current.
        if (cleanup.result !== undefined || !ownsWrite()
          || (retained !== undefined && retained?.sessionKey !== session.sessionKey)) {
          reject(new Error("Draft room authority is no longer current"));
          store.transaction.abort();
          return;
        }
        const room = session.draftRoom;
        const lifetime = room?.admission?.binding?.lifetime;
        const priorRoom = lifetime && retained?.draftRoom?.admission?.binding?.lifetime === lifetime
          ? retained.draftRoom : undefined;
        const next = room ? {
          ...session,
          draftRoom: {
            ...room,
            ...(priorRoom?.tokenAuthenticated ? { tokenAuthenticated: true } : {}),
            ...(priorRoom?.closed || (lifetime && hasRetainedDraftRoomClosure(gameId, lifetime)) ? { closed: true } : {}),
          },
        } : session;
        try {
          store.put(next, key);
          if (state !== undefined) store.put(state, GAME_KEY_PREFIX + gameId);
          resolve();
        } catch (error) {
          reject(error);
          store.transaction.abort();
        }
      };
    });
    return Promise.all([checked, committed]).then(() => undefined);
  }));
}

export async function saveP2PHostSession(
  gameId: string,
  session: PersistedP2PHostSession,
): Promise<void> {
  try {
    await withGameWriteLock(gameId, async () => {
      if (await hasTerminalCleanup(gameId)) return;
      await set(P2P_HOST_KEY_PREFIX + gameId, session, getGameStore());
    });
  } catch (err) {
    console.warn("[saveP2PHostSession] IndexedDB write failed:", err);
  }
}

export async function loadP2PHostSession(
  gameId: string,
): Promise<PersistedP2PHostSession | null> {
  try {
    return await loadP2PHostSessionStrict(gameId);
  } catch {
    return null;
  }
}

export async function loadP2PHostSessionStrict(gameId: string): Promise<PersistedP2PHostSession | null> {
  const session = await get<PersistedP2PHostSession>(P2P_HOST_KEY_PREFIX + gameId, getGameStore());
  if (session === undefined) return null;
  if (!session || typeof session.sessionKey !== "string" || session.sessionKey.length === 0) {
    throw new Error("Stored P2P host authority is invalid");
  }
  const lifetime = session.draftRoom?.admission?.binding?.lifetime;
  if (session.draftRoom && !session.draftRoom.closed && lifetime && hasRetainedDraftRoomClosure(gameId, lifetime)) {
    // Retry only the close latch. The transaction retains the latest contents
    // and the obligation can never close a replacement room's lifetime.
    await update<PersistedP2PHostSession | undefined>(
      P2P_HOST_KEY_PREFIX + gameId,
      (current) => current?.draftRoom?.admission?.binding?.lifetime === lifetime
        ? { ...current, draftRoom: { ...current.draftRoom, closed: true } }
        : current,
      getGameStore(),
    ).catch(() => {});
    return { ...session, draftRoom: { ...session.draftRoom, closed: true } };
  }
  return session;
}

export async function clearP2PHostSession(gameId: string): Promise<void> {
  try {
    await withGameWriteLock(gameId, async () => {
      await del(P2P_HOST_KEY_PREFIX + gameId, getGameStore());
    });
  } catch { /* best-effort */ }
}

// ── Checkpoints (IndexedDB) ─────────────────────────────────────────────

export async function saveCheckpoints(gameId: string, checkpoints: PersistedGameState[]): Promise<void> {
  try {
    await withGameWriteLock(gameId, async () => {
      if (await blocksLocalSave(gameId)) return;
      await set(GAME_CHECKPOINTS_PREFIX + gameId, checkpoints, getGameStore());
    });
  } catch { /* best effort */ }
}

export class CheckpointHistoryUnavailable extends Error {}

/** Never install an empty ring just because an existing one could not be read. */
export async function loadCheckpoints(gameId: string): Promise<PersistedGameState[]> {
  const read = () => readCheckpoint(gameId, () =>
    get<PersistedGameState[]>(GAME_CHECKPOINTS_PREFIX + gameId, getGameStore()));
  try {
    const checkpoints = await read().catch(read);
    // The caller may already have read the primary save. Do not install it
    // with empty history if the game was conceded between the two reads.
    if (checkpoints === discarded) throw new GameDiscarded();
    return checkpoints?.map((checkpoint) => migratePersistedGameState(checkpoint)) ?? [];
  } catch (cause) {
    if (cause instanceof GameDiscarded) throw cause;
    throw new CheckpointHistoryUnavailable(undefined, { cause });
  }
}

// ── Active Game Meta (localStorage — tiny, synchronous) ─────────────────

export { ACTIVE_GAME_CHANGED_EVENT, notifyActiveGameChange };

export function saveActiveGame(meta: ActiveGameMeta): void {
  try {
    localStorage.setItem(ACTIVE_GAME_KEY, JSON.stringify(meta));
    notifyActiveGameChange();
  } catch {
    /* storage denied */
  }
}

export function loadActiveGame(): ActiveGameMeta | null {
  try {
    const raw = localStorage.getItem(ACTIVE_GAME_KEY);
    if (!raw) return null;
    return JSON.parse(raw) as ActiveGameMeta;
  } catch {
    return null;
  }
}

export function clearActiveGame(): void {
  try {
    localStorage.removeItem(ACTIVE_GAME_KEY);
    notifyActiveGameChange();
  } catch {
    /* storage denied */
  }
}

/**
 * Clears the active pointer only while it is still the one a consumer read.
 * A pointer written while an async validation was in flight — another game, or
 * this game with a new session — is newer authority and survives. A denied
 * read yields a null token: ownership is then unknown, so nothing is cleared.
 */
export function clearActiveGameIfUnchanged(token: string | null): void {
  if (token === null || activeGamePointerToken() !== token) return;
  clearActiveGame();
}

/** The stored pointer exactly as written: a compare-and-delete token. */
export function activeGamePointerToken(): string | null {
  try {
    return localStorage.getItem(ACTIVE_GAME_KEY);
  } catch {
    return null;
  }
}

/**
 * Whether game cleanup may release the stored pointer: a compare-and-delete
 * against the pointer the cleanup started with. Any pointer written while the
 * cleanup awaited storage — for another game, or for this game ID with a new
 * session — is a replacement and survives. A native pointer is owned solely by
 * native terminal persistence and is released only by `clearNativeSoloSession`,
 * with its session identity checked, once its session has ended. An online
 * pointer is owned solely by online session persistence and is released only by
 * `clearOnlineSession`, with its session identity checked, once its session has
 * ended.
 */
function ownsActiveGame(gameId: string, startedWith: string | null): boolean {
  if (startedWith === null || activeGamePointerToken() !== startedWith) return false;
  const active = loadActiveGame();
  return active?.id === gameId && active.mode !== "online" && active.nativeSession === undefined;
}

function holdsNativeSoloSession(
  meta: ActiveGameMeta | null,
  gameId: string,
  expected: NativeSoloSessionIdentity,
): meta is ActiveGameMeta & { nativeSession: NativeSoloSession } {
  const session = meta?.nativeSession;
  return meta?.id === gameId
    && session !== undefined
    && session.gameCode === expected.gameCode
    && session.playerToken === expected.playerToken
    && sameFullSessionKey(session.fullKey, expected.fullKey);
}

/** Marks this game's native pointer terminal-only. A pointer for any other
 *  game or session is a replacement and is left untouched. */
export function markNativeSoloSessionTerminal(
  gameId: string,
  expected: NativeSoloSessionIdentity,
): void {
  try {
    const active = loadActiveGame();
    if (!holdsNativeSoloSession(active, gameId, expected)) return;
    saveActiveGame({ ...active, nativeSession: { ...active.nativeSession, terminalOnly: true } });
  } catch {
    /* storage denied */
  }
}

/** Removes this game's native pointer after its session has ended. A pointer
 *  for any other game or session is a replacement and is kept. */
export function clearNativeSoloSession(gameId: string, expected: NativeSoloSessionIdentity): void {
  try {
    if (holdsNativeSoloSession(loadActiveGame(), gameId, expected)) clearActiveGame();
  } catch {
    /* storage denied */
  }
}

/** Removes this game's online pointer after its session has ended. A pointer
 *  for any other game or session is a replacement and is kept. */
export function clearOnlineSession(gameId: string, expected?: WsSessionIdentity): void {
  try {
    if (expected && !matchesStoredWsSession(expected)) return;
    clearWsSession(expected);
    const active = loadActiveGame();
    if (active?.id === gameId && active.mode === "online") clearActiveGame();
  } catch {
    /* storage denied */
  }
}

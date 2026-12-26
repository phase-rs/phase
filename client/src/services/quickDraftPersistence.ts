import { del, get, set } from "idb-keyval";
import type { DeckPrinting } from "../adapter/types";

import i18n from "i18next";
import { ACTIVE_QUICK_DRAFT_KEY, DRAFT_RUN_KEY_PREFIX, QUICK_DRAFT_KEY_PREFIX } from "../constants/storage";
import {
  validateWorkspaceState,
  type DraftWorkspaceState,
} from "../components/draft/workspace/types";
import type { DraftPhase, LocalDraftKind, PoolSortMode } from "../stores/draftStore";
import { getDraftStore } from "./draftPersistence";

export type DraftRunFormat = "single" | "bo3" | "run";

export interface ActiveQuickDraftMeta {
  id: string;
  setCode: string;
  setName?: string;
  difficulty: number;
  kind?: LocalDraftKind;
  phase: "drafting" | "opening" | "deckbuilding" | "launching" | "playing" | "complete";
  pickCount: number;
  updatedAt: number;
  runFormat?: DraftRunFormat;
  runWins?: number;
  runLosses?: number;
  runDraws?: number;
  currentGameId?: string;
  /**
   * The local FIFO session this record saves, as the engine issued it. Absent
   * for a legacy session; resume routes by it.
   */
  localFifoSessionId?: string;
}

export type DraftMatchResult = "win" | "loss" | "draw";

export interface DraftRunActiveMatch {
  draftId: string;
  gameId: string;
  format: DraftRunFormat;
  resultCountAtLaunch: number;
  botSeat: number;
  opponentDeck: string[];
  /** Canonical rows bound to this match and bot seat. */
  opponentMainPrintings?: DeckPrinting[];
}

export interface DraftRunState {
  /**
   * Original cube authority, retained after the one-shot game handoff. Empty
   * marks a legacy Cube snapshot that lost its source; it stays bounded.
   */
  booster_pack_pool?: string[] | null;
  format: DraftRunFormat;
  results: Array<{ gameId: string; result: DraftMatchResult }>;
  playerDeck: string[];
  /** Canonical accepted main rows. Absence identifies a historical submission. */
  playerMainPrintings?: DeckPrinting[];
  opponentDeck: string[];
  /** Canonical rows for opponentDeck. Absence identifies a historical deck. */
  opponentMainPrintings?: DeckPrinting[];
  usedBotSeats: number[];
  /** Seat bound to opponentDeck; absent only in legacy records. */
  lastOpponentSeat?: number;
  /** Exact engine tokens; an empty array is authoritative, absence is legacy. */
  draft_set_codes?: string[];
  /**
   * CR 100.2b + CR 702.139b: the draft session's resolved minimum deck size at
   * launch (a Cube may configure other than 40). The match's format config
   * carries it so the engine's "minimum deck size" companion condition reads
   * the session's value. Absent in legacy records, which keep the format's.
   */
  min_deck_size?: number;
  companion?: string | null;
  activeMatch?: DraftRunActiveMatch;
}

interface PersistedQuickDraftSession {
  compressedSessionJson: ArrayBuffer;
  compressed: boolean;
  mainDeck: string[];
  landCounts: Record<string, number>;
  poolSortMode: PoolSortMode;
  poolPanelOpen: boolean;
  workspace?: unknown;
  /** Monotonic revision counter bumped on each accepted deck revision. */
  deckRevision?: number;
}

export interface QuickDraftSnapshot {
  sessionJson: string;
  mainDeck: string[];
  landCounts: Record<string, number>;
  poolSortMode: PoolSortMode;
  poolPanelOpen: boolean;
  workspace: DraftWorkspaceState | null;
  deckRevision?: number;
}

export interface QuickDraftSnapshotInput {
  phase: DraftPhase;
  mainDeck: string[];
  landCounts: Record<string, number>;
  poolSortMode: PoolSortMode;
  poolPanelOpen: boolean;
  workspace?: DraftWorkspaceState;
  /** Revision counter to persist on the session record. */
  deckRevision?: number;
  /**
   * When set, atomic snapshot writes refuse to overwrite IndexedDB or meta if
   * another tab already committed a newer deck revision.
   */
  expectedDeckRevision?: number;
  /**
   * When true (always implied for `phase === "launching"`), refuse to write if
   * another tab already started a durable run (`activeMatch`, results, or used
   * opponents).
   */
  rejectIfRunStarted?: boolean;
}

export interface DraftMatchPayload {
  /**
   * Opaque original cube entries. Empty marks a legacy Cube snapshot that lost
   * its source and must not fall back to ordinary products; absent means no
   * Cube source applies.
   */
  booster_pack_pool?: string[] | null;
  player: { main_deck: string[]; sideboard: string[]; commander: string[]; companion?: string[] };
  opponent: { main_deck: string[]; sideboard: string[]; commander: string[]; companion?: string[] };
  ai_decks: never[];
}

const SESSION_TTL_MS = 24 * 60 * 60 * 1000;
const DRAFT_DECK_SESSION_KEY = "phase:draft-deck";
const HAS_COMPRESSION = typeof CompressionStream !== "undefined";

let persistenceTail: Promise<void> = Promise.resolve();

function enqueuePersistence<T>(work: () => Promise<T> | T): Promise<T> {
  const operation = persistenceTail.then(work);
  persistenceTail = operation.then(
    () => undefined,
    () => undefined,
  );
  return operation;
}

export async function drainQuickDraftPersistence(): Promise<void> {
  await persistenceTail;
}

async function compressString(input: string): Promise<ArrayBuffer> {
  const encoded = new TextEncoder().encode(input);
  if (!HAS_COMPRESSION) return encoded.buffer as ArrayBuffer;
  const stream = new Blob([encoded]).stream().pipeThrough(new CompressionStream("gzip"));
  return new Response(stream).arrayBuffer();
}

async function decompressToString(buf: ArrayBuffer, wasCompressed: boolean): Promise<string> {
  if (!wasCompressed) return new TextDecoder().decode(buf);
  const stream = new Blob([buf]).stream().pipeThrough(new DecompressionStream("gzip"));
  return new Response(stream).text();
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function parseActiveMeta(raw: string | null): ActiveQuickDraftMeta | null {
  if (!raw) return null;
  try {
    const value: unknown = JSON.parse(raw);
    if (!isRecord(value)
      || typeof value.id !== "string" || value.id.length === 0
      || typeof value.setCode !== "string"
      || typeof value.difficulty !== "number"
      || typeof value.pickCount !== "number"
      || typeof value.updatedAt !== "number"
      || (value.localFifoSessionId !== undefined
        && (typeof value.localFifoSessionId !== "string" || value.localFifoSessionId.length === 0))) {
      return null;
    }
    return value as unknown as ActiveQuickDraftMeta;
  } catch {
    return null;
  }
}

function isExpired(meta: ActiveQuickDraftMeta): boolean {
  return !Number.isFinite(meta.updatedAt) || Date.now() - meta.updatedAt > SESSION_TTL_MS;
}

function parseWorkspace(value: unknown): DraftWorkspaceState | null {
  const validated = validateWorkspaceState(value);
  return "error" in validated ? null : validated;
}

function rawReadMeta(): { raw: string | null; meta: ActiveQuickDraftMeta | null } {
  const raw = localStorage.getItem(ACTIVE_QUICK_DRAFT_KEY);
  return { raw, meta: parseActiveMeta(raw) };
}

function rawWriteMeta(meta: ActiveQuickDraftMeta): void {
  localStorage.setItem(ACTIVE_QUICK_DRAFT_KEY, JSON.stringify(meta));
}

function rawDeleteMetaIfMatching(raw: string | null, draftId?: string): void {
  const currentRaw = localStorage.getItem(ACTIVE_QUICK_DRAFT_KEY);
  if (raw !== null && currentRaw === raw) {
    localStorage.removeItem(ACTIVE_QUICK_DRAFT_KEY);
    return;
  }
  if (draftId && parseActiveMeta(currentRaw)?.id === draftId) {
    localStorage.removeItem(ACTIVE_QUICK_DRAFT_KEY);
  }
}

async function quickDraftSessionRecord(
  sessionJson: string,
  uiState: QuickDraftSnapshotInput,
  deckRevisionOverride?: number,
): Promise<PersistedQuickDraftSession> {
  const deckRevision = deckRevisionOverride ?? uiState.deckRevision;
  return {
    compressedSessionJson: await compressString(sessionJson),
    compressed: HAS_COMPRESSION,
    mainDeck: uiState.mainDeck,
    landCounts: uiState.landCounts,
    poolSortMode: uiState.poolSortMode,
    poolPanelOpen: uiState.poolPanelOpen,
    workspace: uiState.workspace,
    ...(deckRevision === undefined ? {} : { deckRevision }),
  };
}

async function rawSaveQuickDraftSession(
  id: string,
  sessionJson: string,
  uiState: QuickDraftSnapshotInput,
): Promise<void> {
  const data = await quickDraftSessionRecord(sessionJson, uiState);
  await set(QUICK_DRAFT_KEY_PREFIX + id, data, getDraftStore());
}

async function rawLoadQuickDraftSession(id: string): Promise<QuickDraftSnapshot | null> {
  const data = await get<PersistedQuickDraftSession>(QUICK_DRAFT_KEY_PREFIX + id, getDraftStore());
  if (!data) return null;
  return {
    sessionJson: await decompressToString(data.compressedSessionJson, data.compressed ?? true),
    mainDeck: data.mainDeck,
    landCounts: data.landCounts,
    poolSortMode: data.poolSortMode,
    poolPanelOpen: data.poolPanelOpen,
    workspace: parseWorkspace(data.workspace),
    ...(data.deckRevision === undefined ? {} : { deckRevision: data.deckRevision }),
  };
}

async function rawDeleteQuickDraftSession(id: string): Promise<void> {
  await del(QUICK_DRAFT_KEY_PREFIX + id, getDraftStore());
}

async function rawSaveDraftRun(id: string, state: DraftRunState): Promise<void> {
  await set(DRAFT_RUN_KEY_PREFIX + id, state, getDraftStore());
}

async function rawLoadDraftRun(id: string): Promise<DraftRunState | null> {
  return await get<DraftRunState>(DRAFT_RUN_KEY_PREFIX + id, getDraftStore()) ?? null;
}

async function rawDeleteDraftRun(id: string): Promise<void> {
  await del(DRAFT_RUN_KEY_PREFIX + id, getDraftStore());
}

function payloadKey(gameId: string): string {
  return `${DRAFT_DECK_SESSION_KEY}:${gameId}`;
}

function rawPublishPayloadIfMissing(gameId: string, payload: DraftMatchPayload): void {
  const key = payloadKey(gameId);
  const expected = JSON.stringify(payload);
  const current = sessionStorage.getItem(key);
  if (current === null) sessionStorage.setItem(key, expected);
  else if (current !== expected) throw new Error(`Conflicting draft match payload for ${gameId}`);
}

export function saveActiveQuickDraft(meta: ActiveQuickDraftMeta): void {
  rawWriteMeta(meta);
}

export function loadActiveQuickDraft(): ActiveQuickDraftMeta | null {
  const meta = rawReadMeta().meta;
  return meta && !isExpired(meta) ? meta : null;
}

export function clearActiveQuickDraft(): void {
  localStorage.removeItem(ACTIVE_QUICK_DRAFT_KEY);
}

export function saveQuickDraftSession(
  id: string,
  sessionJson: string,
  uiState: QuickDraftSnapshotInput,
): Promise<void> {
  return enqueuePersistence(() => rawSaveQuickDraftSession(id, sessionJson, uiState));
}

export function loadQuickDraftSession(id: string): Promise<QuickDraftSnapshot | null> {
  return enqueuePersistence(() => rawLoadQuickDraftSession(id));
}

export function clearQuickDraftSession(id: string): Promise<void> {
  return enqueuePersistence(async () => {
    const { raw, meta } = rawReadMeta();
    await rawDeleteQuickDraftSession(id);
    if (meta?.id === id) rawDeleteMetaIfMatching(raw, id);
  });
}

export function saveDraftRun(id: string, state: DraftRunState): Promise<void> {
  return enqueuePersistence(() => rawSaveDraftRun(id, state));
}

export function loadDraftRun(id: string): Promise<DraftRunState | null> {
  return enqueuePersistence(() => rawLoadDraftRun(id));
}

export function clearDraftRun(id: string): Promise<void> {
  return enqueuePersistence(() => rawDeleteDraftRun(id));
}

export function inspectActiveQuickDraftLifecycle(
  mode: "inspect" | "consume",
): Promise<ActiveQuickDraftMeta | null> {
  return enqueuePersistence(async () => {
    const { raw, meta } = rawReadMeta();
    if (!raw) return null;
    if (!meta) {
      rawDeleteMetaIfMatching(raw);
      return null;
    }
    if (isExpired(meta) || mode === "consume") {
      await rawDeleteQuickDraftSession(meta.id);
      await rawDeleteDraftRun(meta.id);
      rawDeleteMetaIfMatching(raw, meta.id);
      return mode === "consume" && !isExpired(meta) ? meta : null;
    }
    return meta;
  });
}

export function cleanupQuickDraftLifecycle(id: string): Promise<void> {
  return enqueuePersistence(async () => {
    const { raw, meta } = rawReadMeta();
    await rawDeleteQuickDraftSession(id);
    await rawDeleteDraftRun(id);
    if (meta?.id === id) rawDeleteMetaIfMatching(raw, id);
  });
}

function runHasStarted(run: DraftRunState | undefined): boolean {
  return run !== undefined
    && (run.activeMatch !== undefined || run.results.length > 0 || run.usedBotSeats.length > 0);
}

/**
 * Atomically commit a quick-draft session snapshot plus an optional durable
 * run in one IndexedDB `readwrite` transaction. Refuses to overwrite a newer
 * saved revision (`snapshot.expectedDeckRevision`) or to launch over an
 * already-started run (`snapshot.phase === "launching"` /
 * `snapshot.rejectIfRunStarted`). Returns `true` only when the transaction
 * committed: the session, run, and metadata are durable together, so a later
 * resume never pairs a stale session with a newer run, and the match payload
 * is only published after the launch is accepted.
 */
async function commitDraftMatchSnapshot(
  draftId: string,
  sessionJson: string,
  snapshot: QuickDraftSnapshotInput,
  run: DraftRunState | null,
  meta: ActiveQuickDraftMeta,
): Promise<boolean> {
  const guardRun = snapshot.phase === "launching" || snapshot.rejectIfRunStarted === true;
  const expectedDeckRevision = snapshot.expectedDeckRevision;
  const baseSession = await quickDraftSessionRecord(sessionJson, snapshot);
  const store = getDraftStore();
  const committed = await store("readwrite", (objectStore) => new Promise<boolean>(
    (resolve, reject) => {
      const tx = objectStore.transaction;
      const runRequest = objectStore.get(DRAFT_RUN_KEY_PREFIX + draftId);
      runRequest.onerror = () => reject(runRequest.error ?? new Error("Failed to read draft run"));
      runRequest.onsuccess = () => {
        const currentRun = runRequest.result as DraftRunState | undefined;
        const sessionRequest = objectStore.get(QUICK_DRAFT_KEY_PREFIX + draftId);
        sessionRequest.onerror = () => reject(sessionRequest.error ?? new Error("Failed to read draft session"));
        sessionRequest.onsuccess = () => {
          try {
            const currentSession = sessionRequest.result as PersistedQuickDraftSession | undefined;
            const currentDeckRevision = currentSession?.deckRevision ?? 0;
            if (guardRun && runHasStarted(currentRun)) {
              resolve(false);
              return;
            }
            if (expectedDeckRevision !== undefined && currentDeckRevision !== expectedDeckRevision) {
              resolve(false);
              return;
            }
            objectStore.put(baseSession, QUICK_DRAFT_KEY_PREFIX + draftId);
            if (run !== null) {
              objectStore.put(run, DRAFT_RUN_KEY_PREFIX + draftId);
            }
            tx.oncomplete = () => resolve(true);
            tx.onabort = () => reject(tx.error ?? new Error("Draft launch transaction aborted"));
            tx.onerror = () => reject(tx.error ?? new Error("Draft launch transaction failed"));
          } catch (error) {
            try { tx.abort(); } catch { /* ignore */ }
            reject(error);
          }
        };
      };
    },
  ));
  if (committed) {
    rawWriteMeta(meta);
  }
  return committed;
}

export function persistQuickDraftSnapshot(
  id: string,
  sessionJson: string,
  uiState: QuickDraftSnapshotInput,
  meta: ActiveQuickDraftMeta,
): Promise<void> {
  return enqueuePersistence(async () => {
    const guardRun = uiState.phase === "launching" || uiState.rejectIfRunStarted === true;
    const expectedDeckRevision = uiState.expectedDeckRevision;
    if (!guardRun && expectedDeckRevision === undefined) {
      await rawSaveQuickDraftSession(id, sessionJson, uiState);
      rawWriteMeta(meta);
      return;
    }
    const committed = await commitDraftMatchSnapshot(id, sessionJson, uiState, null, meta);
    if (!committed) {
      // Another tab already owns a newer revision or a started run; do not
      // clobber it and do not touch the metadata.
      return;
    }
  });
}

export function publishInitialDraftMatch(input: {
  draftId: string;
  sessionJson: string;
  snapshot: QuickDraftSnapshotInput;
  run: DraftRunState;
  gameId: string;
  payload: DraftMatchPayload;
  meta: ActiveQuickDraftMeta;
}): Promise<void> {
  return enqueuePersistence(async () => {
    // Save the session and the run in one guarded transaction, then publish
    // the payload only once the launch is accepted. A stale tab that reads a
    // run before another tab commits a newer deck revision never overwrites
    // that revision: the transaction refuses when expectedDeckRevision does
    // not match the saved session.
    const committed = await commitDraftMatchSnapshot(
      input.draftId,
      input.sessionJson,
      input.snapshot,
      input.run,
      input.meta,
    );
    if (!committed) {
      throw new Error(i18n.t("draft:run.startUnavailable"));
    }
    rawPublishPayloadIfMissing(input.gameId, input.payload);
  });
}

/** Only the deck fields a deck revision owns on a durable run. */
export interface DraftDeckRevisionDeck {
  playerDeck: string[];
  playerMainPrintings?: DeckPrinting[];
  companion: string | null;
}

export type DraftDeckRevisionConflictReason =
  | "pending-match"
  | "stale-run"
  | "stale-session"
  | "run-complete"
  | "run-missing"
  | "run-started";

export type PersistDraftDeckRevisionResult =
  | { status: "saved"; run: DraftRunState | null; deckRevision: number }
  | { status: "conflict"; reason: DraftDeckRevisionConflictReason; currentRun: DraftRunState | null };

function isRunComplete(run: DraftRunState): boolean {
  const { maxWins, maxLosses } = runLimits(run.format);
  let wins = 0;
  let losses = 0;
  for (const entry of run.results) {
    if (entry.result === "win") wins += 1;
    else if (entry.result === "loss") losses += 1;
  }
  return wins >= maxWins || losses >= maxLosses;
}

function sameRunProgress(current: DraftRunState, expected: DraftRunState): boolean {
  return current.format === expected.format
    && current.results.length === expected.results.length
    && current.results.every((entry, index) => (
      entry.gameId === expected.results[index]?.gameId
      && entry.result === expected.results[index]?.result
    ))
    && current.usedBotSeats.length === expected.usedBotSeats.length
    && current.usedBotSeats.every((seat, index) => seat === expected.usedBotSeats[index])
    && current.lastOpponentSeat === expected.lastOpponentSeat;
}

/**
 * Save a deck revised before or between matches in one atomic IndexedDB
 * `readwrite` transaction. Reads the current durable run inside that
 * transaction, refuses stale cross-tab edits (a pending match, newly recorded
 * result, changed opponent history, completed run, or removed run), and merges
 * only the deck fields onto the current run so match state and results owned by
 * another tab can never be overwritten.
 */
export function persistDraftDeckRevision(input: {
  draftId: string;
  sessionJson: string;
  snapshot: QuickDraftSnapshotInput;
  expectedRun: DraftRunState | null;
  expectedDeckRevision?: number;
  deck: DraftDeckRevisionDeck;
  makeMeta: (run: DraftRunState | null) => ActiveQuickDraftMeta;
}): Promise<PersistDraftDeckRevisionResult> {
  return enqueuePersistence(async () => {
    const { draftId, expectedRun, expectedDeckRevision, deck } = input;
    // Compress before opening the IDB transaction so no non-IDB microtask runs
    // while the transaction is active.
    const baseSession = await quickDraftSessionRecord(input.sessionJson, input.snapshot);
    const store = getDraftStore();
    const outcome = await store("readwrite", (objectStore) => new Promise<PersistDraftDeckRevisionResult>(
      (resolve, reject) => {
        const tx = objectStore.transaction;
        const readRequest = objectStore.get(DRAFT_RUN_KEY_PREFIX + draftId);
        readRequest.onerror = () => reject(readRequest.error ?? new Error("Failed to read draft run"));
        readRequest.onsuccess = () => {
          const currentRun = readRequest.result as DraftRunState | undefined;
          const sessionRequest = objectStore.get(QUICK_DRAFT_KEY_PREFIX + draftId);
          sessionRequest.onerror = () => reject(sessionRequest.error ?? new Error("Failed to read draft session"));
          sessionRequest.onsuccess = () => {
            try {
              const currentSession = sessionRequest.result as PersistedQuickDraftSession | undefined;
              const currentDeckRevision = currentSession?.deckRevision ?? 0;
              if (expectedRun === null) {
                if (currentRun !== undefined) {
                  if (currentRun.activeMatch !== undefined) {
                    resolve({ status: "conflict", reason: "pending-match", currentRun });
                    return;
                  }
                  if (currentRun.results.length > 0 || currentRun.usedBotSeats.length > 0) {
                    resolve({ status: "conflict", reason: "run-started", currentRun });
                    return;
                  }
                }
                if (expectedDeckRevision !== undefined && currentDeckRevision !== expectedDeckRevision) {
                  resolve({ status: "conflict", reason: "stale-session", currentRun: currentRun ?? null });
                  return;
                }
                if (currentRun !== undefined) {
                  // An abandoned pre-match run with no active match or history can be cleared atomically.
                  objectStore.delete(DRAFT_RUN_KEY_PREFIX + draftId);
                }
                const nextRevision = currentDeckRevision + 1;
                objectStore.put({ ...baseSession, deckRevision: nextRevision }, QUICK_DRAFT_KEY_PREFIX + draftId);
                tx.oncomplete = () => resolve({ status: "saved", run: null, deckRevision: nextRevision });
                tx.onabort = () => reject(tx.error ?? new Error("Draft revision transaction aborted"));
                tx.onerror = () => reject(tx.error ?? new Error("Draft revision transaction failed"));
                return;
              }

              if (currentRun === undefined) {
                resolve({ status: "conflict", reason: "run-missing", currentRun: null });
                return;
              }
              if (currentRun.activeMatch !== undefined) {
                resolve({ status: "conflict", reason: "pending-match", currentRun });
                return;
              }
              if (isRunComplete(currentRun)) {
                resolve({ status: "conflict", reason: "run-complete", currentRun });
                return;
              }
              if (!sameRunProgress(currentRun, expectedRun)) {
                resolve({ status: "conflict", reason: "stale-run", currentRun });
                return;
              }
              if (expectedDeckRevision !== undefined && currentDeckRevision !== expectedDeckRevision) {
                resolve({ status: "conflict", reason: "stale-session", currentRun });
                return;
              }

              const nextRevision = currentDeckRevision + 1;
              const { playerMainPrintings: _replaced, ...rest } = currentRun;
              const updatedRun: DraftRunState = {
                ...rest,
                playerDeck: deck.playerDeck,
                ...(deck.playerMainPrintings === undefined ? {} : { playerMainPrintings: deck.playerMainPrintings }),
                companion: deck.companion,
              };
              objectStore.put({ ...baseSession, deckRevision: nextRevision }, QUICK_DRAFT_KEY_PREFIX + draftId);
              objectStore.put(updatedRun, DRAFT_RUN_KEY_PREFIX + draftId);
              tx.oncomplete = () => resolve({ status: "saved", run: updatedRun, deckRevision: nextRevision });
              tx.onabort = () => reject(tx.error ?? new Error("Draft revision transaction aborted"));
              tx.onerror = () => reject(tx.error ?? new Error("Draft revision transaction failed"));
            } catch (error) {
              try { tx.abort(); } catch { /* ignore */ }
              reject(error);
            }
          };
        };
      },
    ));
    if (outcome.status === "saved") {
      rawWriteMeta(input.makeMeta(outcome.run));
    }
    return outcome;
  });
}

export function publishStagedDraftMatch(input: {
  draftId: string;
  /** The accepted session to persist alongside the run, so a resumed run never
   *  restore an outdated deck next to a newer accepted revision. Omitted for a
   *  run-only resume (no local engine session to export); the durable session
   *  was already saved when the deck was accepted. */
  sessionJson?: string;
  snapshot?: QuickDraftSnapshotInput;
  run?: DraftRunState;
  gameId: string;
  payload: DraftMatchPayload;
  meta: ActiveQuickDraftMeta;
}): Promise<void> {
  return enqueuePersistence(async () => {
    if (input.sessionJson !== undefined && input.snapshot !== undefined) {
      // Save the session and run together in one guarded transaction before the
      // payload is published. If another tab already committed a newer deck
      // revision (or started the run), refuse to publish so the stale launch is
      // rejected instead of overwriting the durable session.
      const committed = await commitDraftMatchSnapshot(
        input.draftId,
        input.sessionJson,
        input.snapshot,
        input.run ?? null,
        input.meta,
      );
      if (!committed) {
        throw new Error(i18n.t("draft:run.startUnavailable"));
      }
    } else if (input.run) {
      await rawSaveDraftRun(input.draftId, input.run);
    }
    rawPublishPayloadIfMissing(input.gameId, input.payload);
  });
}

export function validMainPrintings(rows: unknown): rows is DeckPrinting[] | undefined {
  return rows === undefined || (Array.isArray(rows)
    && rows.every((row) => row?.section === "main_deck"
      && typeof row.name === "string" && Number.isInteger(row.count) && row.count > 0
      && typeof row.printing?.set_code === "string"
      && typeof row.printing?.collector_number === "string"));
}

export function sameAcceptedPrintings(left?: DeckPrinting[], right?: DeckPrinting[]): boolean {
  if (left === undefined || right === undefined) return left === right;
  return left.length === right.length && left.every((row, index) => {
    const other = right[index];
    return row.section === other.section && row.name === other.name && row.count === other.count
      && row.printing.set_code === other.printing.set_code
      && row.printing.collector_number === other.printing.collector_number
      && JSON.stringify(row.printing.finish) === JSON.stringify(other.printing.finish);
  });
}

/** Recover identity only from a matching stage or an unambiguous legacy history. */
export function resolveDraftRunOpponentSeat(run: DraftRunState, draftId: string): number | undefined {
  if (!Array.isArray(run.usedBotSeats) || run.usedBotSeats.length === 0
    || !run.usedBotSeats.every((seat) => Number.isInteger(seat) && seat > 0)) return undefined;
  if (run.lastOpponentSeat !== undefined) {
    return Number.isInteger(run.lastOpponentSeat) && run.lastOpponentSeat > 0
      && run.usedBotSeats.includes(run.lastOpponentSeat) ? run.lastOpponentSeat : undefined;
  }
  const stage = run.activeMatch;
  if (stage !== undefined) {
    return stage && stage.draftId === draftId
      && typeof stage.gameId === "string" && stage.gameId.length > 0
      && stage.format === run.format
      && Number.isInteger(stage.botSeat) && stage.botSeat > 0
      && run.usedBotSeats.includes(stage.botSeat)
      && Array.isArray(run.opponentDeck) && run.opponentDeck.length > 0
      && run.opponentDeck.every((card) => typeof card === "string")
      && Array.isArray(stage.opponentDeck)
      && stage.opponentDeck.length === run.opponentDeck.length
      && stage.opponentDeck.every((card, index) => card === run.opponentDeck[index])
      && validMainPrintings(run.opponentMainPrintings)
      && validMainPrintings(stage.opponentMainPrintings)
      && sameAcceptedPrintings(run.opponentMainPrintings, stage.opponentMainPrintings)
      ? stage.botSeat : undefined;
  }
  const seats = [...new Set(run.usedBotSeats)];
  return seats.length === 1 ? seats[0] : undefined;
}

export function recordDraftMatchResult(input: {
  draftId: string;
  gameId: string;
  result: DraftMatchResult;
  makeMeta: (run: DraftRunState) => ActiveQuickDraftMeta;
}): Promise<{ run: DraftRunState; meta: ActiveQuickDraftMeta } | null> {
  return enqueuePersistence(async () => {
    const run = await rawLoadDraftRun(input.draftId);
    if (!run) return null;
    if (run.activeMatch && run.activeMatch.gameId !== input.gameId) {
      throw new Error("Match result does not match the active draft game");
    }
    const alreadyRecorded = run.results.some((entry) => entry.gameId === input.gameId);
    const { activeMatch: _resolvedMatch, ...resolvedRun } = run;
    const lastOpponentSeat = resolveDraftRunOpponentSeat(run, input.draftId);
    const nextRun: DraftRunState = {
      ...resolvedRun,
      ...(lastOpponentSeat === undefined ? {} : { lastOpponentSeat }),
      results: alreadyRecorded
        ? run.results
        : [...run.results, { gameId: input.gameId, result: input.result }],
    };
    if (!alreadyRecorded || run.activeMatch !== undefined || nextRun.lastOpponentSeat !== run.lastOpponentSeat) {
      await rawSaveDraftRun(input.draftId, nextRun);
    }
    const meta = input.makeMeta(nextRun);
    rawWriteMeta(meta);
    return { run: nextRun, meta };
  });
}

export function runLimits(format: DraftRunFormat): { maxWins: number; maxLosses: number } {
  switch (format) {
    case "single": return { maxWins: 1, maxLosses: 1 };
    case "bo3": return { maxWins: 1, maxLosses: 1 };
    case "run": return { maxWins: 7, maxLosses: 3 };
  }
}

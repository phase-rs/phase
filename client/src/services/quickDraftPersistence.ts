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
}

/**
 * A snapshot together with the accepted deck revision its session holds. It may
 * only replace a saved session of that same revision; a new revision is only
 * ever issued by `persistDraftDeckRevision`.
 */
export interface RevisionedQuickDraftSnapshot extends QuickDraftSnapshotInput {
  deckRevision: number;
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
  uiState: QuickDraftSnapshotInput & { deckRevision?: number },
): Promise<PersistedQuickDraftSession> {
  const { deckRevision } = uiState;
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
  uiState: QuickDraftSnapshotInput & { deckRevision?: number },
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
  uiState: QuickDraftSnapshotInput & { deckRevision?: number },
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

/** What the draft's two durable records hold, as one transaction reads them. */
interface DurableDraftRecords {
  run: DraftRunState | null;
  deckRevision: number;
}

/** The records a decision replaces; an absent key leaves its record alone. */
interface DraftRecordWrites {
  session?: PersistedQuickDraftSession;
  /** `null` deletes the run. */
  run?: DraftRunState | null;
}

/**
 * Read a draft's saved run and deck revision and write what `decide` makes of
 * them, all in one IndexedDB `readwrite` transaction, so no other tab can
 * commit between the check and the write. `decide` is synchronous: anything
 * that awaits (compression) is done before calling this.
 */
function transactDraftRecords<T>(
  draftId: string,
  decide: (current: DurableDraftRecords) => { result: T; writes?: DraftRecordWrites },
): Promise<T> {
  const runKey = DRAFT_RUN_KEY_PREFIX + draftId;
  const sessionKey = QUICK_DRAFT_KEY_PREFIX + draftId;
  return getDraftStore()("readwrite", (objectStore) => new Promise<T>((resolve, reject) => {
    const tx = objectStore.transaction;
    tx.onabort = () => reject(tx.error ?? new Error("Draft record transaction aborted"));
    tx.onerror = () => reject(tx.error ?? new Error("Draft record transaction failed"));
    const runRequest = objectStore.get(runKey);
    const sessionRequest = objectStore.get(sessionKey);
    // Requests of one transaction complete in order, so the run is read by now.
    sessionRequest.onsuccess = () => {
      try {
        const session = sessionRequest.result as PersistedQuickDraftSession | undefined;
        const { result, writes = {} } = decide({
          run: (runRequest.result as DraftRunState | undefined) ?? null,
          deckRevision: session?.deckRevision ?? 0,
        });
        if (writes.session !== undefined) objectStore.put(writes.session, sessionKey);
        if (writes.run === null) objectStore.delete(runKey);
        else if (writes.run !== undefined) objectStore.put(writes.run, runKey);
        tx.oncomplete = () => resolve(result);
      } catch (error) {
        reject(error);
        try { tx.abort(); } catch { /* already finished */ }
      }
    };
  }));
}

/**
 * Whether storage still holds exactly the run a writer read: its deck, its
 * progress and its staged match. The stored copy keeps its key order, so the
 * serialized forms compare.
 */
function sameRun(current: DraftRunState | null, expected: DraftRunState | null): boolean {
  return JSON.stringify(current) === JSON.stringify(expected);
}

/**
 * Autosave a draft that has no run yet. Writes nothing, neither the session nor
 * the metadata, once another tab has started the run or saved another deck
 * revision than the one this session holds.
 */
export function persistQuickDraftSnapshot(
  id: string,
  sessionJson: string,
  uiState: RevisionedQuickDraftSnapshot,
  meta: ActiveQuickDraftMeta,
): Promise<void> {
  return enqueuePersistence(async () => {
    const session = await quickDraftSessionRecord(sessionJson, uiState);
    const saved = await transactDraftRecords(id, (current) => (
      current.run === null && current.deckRevision === uiState.deckRevision
        ? { result: true, writes: { session } }
        : { result: false }
    ));
    if (saved) rawWriteMeta(meta);
  });
}

/** Replace the run only while storage still holds the one it was derived from. */
export function replaceDraftRun(
  id: string,
  expectedRun: DraftRunState,
  run: DraftRunState,
): Promise<boolean> {
  return enqueuePersistence(() => transactDraftRecords(id, (current) => (
    sameRun(current.run, expectedRun) ? { result: true, writes: { run } } : { result: false }
  )));
}

/**
 * A launch was refused because storage no longer holds the deck revision or the
 * run it was prepared from. `currentRun` is the run storage holds instead.
 */
export class DraftLaunchConflictError extends Error {
  readonly currentRun: DraftRunState | null;

  constructor(currentRun: DraftRunState | null) {
    super(i18n.t("draft:run.startUnavailable"));
    this.name = "DraftLaunchConflictError";
    this.currentRun = currentRun;
  }
}

interface DraftMatchPublication {
  draftId: string;
  /** The run to save, with its staged match. */
  run: DraftRunState;
  gameId: string;
  payload: DraftMatchPayload;
  meta: ActiveQuickDraftMeta;
}

interface DraftSessionPublication {
  sessionJson: string;
  snapshot: RevisionedQuickDraftSnapshot;
}

/**
 * Stage a match: save the run, and the session when there is one, then publish
 * the metadata and the payload. Refused with `DraftLaunchConflictError`, and
 * nothing written, unless storage still holds both the run and the deck revision
 * the launch was prepared from.
 */
function publishDraftMatch(
  input: DraftMatchPublication,
  expectedRun: DraftRunState | null,
  accepted: DraftSessionPublication | null,
): Promise<void> {
  return enqueuePersistence(async () => {
    const session = accepted === null
      ? undefined
      : await quickDraftSessionRecord(accepted.sessionJson, accepted.snapshot);
    const conflict = await transactDraftRecords<{ currentRun: DraftRunState | null } | null>(
      input.draftId,
      (current) => (
        sameRun(current.run, expectedRun)
          && (accepted === null || current.deckRevision === accepted.snapshot.deckRevision)
          ? { result: null, writes: { session, run: input.run } }
          : { result: { currentRun: current.run } }
      ),
    );
    if (conflict !== null) throw new DraftLaunchConflictError(conflict.currentRun);
    rawWriteMeta(input.meta);
    rawPublishPayloadIfMissing(input.gameId, input.payload);
  });
}

/** Stage the first match of a draft: storage must hold no run at all. */
export function publishInitialDraftMatch(
  input: DraftMatchPublication & DraftSessionPublication,
): Promise<void> {
  return publishDraftMatch(input, null, input);
}

/**
 * Stage the next match of a run, or publish its unresolved match again. Either
 * way storage must hold exactly `expectedRun`, the run the launch read, so a
 * stage that another tab replaced or settled is refused.
 */
export function publishStagedDraftMatch(input: DraftMatchPublication & {
  expectedRun: DraftRunState;
  /**
   * `null` for a run-only resume, which holds no engine session. The run's own
   * deck then stands for the accepted revision, and `expectedRun` guards it.
   */
  session: DraftSessionPublication | null;
}): Promise<void> {
  return publishDraftMatch(input, input.expectedRun, input.session);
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
 * Save an accepted deck, submitted first or revised later, as the next deck
 * revision. The one place a revision is issued. Refuses stale cross-tab
 * submissions (another revision, a pending match, a newly recorded result,
 * changed opponent history, a completed or removed run), and merges only the
 * deck fields onto the current run so match state and results owned by another
 * tab can never be overwritten.
 */
export function persistDraftDeckRevision(input: {
  draftId: string;
  sessionJson: string;
  snapshot: QuickDraftSnapshotInput;
  expectedRun: DraftRunState | null;
  expectedDeckRevision: number;
  deck: DraftDeckRevisionDeck;
  makeMeta: (run: DraftRunState | null) => ActiveQuickDraftMeta;
}): Promise<PersistDraftDeckRevisionResult> {
  return enqueuePersistence(async () => {
    const { draftId, expectedRun, expectedDeckRevision, deck } = input;
    const baseSession = await quickDraftSessionRecord(input.sessionJson, input.snapshot);
    const outcome = await transactDraftRecords<PersistDraftDeckRevisionResult>(draftId, (current) => {
      const currentRun = current.run;
      const conflict = (reason: DraftDeckRevisionConflictReason) => ({
        result: { status: "conflict" as const, reason, currentRun },
      });
      if (currentRun?.activeMatch !== undefined) return conflict("pending-match");
      if (expectedRun === null) {
        if (currentRun !== null && (currentRun.results.length > 0 || currentRun.usedBotSeats.length > 0)) {
          return conflict("run-started");
        }
      } else {
        if (currentRun === null) return conflict("run-missing");
        if (isRunComplete(currentRun)) return conflict("run-complete");
        if (!sameRunProgress(currentRun, expectedRun)) return conflict("stale-run");
      }
      if (current.deckRevision !== expectedDeckRevision) return conflict("stale-session");

      const deckRevision = current.deckRevision + 1;
      const session = { ...baseSession, deckRevision };
      if (expectedRun === null || currentRun === null) {
        // An abandoned pre-match run with no active match or history is cleared.
        return { result: { status: "saved", run: null, deckRevision }, writes: { session, run: null } };
      }
      const { playerMainPrintings: _replaced, ...rest } = currentRun;
      const run: DraftRunState = {
        ...rest,
        playerDeck: deck.playerDeck,
        ...(deck.playerMainPrintings === undefined ? {} : { playerMainPrintings: deck.playerMainPrintings }),
        companion: deck.companion,
      };
      return { result: { status: "saved", run, deckRevision }, writes: { session, run } };
    });
    if (outcome.status === "saved") {
      // The revision is durable from here on. Reporting it unsaved would leave
      // the tab expecting the revision before its own, so a metadata failure
      // only leaves the metadata stale until the launch writes it again.
      try {
        rawWriteMeta(input.makeMeta(outcome.run));
      } catch (error) {
        console.warn("[persistDraftDeckRevision] metadata write failed:", error);
      }
    }
    return outcome;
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
    const nextRun = await transactDraftRecords<DraftRunState | null>(input.draftId, ({ run }) => {
      if (!run) return { result: null };
      if (run.activeMatch && run.activeMatch.gameId !== input.gameId) {
        throw new Error("Match result does not match the active draft game");
      }
      const alreadyRecorded = run.results.some((entry) => entry.gameId === input.gameId);
      const { activeMatch: _resolvedMatch, ...resolvedRun } = run;
      const lastOpponentSeat = resolveDraftRunOpponentSeat(run, input.draftId);
      const settled: DraftRunState = {
        ...resolvedRun,
        ...(lastOpponentSeat === undefined ? {} : { lastOpponentSeat }),
        results: alreadyRecorded
          ? run.results
          : [...run.results, { gameId: input.gameId, result: input.result }],
      };
      const changed = !alreadyRecorded || run.activeMatch !== undefined
        || settled.lastOpponentSeat !== run.lastOpponentSeat;
      return changed ? { result: settled, writes: { run: settled } } : { result: settled };
    });
    if (nextRun === null) return null;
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

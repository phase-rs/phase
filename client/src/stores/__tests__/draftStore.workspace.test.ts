import "fake-indexeddb/auto";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import ts from "typescript";
import i18n from "i18next";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  DraftEngineOperationLease,
  draftViewPresentation,
  withDraftEngineOperation,
  type DraftCardInstance,
  type DraftPlayerView,
  type FifoEffectOptions,
  type FifoSelectionRequirements,
} from "../../adapter/draft-adapter";
import {
  MAX_MATERIALIZED_VIRTUAL_BASICS,
  migrateLegacyWorkspace,
} from "../../components/draft/workspace/workspaceMigration";
import type {
  ActiveQuickDraftMeta,
  DraftMatchResult,
  DraftRunState,
} from "../../services/quickDraftPersistence";
import {
  createDraftWorkspaceState,
  deliveredGroupsProjection,
  makeInteractiveVirtualBasicInstanceId,
  rebuildWorkspaceZone,
  resolveWorkspacePickPlacement,
} from "../../components/draft/workspace/workspacePlacement";
import {
  createDefaultDraftWorkspacePreferences,
  setArrivingCardBoardPreferences,
  type DraftBoardPreferences,
} from "../../components/draft/workspace/workspacePreferences";
import {
  ACTIVE_QUICK_DRAFT_KEY,
  DRAFT_WORKSPACE_PREFERENCES_KEY,
  getDeckMeta,
  listSavedDeckNames,
  loadSavedDeck,
  loadSavedDeckFormat,
  STORAGE_KEY_PREFIX,
} from "../../constants/storage";
import {
  projectWorkspaceLandCounts,
  projectWorkspaceMainDeck,
} from "../../components/draft/workspace/workspaceProjection";
import {
  planWorkspaceSuggestionFake,
  resolveDeckRegistrationFake,
  resolveWorkspacePolicyFake,
} from "../../test/helpers/draftWorkspaceEngineFake";

const wasm = vi.hoisted(() => ({
  default: vi.fn(async () => undefined),
  start_quick_draft: vi.fn(),
  start_sealed_draft: vi.fn(),
  start_quick_cube_draft: vi.fn(),
  import_draft_session: vi.fn(),
  load_card_database: vi.fn((_cardData: Uint8Array) => 0),
  set_draft_pick_enhancements: vi.fn(),
  submit_pick: vi.fn(),
  submit_pick_with_draft_effect: vi.fn(),
  auto_pick: vi.fn(),
  submit_deck: vi.fn(),
  suggest_deck: vi.fn(),
  suggest_lands: vi.fn(),
  get_bot_deck: vi.fn(),
  export_draft_session: vi.fn(() => "session"),
  booster_pack_pool_for_game: vi.fn<() => string[] | null | undefined>(() => null),
  import_local_fifo_session: vi.fn(),
  local_fifo_select: vi.fn(),
  local_fifo_auto_select: vi.fn(),
  local_fifo_submit_deck: vi.fn(),
  local_fifo_suggest_deck: vi.fn(),
  local_fifo_suggest_lands: vi.fn(),
  local_fifo_bot_deck: vi.fn(),
  local_fifo_booster_pack_pool_for_game: vi.fn<(_owner: number) => string[] | null>(() => null),
  export_local_fifo_session: vi.fn((_owner: number) => "fifo-export"),
  local_fifo_set_llm_drafting: vi.fn(),
  local_fifo_build_llm_requests: vi.fn(),
  local_fifo_resolve_llm_pick: vi.fn(),
  local_fifo_view: vi.fn(),
  local_fifo_pick_log: vi.fn(),
  // draft-core's workspace operations, served by contract-faithful fakes
  // (installed in beforeEach) through the real adapter's JSON boundary.
  resolve_workspace_policy: vi.fn((_json: string): unknown => null),
  plan_workspace_suggestion: vi.fn((_json: string): unknown => null),
  resolve_deck_registration: vi.fn((_json: string): unknown => null),
}));

const persistence = vi.hoisted(() => ({
  cleanupQuickDraftLifecycle: vi.fn<(_id: string) => Promise<void>>(async () => undefined),
  drainQuickDraftPersistence: vi.fn(async () => undefined),
  inspectActiveQuickDraftLifecycle: vi.fn<() => Promise<unknown>>(async () => null),
  loadDraftRun: vi.fn<() => Promise<unknown>>(async () => null),
  saveDraftRun: vi.fn(async (_id: string, _run: DraftRunState) => undefined),
  loadQuickDraftSession: vi.fn<() => Promise<unknown>>(async () => null),
  persistQuickDraftSnapshot: vi.fn<
    (
      id: string,
      sessionJson: string,
      uiState: unknown,
      meta: { runFormat?: string; phase?: string },
    ) => Promise<void>
  >(async () => undefined),
  persistDraftDeckRevision: vi.fn<(input: {
    draftId: string;
    sessionJson: string;
    snapshot: { phase: string; mainDeck: string[]; landCounts: Record<string, number>; workspace?: unknown };
    expectedRun: DraftRunState | null;
    deck: { playerDeck: string[]; playerMainPrintings?: unknown[]; companion: string | null };
    makeMeta: (run: DraftRunState | null) => ActiveQuickDraftMeta;
  }) => Promise<
    | { status: "saved"; run: DraftRunState | null }
    | { status: "conflict"; reason: string; currentRun: DraftRunState | null }
  >>(async (input) => {
    const savedRun = input.expectedRun === null
      ? null
      : {
          ...input.expectedRun,
          playerDeck: input.deck.playerDeck,
          ...(input.deck.playerMainPrintings === undefined
            ? {}
            : { playerMainPrintings: input.deck.playerMainPrintings as DraftRunState["playerMainPrintings"] }),
          companion: input.deck.companion,
        };
    input.makeMeta(savedRun);
    return { status: "saved", run: savedRun };
  }),
  publishInitialDraftMatch: vi.fn<(input: { run: unknown }) => Promise<void>>(
    async () => undefined,
  ),
  publishStagedDraftMatch: vi.fn<(input: { run?: DraftRunState; [key: string]: unknown }) => Promise<void>>(async () => undefined),
  recordDraftMatchResult: vi.fn<
    (input: {
      draftId: string;
      gameId: string;
      result: DraftMatchResult;
      makeMeta: (run: DraftRunState) => ActiveQuickDraftMeta;
    }) => Promise<{ run: DraftRunState; meta: ActiveQuickDraftMeta } | null>
  >(async () => null),
  runLimits: vi.fn((format: string) => (
    format === "run" ? { maxWins: 7, maxLosses: 3 } : { maxWins: 1, maxLosses: 1 }
  )),
}));

const formatGate = vi.hoisted(() => ({
  evaluate: vi.fn(async (_request: unknown) => ({ compatible: true, reasons: [] as string[] })),
}));

vi.mock("@wasm/draft", () => wasm);
vi.mock("../../services/quickDraftPersistence", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/quickDraftPersistence")>(),
  ...persistence,
}));
vi.mock("../../adapter/wasm-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../adapter/wasm-adapter")>(),
  getSharedAdapter: () => ({ evaluateDeckFormatGate: formatGate.evaluate }),
}));
vi.mock("../../services/llm/catalog", () => ({ loadProviderCatalog: vi.fn(async () => []) }));

import {
  useDraftStore,
  type DraftPickOutcome,
  type DraftResumeOutcome,
} from "../draftStore";
import { loadProviderCatalog } from "../../services/llm/catalog";
import { useLlmStore } from "../llmStore";
import {
  awaitSavedDeckLibraryIdle,
  installFifoWebLocks,
  resetSavedDeckLibraryForTests,
  uninstallWebLocks,
} from "../../test/helpers/webLocks";
import { setSavedDeckTxnLockWaitForTests, withSavedDeckLibrary } from "../../services/savedDeckTransaction";
import { useAppNotificationStore } from "../appToastStore";
import { usePreferencesStore } from "../preferencesStore";

function card(instanceId: string, name = instanceId): DraftCardInstance {
  return {
    instance_id: instanceId,
    name,
    set_code: "TST",
    collector_number: instanceId,
    rarity: "common",
    colors: [],
    cmc: 1,
    type_line: "Card",
  };
}

/** A card whose mana value decides its column under the default `cmc` board sort.
 *  `manaValueColumn` truncates and clamps to `columnCount - 1`, and the deck board
 *  defaults to 7 columns against the sideboard's 6 — so cmc 6 is the value that
 *  distinguishes "sorted into the deck's last column" from "clamped into the
 *  sideboard's last column", which is the confusion these tests exist to pin. */
function cardWithCmc(instanceId: string, cmc: number): DraftCardInstance {
  return { ...card(instanceId), cmc };
}

function botSeat(seat_index: number): DraftPlayerView["seats"][number] {
  return {
    seat_index, display_name: `Bot ${seat_index}`, is_bot: true,
    connected: true, has_submitted_deck: true, pick_status: "NotDrafting",
    active_pack_count: 0, drafted_card_count: 0, face_up_draft_cards: [],
  };
}

function view(pool: DraftCardInstance[] = []): DraftPlayerView {
  return {
    status: "Drafting",
    kind: "Quick",
    launch_capability: "None",
    distribution: "PickAndPass",
    commanders_required: 0,
    pool,
    current_pack: [],
    draft_effects: [],
    pool_groups: {
      color_groups: [], type_groups: [], cmc_groups: [], rarity_groups: [],
      type_filter_options: [], color_filter_options: [],
      color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
      workspace_capabilities: { rarity_group_order: null },
      workspace_row_classification: { creature_instance_ids: [], noncreature_instance_ids: [] },
    },
    seats: [botSeat(1)],
    current_pack_number: 1,
    pick_number: 1,
    pass_direction: "Left",
    cards_per_pack: 14,
    required_pick_count: 0,
    pick_selection_mode: "Direct",
    pick_steps_per_pack: 14,
    pack_count: 3,
    min_deck_size: 40,
    addable_cards: ["Plains", "Island", "Swamp", "Mountain", "Forest"],
    timer_remaining_ms: null,
    standings: [],
    current_round: 0,
    next_pairing_round: 1,
    tournament_format: "Swiss",
    pod_policy: "Casual",
    pairings: [],
    match_config: { match_type: "Bo1" },
  } as DraftPlayerView;
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise;
    reject = rejectPromise;
  });
  return { promise, resolve, reject };
}

/**
 * Arranges a drafting Quick store on the legacy runtime the one way it is
 * still reached: by resuming a saved Quick record that declares no local FIFO
 * session. The saved workspace is the empty one a start installs. It answers
 * the resume's own run read with `null`, so a run another test left on the
 * persistence mock cannot reach it, and afterwards clears the call history of
 * every mock the resume drove, so the test's own counts see none of it.
 */
async function restoreLegacyQuick(options: {
  view?: DraftPlayerView;
  meta?: Partial<ActiveQuickDraftMeta>;
  workspace?: ReturnType<typeof createDraftWorkspaceState>;
} = {}): Promise<void> {
  const restored = options.view ?? view();
  const meta: ActiveQuickDraftMeta = {
    id: "legacy-draft", setCode: "TST", setName: "Test", difficulty: 2, kind: "Quick",
    phase: "drafting", pickCount: restored.pool.length, updatedAt: 0,
    ...options.meta,
  };
  persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue(meta);
  persistence.loadDraftRun.mockResolvedValueOnce(null);
  persistence.loadQuickDraftSession.mockResolvedValue({
    sessionJson: "legacy-saved", mainDeck: [], landCounts: {},
    poolSortMode: "color", poolPanelOpen: true, workspace: options.workspace ?? createDraftWorkspaceState(),
  });
  wasm.import_draft_session.mockReturnValue(restored);
  const imports = wasm.import_draft_session.mock.calls.length;

  expect(await useDraftStore.getState().resumeDraft()).toEqual({ status: "resumed", draftId: meta.id });
  expect(wasm.import_draft_session.mock.calls.length).toBe(imports + 1);
  expect(useDraftStore.getState().runtime).toEqual({ kind: "legacy" });

  for (const driven of [
    persistence.inspectActiveQuickDraftLifecycle,
    persistence.loadDraftRun,
    persistence.loadQuickDraftSession,
    wasm.import_draft_session,
    wasm.load_card_database,
    wasm.set_draft_pick_enhancements,
    wasm.booster_pack_pool_for_game,
  ]) driven.mockClear();
  persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue(null);
}

async function startLaunchWithBotSeats(indices: number[]): Promise<void> {
  await restoreLegacyQuick({ view: view([card("human", "Forest")]) });
  useDraftStore.getState().setWorkspacePlacement("human", { zone: "deck", row: 0, column: 0, order: 0 });
  useDraftStore.setState((state) => ({
    phase: "launching",
    view: { ...state.view!, seats: indices.map(botSeat) },
  }));
  persistence.loadDraftRun.mockResolvedValue(null);
}

async function settleTimers(): Promise<void> {
  await vi.runAllTimersAsync();
  await Promise.resolve();
}

const llmDraftEnabledAtLoad = useLlmStore.getState().draftEnabled;

/** The engine-issued id of the local FIFO session the saved record declares. */
const LOCAL_FIFO_SESSION_ID = "local-0123456789abcdef";
/** Nonzero, so its arrival at the engine as a `bigint` is visible. */
const FIFO_NOW_MS = 1_700_000_000_000;
const INVALID_REQUEST = { status: "rejected", reason: "invalid-request" } as const;

/**
 * Cogwork Librarian (CNS #58), whose Oracle text the engine reads as its one
 * additional-pick draft effect:
 *   Draft this card face up.
 *   As you draft a card, you may draft an additional card from that booster
 *   pack. If you do, put this card into that booster pack.
 */
function cogworkLibrarian(): DraftCardInstance {
  return {
    instance_id: "cogwork",
    name: "Cogwork Librarian",
    set_code: "CNS",
    collector_number: "58",
    rarity: "common",
    colors: [],
    cmc: 4,
    type_line: "Artifact Creature — Construct",
    draft_effect: "additional_pick",
  };
}

/**
 * Seat 0's view of a local FIFO draft: a literal that passes the client's FIFO
 * wire check. `promptGeneration: null` is a seat with no head and no prompt.
 */
function fifoView(options: {
  pool?: DraftCardInstance[];
  currentPack?: DraftCardInstance[];
  promptGeneration?: number | null;
  status?: DraftPlayerView["status"];
  effects?: FifoEffectOptions | null;
  requirements?: FifoSelectionRequirements;
  kind?: DraftPlayerView["kind"];
  sessionId?: string;
} = {}): DraftPlayerView {
  const sessionId = options.sessionId ?? LOCAL_FIFO_SESSION_ID;
  const promptGeneration = options.promptGeneration === undefined ? 3 : options.promptGeneration;
  return {
    ...view(options.pool ?? []),
    status: options.status ?? "Drafting",
    kind: options.kind ?? "Quick",
    current_pack: options.currentPack ?? [card("pk-a"), card("pk-b"), card("pk-c")],
    current_pack_number: 0,
    pick_number: 0,
    flow: "FifoAsync",
    fifo: {
      state: { session_id: sessionId, revision: promptGeneration ?? 0, paused: null, review_clock: null },
      progress: { completed_steps: 0, round_completed_steps: 0 },
      queue_count: promptGeneration === null ? 0 : 1,
      head: promptGeneration === null
        ? null
        : { pack_id: 0, opening_seat: 0, round: 0, original_size: 15 },
      prompt_id: promptGeneration === null
        ? null
        : { session_id: sessionId, seat: 0, generation: promptGeneration },
      requirements: options.requirements ?? { picks: 1, burns: 0 },
      effects: options.effects ?? null,
      clock: null,
    },
  } as DraftPlayerView;
}

/**
 * Resumes a saved record that declares the local FIFO session, at the pinned
 * time: the engine's local import answers `{ owner, view }`, and the resume's
 * LLM drafting declaration answers that same view.
 */
async function resumeFifo(options: {
  view?: DraftPlayerView;
  owner?: number;
  meta?: Record<string, unknown>;
  run?: DraftRunState | null;
  saved?: boolean;
  importError?: Error;
} = {}): Promise<DraftResumeOutcome> {
  vi.setSystemTime(FIFO_NOW_MS);
  persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
    id: "fifo-draft", setCode: "TST", setName: "Test", difficulty: 3, kind: "Quick",
    phase: "drafting", pickCount: 0, updatedAt: FIFO_NOW_MS,
    localFifoSessionId: LOCAL_FIFO_SESSION_ID,
    ...options.meta,
  });
  persistence.loadDraftRun.mockResolvedValue(options.run ?? null);
  persistence.loadQuickDraftSession.mockResolvedValue(options.saved === false ? null : {
    sessionJson: "fifo-saved", mainDeck: [], landCounts: {},
    poolSortMode: "color", poolPanelOpen: true, workspace: createDraftWorkspaceState(),
  });
  const importError = options.importError;
  if (importError === undefined) {
    const resumed = options.view ?? fifoView();
    wasm.import_local_fifo_session.mockReturnValue({ owner: options.owner ?? 7, view: resumed });
    wasm.local_fifo_set_llm_drafting.mockReturnValue(resumed);
  } else {
    wasm.import_local_fifo_session.mockImplementation(() => { throw importError; });
  }
  return useDraftStore.getState().resumeDraft();
}

function localFifoSelection(call: number): Record<string, unknown> {
  return JSON.parse(wasm.local_fifo_select.mock.calls[call]![1] as string) as Record<string, unknown>;
}

describe("draft store workspace authority", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.clearAllMocks();
    wasm.resolve_workspace_policy.mockImplementation((json) => resolveWorkspacePolicyFake(JSON.parse(json)));
    wasm.plan_workspace_suggestion.mockImplementation((json) => planWorkspaceSuggestionFake(JSON.parse(json)));
    wasm.resolve_deck_registration.mockImplementation((json) => resolveDeckRegistrationFake(JSON.parse(json)));
    vi.stubGlobal("fetch", vi.fn(async () => new Response("typed database")));
    formatGate.evaluate.mockResolvedValue({ compatible: true, reasons: [] });
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue(null);
    // Module state, so it survives `reset()` and would otherwise leak the
    // geometry one test publishes into the next.
    setArrivingCardBoardPreferences({
      ...createDefaultDraftWorkspacePreferences().sideboard,
      sort: "cmc",
      order: "none",
    });
    useDraftStore.getState().reset();
    // `reset()` deliberately keeps the player's chosen bot difficulty, so pin
    // it here to keep tests independent of order.
    useDraftStore.getState().setDifficulty(2);
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    useLlmStore.setState({ draftEnabled: llmDraftEnabledAtLoad });
  });

  describe("localized draft failures", () => {
    let previousLanguage: string;
    let previousGermanDraft: Record<string, unknown> | undefined;
    const messages = {
      run: {
        resumeUnavailable: "DE: Entwurf nicht verfügbar",
        startUnavailable: "DE: Partie konnte nicht starten",
        runComplete: "DE: Lauf abgeschlossen",
      },
      limitedDeck: {
        compatibilityUnavailable: "DE: Prüfung nicht verfügbar",
        validationTitle: "DE: Deck benötigt Aufmerksamkeit",
      },
    };
    const validRun = (): DraftRunState => ({
      format: "run", results: [], playerDeck: ["Player"], opponentDeck: ["Opponent"], usedBotSeats: [1],
    });

    beforeEach(async () => {
      previousLanguage = i18n.language;
      previousGermanDraft = i18n.hasResourceBundle("de", "draft")
        ? structuredClone(i18n.getResourceBundle("de", "draft")) : undefined;
      i18n.addResourceBundle("de", "draft", messages, true, true);
      await i18n.changeLanguage("de");
    });

    afterEach(async () => {
      i18n.removeResourceBundle("de", "draft");
      if (previousGermanDraft) i18n.addResourceBundle("de", "draft", previousGermanDraft);
      await i18n.changeLanguage(previousLanguage);
    });

    it.each(["missing run", "invalid run", "missing session", "storage error"])(
      "localizes resume %s and retains raw storage errors", async (failure) => {
        persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
          id: "localized", setCode: "TST", difficulty: 2, kind: "Quick",
          phase: failure === "missing session" ? "drafting" : "playing",
        });
        persistence.loadDraftRun.mockResolvedValue(failure === "invalid run"
          ? { ...validRun(), draft_set_codes: null } : null);
        persistence.loadQuickDraftSession.mockResolvedValue(null);
        if (failure === "storage error") persistence.loadDraftRun.mockRejectedValueOnce(new Error("IDB original cause"));
        expect(await useDraftStore.getState().resumeDraft()).toEqual({
          status: "unavailable", draftId: "localized",
          reason: failure === "storage error" ? "IDB original cause" : messages.run.resumeUnavailable,
        });
        expect(persistence.loadDraftRun).toHaveBeenCalledWith("localized");
        if (failure === "missing session") expect(persistence.loadQuickDraftSession).toHaveBeenCalledWith("localized");
        expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
        expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();
        persistence.loadDraftRun.mockResolvedValue(validRun());
        expect(await useDraftStore.getState().resumeDraft()).toEqual({ status: "resumed", draftId: "localized" });
        await useDraftStore.getState().launchNextMatch(vi.fn());
        expect(persistence.publishStagedDraftMatch).toHaveBeenCalledOnce();
      },
    );

    it.each(["invalid", "missing", "ambiguous", "complete", "conflict"])(
      "localizes %s next-match failure and permits the coherent sibling", async (failure) => {
        const run = validRun();
        useDraftStore.setState({ draftId: "localized", selectedSet: "TST", runState: run, runFormat: "run" });
        const badRun = failure === "invalid" ? { ...run, draft_set_codes: null }
          : failure === "ambiguous" ? { ...run, usedBotSeats: [1, 4] }
          : failure === "complete" ? { ...run, format: "single", results: [{ gameId: "done", result: "win" }] }
          : failure === "conflict" ? { ...run, format: "single" }
          : null;
        persistence.loadDraftRun.mockResolvedValue(badRun);
        const navigate = vi.fn();
        await expect(useDraftStore.getState().launchNextMatch(navigate)).rejects.toThrow(
          failure === "complete" ? messages.run.runComplete
            : failure === "conflict" ? messages.run.startUnavailable : messages.run.resumeUnavailable,
        );
        expect(persistence.loadDraftRun).toHaveBeenCalledWith("localized");
        expect(formatGate.evaluate).not.toHaveBeenCalled();
        expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
        expect(navigate).not.toHaveBeenCalled();
        persistence.loadDraftRun.mockResolvedValue(run);
        await useDraftStore.getState().launchNextMatch(navigate);
        expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
        expect(persistence.publishStagedDraftMatch).toHaveBeenCalledOnce();
        expect(navigate).toHaveBeenCalledOnce();
      },
    );

    it.each(["initial", "run-only"] as const)("localizes %s gate failures for both seats and preserves engine reasons", async (entry) => {
      if (entry === "initial") {
        await startLaunchWithBotSeats([1]);
        wasm.get_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
      } else {
        const run = validRun();
        useDraftStore.setState({ draftId: "localized", selectedSet: "TST", runState: run, runFormat: "run" });
        persistence.loadDraftRun.mockResolvedValue(run);
      }
      const navigate = vi.fn();
      const launch = () => entry === "initial"
        ? useDraftStore.getState().launchMatch(navigate) : useDraftStore.getState().launchNextMatch(navigate);
      for (const opponent of [false, true]) {
        for (const failure of ["malformed", "empty rejection", "empty reason", "engine reason"]) {
          formatGate.evaluate.mockClear();
          formatGate.evaluate.mockImplementation(async (request) => {
            if (((request as { main_deck: string[] }).main_deck[0] === "Opponent") !== opponent) {
              return { compatible: true, reasons: [] };
            }
            if (failure === "malformed") return {} as { compatible: boolean; reasons: string[] };
            if (failure === "empty rejection") throw new Error("");
            return { compatible: false, reasons: failure === "empty reason" ? [""] : ["engine original cause"] };
          });
          await expect(launch()).rejects.toThrow(failure === "engine reason" ? "engine original cause"
            : failure === "empty reason" ? messages.limitedDeck.validationTitle : messages.limitedDeck.compatibilityUnavailable);
          expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
          expect(persistence.publishInitialDraftMatch).not.toHaveBeenCalled();
          expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
          expect(navigate).not.toHaveBeenCalled();
        }
      }
      formatGate.evaluate.mockResolvedValue({ compatible: true, reasons: [] });
      await launch();
      expect(entry === "initial" ? persistence.publishInitialDraftMatch : persistence.publishStagedDraftMatch).toHaveBeenCalledOnce();
      expect(navigate).toHaveBeenCalledOnce();
    });

    it("preserves both raw launch and save causes under another locale", async () => {
      await startLaunchWithBotSeats([1]);
      wasm.get_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
      formatGate.evaluate.mockResolvedValueOnce({ compatible: false, reasons: ["engine original cause"] });
      persistence.persistQuickDraftSnapshot.mockRejectedValueOnce(new Error("storage original cause"));
      await expect(useDraftStore.getState().launchMatch(vi.fn())).rejects.toEqual(
        new Error("engine original cause\nstorage original cause"),
      );
      expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
      expect(persistence.persistQuickDraftSnapshot).toHaveBeenCalledOnce();
      expect(persistence.publishInitialDraftMatch).not.toHaveBeenCalled();
      await useDraftStore.getState().launchMatch(vi.fn());
      expect(persistence.publishInitialDraftMatch).toHaveBeenCalledOnce();
    });
  });

  it("keeps_the_chosen_bot_difficulty_through_start_and_reset", async () => {
    // The setup screen stays mounted while a start loads, so the lifecycle
    // reset must not snap the selector back to the Medium default.
    useDraftStore.getState().setDifficulty(4);
    wasm.start_quick_draft.mockReturnValue({ owner: 11, view: fifoView() });
    wasm.load_card_database.mockReturnValue(0);
    vi.stubGlobal("fetch", vi.fn(async () => new Response("{}")));

    const starting = useDraftStore.getState().startDraft("pool", "TST", "Test", 4);
    expect(useDraftStore.getState().difficulty).toBe(4);
    await starting;
    expect(useDraftStore.getState().difficulty).toBe(4);
    expect(wasm.start_quick_draft).toHaveBeenCalledWith("pool", 4, expect.any(Number), "\"EngineBots\"", expect.any(BigInt));

    useDraftStore.getState().reset();
    expect(useDraftStore.getState().difficulty).toBe(4);
  });

  it.each(["abandonDraft", "endRun"] as const)("keeps_the_chosen_bot_difficulty_when_%s_clears_a_draft", async (clear) => {
    wasm.start_quick_draft.mockReturnValue({ owner: 11, view: fifoView() });
    await useDraftStore.getState().startDraft("pool", "TST", "Test", 4);
    expect(useDraftStore.getState()).toMatchObject({ phase: "drafting", difficulty: 4 });

    await useDraftStore.getState()[clear]();
    expect(useDraftStore.getState()).toMatchObject({ phase: "setup", draftId: null, difficulty: 4 });
  });

  it("forwards the draft pick enhancement preference to the engine when a draft starts", async () => {
    wasm.start_quick_draft.mockReturnValue({ owner: 11, view: fifoView() });
    wasm.load_card_database.mockReturnValue(0);
    vi.stubGlobal("fetch", vi.fn(async () => new Response("{}")));

    usePreferencesStore.getState().setDraftPickEnhancements(true);
    await useDraftStore.getState().startDraft("pool", "MRD", "Mirrodin", 3);
    expect(wasm.set_draft_pick_enhancements).toHaveBeenLastCalledWith(true);

    usePreferencesStore.getState().setDraftPickEnhancements(false);
    await useDraftStore.getState().startDraft("pool", "MRD", "Mirrodin", 3);
    expect(wasm.set_draft_pick_enhancements).toHaveBeenLastCalledWith(false);
  });

  it("loads the typed database before a fresh difficulty-2 Quick match requests a bot deck", async () => {
    let databaseLoaded = false;
    wasm.load_card_database.mockImplementationOnce((database: Uint8Array) => {
      expect(new TextDecoder().decode(database)).toBe("typed database");
      databaseLoaded = true;
      return 0;
    });
    wasm.local_fifo_bot_deck.mockImplementationOnce(() => {
      if (!databaseLoaded) throw new Error("card database unavailable");
      return { main_deck: ["Opponent"], lands: {} };
    });
    wasm.start_quick_draft.mockReturnValue({ owner: 11, view: fifoView({ pool: [card("human", "Forest")] }) });

    await useDraftStore.getState().startDraft("pool", "TST", "Test", 2);
    useDraftStore.setState({ phase: "launching" });
    const navigate = vi.fn();
    await useDraftStore.getState().launchMatch(navigate);

    expect(fetch).toHaveBeenCalledWith("/card-data.json");
    expect(wasm.load_card_database).toHaveBeenCalledOnce();
    expect(wasm.local_fifo_bot_deck).toHaveBeenCalledOnce();
    expect(wasm.load_card_database.mock.invocationCallOrder[0])
      .toBeLessThan(wasm.local_fifo_bot_deck.mock.invocationCallOrder[0]!);
    expect(persistence.publishInitialDraftMatch).toHaveBeenCalledOnce();
    expect(navigate).toHaveBeenCalledOnce();
  });

  it("loads the typed database before a resumed difficulty-2 Quick match requests a bot deck", async () => {
    let databaseLoaded = false;
    wasm.load_card_database.mockImplementationOnce((database: Uint8Array) => {
      expect(new TextDecoder().decode(database)).toBe("typed database");
      databaseLoaded = true;
      return 0;
    });
    wasm.get_bot_deck.mockImplementationOnce(() => {
      if (!databaseLoaded) throw new Error("card database unavailable");
      return { main_deck: ["Opponent"], lands: {} };
    });
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
      id: "saved-quick", setCode: "TST", setName: "Test", difficulty: 2,
      kind: "Quick", phase: "launching", runFormat: "run",
    });
    persistence.loadQuickDraftSession.mockResolvedValue({
      sessionJson: "saved session", mainDeck: ["Forest"], landCounts: {},
      poolSortMode: "color", poolPanelOpen: true, workspace: null,
    });
    wasm.import_draft_session.mockReturnValue({
      ...view([card("human", "Forest")]), status: "Pairing",
    });

    expect(await useDraftStore.getState().resumeDraft())
      .toEqual({ status: "resumed", draftId: "saved-quick" });
    const navigate = vi.fn();
    await useDraftStore.getState().launchMatch(navigate);

    expect(fetch).toHaveBeenCalledWith("/card-data.json");
    expect(wasm.load_card_database).toHaveBeenCalledOnce();
    expect(wasm.import_draft_session).toHaveBeenCalledWith("saved session", 2);
    expect(wasm.get_bot_deck).toHaveBeenCalledOnce();
    expect(wasm.load_card_database.mock.invocationCallOrder[0])
      .toBeLessThan(wasm.get_bot_deck.mock.invocationCallOrder[0]!);
    expect(persistence.publishInitialDraftMatch).toHaveBeenCalledOnce();
    expect(navigate).toHaveBeenCalledOnce();
  });

  it("applies_pending_destination_only_after_pool_acknowledgement", async () => {
    await restoreLegacyQuick();
    const result = deferred<DraftPlayerView>();
    wasm.submit_pick.mockReturnValue(result.promise);

    const pick = useDraftStore.getState().pickCard("picked", "sideboard");
    expect(useDraftStore.getState().pendingPickIntent).toEqual({
      kind: "pick", instanceIds: ["picked"], destination: "sideboard",
    });
    expect(useDraftStore.getState().workspaceState?.placements.picked).toBeUndefined();

    result.resolve(view([card("picked")]));
    await pick;
    expect(useDraftStore.getState().workspaceState?.placements.picked.zone).toBe("sideboard");
    expect(useDraftStore.getState().pendingPickIntent).toBeNull();
    expect(projectWorkspaceMainDeck(
      useDraftStore.getState().workspaceState!,
      useDraftStore.getState().view!.pool,
    )).toEqual([]);
  });

  it("sorts_a_pool_arriving_on_a_state_install_into_the_boards_columns", async () => {
    // `startDraft` installs the whole pool through a `kind: "state"` operation,
    // which resolves no placement hint for any card — the path a restored Sealed
    // pool and a resumed Quick draft both take. Before `placeArrivingPoolCards`
    // was wired into this store every one of these landed in column 0.
    await restoreLegacyQuick({ view: view([cardWithCmc("cheap", 1), cardWithCmc("costly", 6)]) });

    const placements = useDraftStore.getState().workspaceState!.placements;
    expect(placements.cheap.column).toBe(1);
    expect(placements.costly.column).toBe(5);
  });

  it("sorts_a_hint_less_pool_pick_into_the_column_its_mana_value_means", async () => {
    // `PackDisplay.request` dispatches `pickCard` with no placement hint, so
    // `applyDestination` has only reconcile's column-0 default to fall back on.
    await restoreLegacyQuick();
    wasm.submit_pick.mockReturnValue(view([cardWithCmc("picked", 6)]));

    await useDraftStore.getState().pickCard("picked", "sideboard");

    expect(useDraftStore.getState().workspaceState!.placements.picked.column).toBe(5);
  });

  it("keeps_the_hint_column_on_a_deck_pick_that_resolved_one", async () => {
    // The arriving pass must not overrule a column someone chose — this is the
    // drag-and-drop target as well as `DraftPage.handleConfirmPick`'s resolution.
    await restoreLegacyQuick();
    wasm.submit_pick.mockReturnValue(view([cardWithCmc("picked", 6)]));

    await useDraftStore.getState().pickCard("picked", "deck", { column: 2 });

    expect(useDraftStore.getState().workspaceState!.placements.picked.column).toBe(2);
  });

  it("keeps the first confirmed pick independent of the previous draft's sort", async () => {
    const preferences: DraftBoardPreferences = { sort: "color", order: "none", columnCount: 3, rows: "one", showHeaders: true };
    const pool = [
      { ...card("pacifism", "Pacifism"), colors: ["W"] },
      { ...card("satyr", "Satyr Enchanter"), colors: ["G", "W"] },
      { ...card("old-manalith", "Manalith"), colors: [] },
    ];
    const kinds = ["white", "multicolor", "colorless"] as const;
    const previousView = fifoView({ pool });
    previousView.pool_groups.color_groups = pool.map((card, index) => ({
      kind: kinds[index], total: 1, cards: [{ card, count: 1, instance_ids: [card.instance_id] }],
    }));
    setArrivingCardBoardPreferences(preferences);
    wasm.start_quick_draft.mockReturnValue({ owner: 11, view: previousView });
    await useDraftStore.getState().startDraft("pool", "TST", "Test", 2);
    const previous = useDraftStore.getState();
    previous.setWorkspaceState(rebuildWorkspaceZone(
      previous.workspaceState!, "deck", pool, previousView.pool_groups, preferences,
      deliveredGroupsProjection(preferences.sort, previousView.pool_groups),
    ));
    expect(useDraftStore.getState().workspaceState!.placements["old-manalith"].column).toBe(2);

    useDraftStore.getState().reset();
    const manalith = { ...pool[2], instance_id: "new-manalith" };
    wasm.start_quick_draft.mockReturnValue({ owner: 11, view: fifoView({ currentPack: [manalith] }) });
    await useDraftStore.getState().startDraft("pool", "TST", "Test", 2);
    const fresh = useDraftStore.getState();
    wasm.local_fifo_select.mockReturnValue(fifoView({ pool: [manalith], promptGeneration: 4 }));
    fresh.selectCard(manalith.instance_id);
    const placement = resolveWorkspacePickPlacement(
      manalith, "deck", fresh.view!.pool, fresh.view!.pool_groups, fresh.workspaceState!, preferences,
    );
    await fresh.confirmPick("deck", placement);

    expect(useDraftStore.getState().workspaceState!.placements[manalith.instance_id].column).toBe(0);
  });

  it("places_a_pick_against_the_columns_the_page_published_not_the_module_default", async () => {
    // The seam the whole feature rests on: `installWorkspace` reads the board
    // geometry through `getArrivingCardBoardPreferences`, so a page that has
    // published three columns must get three-column placement. Three is chosen
    // because `manaValueColumn` clamps to `columnCount - 1`: a six-drop lands in
    // column 2 here and column 5 under the six-column Pool default, so no default
    // can produce this result.
    setArrivingCardBoardPreferences({
      sort: "cmc", order: "none", columnCount: 3, rows: "one", showHeaders: true,
    });
    await restoreLegacyQuick();
    wasm.submit_pick.mockReturnValue(view([cardWithCmc("picked", 6)]));

    await useDraftStore.getState().pickCard("picked", "sideboard");

    expect(useDraftStore.getState().workspaceState!.placements.picked.column).toBe(2);
  });

  it("places_an_install_before_any_publish_against_the_stored_preferences", async () => {
    // The OTHER end of that seam: `arrivingCardBoardPreferences` is seeded at
    // module init from `loadDraftWorkspacePreferences()`, and this install
    // reaches it with no `setArrivingCardBoardPreferences` call on the module
    // instance it reads — the `beforeEach` one lands on this file's static
    // instance, not the one imported below. Three stored columns against the
    // six-column module default: `manaValueColumn` clamps a six-drop to 2
    // here and to 5 under the defaults, so only the stored value produces this,
    // and replacing that initializer with `{ ...SIDEBOARD_DEFAULTS }` reds this test
    // with `expected 5 to be 2`.
    localStorage.setItem(DRAFT_WORKSPACE_PREFERENCES_KEY, JSON.stringify({
      ...createDefaultDraftWorkspacePreferences(),
      sideboard: { sort: "cmc", order: "none", columnCount: 3, rows: "one", showHeaders: true },
    }));
    // A fresh module registry: the initializer runs once per module instance,
    // and the instance this file imported statically is not it — drop
    // `vi.resetModules()` and this install places against the six-column
    // default instead, `expected 5 to be 2`. `vi.mock` registrations survive
    // `resetModules`: the pool asserted on below is the one
    // `wasm.start_quick_draft` returns, so the re-imported store is still
    // running against the mocked engine.
    vi.resetModules();
    const { useDraftStore: freshStore } = await import("../draftStore");
    wasm.start_quick_draft.mockReturnValue({ owner: 11, view: fifoView({ pool: [cardWithCmc("costly", 6)] }) });

    await freshStore.getState().startDraft("pool", "TST", "Test", 2);

    expect(freshStore.getState().workspaceState!.placements.costly.column).toBe(2);
    localStorage.removeItem(DRAFT_WORKSPACE_PREFERENCES_KEY);
  });

  it("leaves_a_hint_less_explicit_deck_pick_in_the_first_column", async () => {
    // An explicit Deck destination bypasses the Pool's arrival sort.
    await restoreLegacyQuick();
    wasm.submit_pick.mockReturnValue(view([cardWithCmc("picked", 6)]));

    await useDraftStore.getState().pickCard("picked", "deck");

    const placement = useDraftStore.getState().workspaceState!.placements.picked;
    expect(placement.zone).toBe("deck");
    expect(placement.column).toBe(0);
  });

  it("leaves_a_row_less_hint_on_a_two_row_board_in_the_reconcile_default_row", async () => {
    // `applyDestination` falls back per FIELD, so a hint naming only a column
    // leaves `row` to whatever placement is in the workspace. A drag that hits a
    // column but no row band sends exactly that shape. The arriving pass must
    // therefore skip hinted ids: were it to run, it would resolve this card's
    // row through the engine classification and change where a drag lands on a
    // two-row board, which is not this change's business.
    setArrivingCardBoardPreferences({
      sort: "cmc", order: "none", columnCount: 7, rows: "two", showHeaders: true,
    });
    await restoreLegacyQuick();
    wasm.submit_pick.mockReturnValue(view([cardWithCmc("picked", 6)]));

    await useDraftStore.getState().pickCard("picked", "deck", { column: 2 });

    const placement = useDraftStore.getState().workspaceState!.placements.picked;
    expect(placement.column).toBe(2);
    expect(placement.row).toBe(0);
  });

  it("has_exactly_one_reconciliation_call_inside_install_workspace", () => {
    const sourcePath = resolve(
      process.cwd(),
      `.${new URL("../draftStore.ts", import.meta.url).pathname}`,
    );
    const source = ts.createSourceFile(
      sourcePath,
      readFileSync(sourcePath, "utf8"),
      ts.ScriptTarget.Latest,
      true,
      ts.ScriptKind.TS,
    );
    const enclosingFunctions: string[] = [];
    const visit = (node: ts.Node, namedFunction: string | null): void => {
      let nextFunction = namedFunction;
      if (ts.isFunctionDeclaration(node) && node.name) nextFunction = node.name.text;
      if (ts.isCallExpression(node)
        && ts.isIdentifier(node.expression)
        && node.expression.text === "reconcileDraftWorkspace") {
        enclosingFunctions.push(nextFunction ?? "");
      }
      ts.forEachChild(node, (child) => visit(child, nextFunction));
    };
    visit(source, null);
    expect(enclosingFunctions).toEqual(["installWorkspace"]);
  });

  it("set_workspace_state_reconciles_projects_notifies_once_and_persists_once", async () => {
    await restoreLegacyQuick({ view: view([card("one", "Shared"), card("two", "Shared")]) });
    await settleTimers();
    vi.clearAllMocks();
    const current = useDraftStore.getState().workspaceState!;
    const next = {
      ...current,
      placements: {
        one: { zone: "sideboard" as const, row: 0, column: 3, order: 4 },
        stale: { zone: "deck" as const, row: 0, column: 0, order: 0 },
      },
    };
    const observations: unknown[] = [];
    const unsubscribe = useDraftStore.subscribe((state) => observations.push(state.workspaceState));

    useDraftStore.getState().setWorkspaceState(next);
    unsubscribe();

    const state = useDraftStore.getState();
    expect(observations).toHaveLength(1);
    expect(state.workspaceState?.placements).not.toHaveProperty("stale");
    expect(state.workspaceState?.placements.one).toMatchObject({ zone: "sideboard", column: 3 });
    expect(state.workspaceState?.placements).toHaveProperty("two.zone", "sideboard");
    expect(projectWorkspaceMainDeck(state.workspaceState!, state.view!.pool)).toEqual([]);
    expect(vi.getTimerCount()).toBe(1);
    await settleTimers();
    expect(persistence.persistQuickDraftSnapshot).toHaveBeenCalledOnce();
  });

  it("returns_total_outcomes_with_validation_before_contention", async () => {
    await restoreLegacyQuick();
    const result = deferred<DraftPlayerView>();
    wasm.submit_pick.mockReturnValue(result.promise);
    const admitted = useDraftStore.getState().pickCard("owner");
    const effectPick = useDraftStore.getState().pickCardWithDraftEffect as unknown as (
      authority: unknown,
      ids: unknown,
      destination?: unknown,
      hint?: unknown,
    ) => Promise<DraftPickOutcome>;

    await expect(effectPick("effect", ["one"], "deck"))
      .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    await expect(effectPick("effect", ["one", "two"], "deck"))
      .resolves.toEqual({ status: "ignored", reason: "busy" });
    await expect(effectPick("effect", ["one", "one"], "deck"))
      .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    await expect(effectPick("effect", ["effect", "two"], "deck"))
      .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    await expect(effectPick("effect", null, "deck"))
      .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    await expect(effectPick("effect", ["one", "two", "three"], "deck"))
      .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    await expect(effectPick("effect", ["", "two"], "deck"))
      .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    await expect(effectPick("effect", ["one", "two"], "invalid"))
      .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    await expect(effectPick("effect", ["one", "two"], "deck", { column: Number.NaN }))
      .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    await expect(effectPick("effect", ["one", "two"], "deck", { column: Number.POSITIVE_INFINITY }))
      .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    await expect(effectPick("effect", ["one", "two"], "deck", { column: 1.5 }))
      .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    await expect(effectPick("effect", ["one", "two"], "deck", { column: -1 }))
      .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    expect(wasm.submit_pick_with_draft_effect).not.toHaveBeenCalled();

    result.resolve(view([card("owner")]));
    await admitted;
  });

  it("rejects_unavailable_store_prerequisites_as_invalid_request", async () => {
    const actions = useDraftStore.getState();
    await expect(actions.pickCard("one"))
      .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    await expect(actions.confirmPick())
      .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    await expect(actions.pickCardWithDraftEffect("effect", ["one", "two"]))
      .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    await expect(actions.autoPickCard())
      .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    expect(wasm.submit_pick).not.toHaveBeenCalled();
    expect(wasm.submit_pick_with_draft_effect).not.toHaveBeenCalled();
    expect(wasm.auto_pick).not.toHaveBeenCalled();
  });

  it.each(["adapter", "draftId", "view", "workspaceState"] as const)(
    "rejects a missing %s prerequisite without invoking the adapter",
    async (field) => {
      await restoreLegacyQuick({ view: view([card("existing")]) });
      useDraftStore.setState({ [field]: null });
      vi.clearAllMocks();
      await expect(useDraftStore.getState().pickCard("requested"))
        .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
      expect(wasm.submit_pick).not.toHaveBeenCalled();
    },
  );

  it("acknowledges_ordinary_zero_to_one_and_allows_unrelated_additions", async () => {
    await restoreLegacyQuick();
    wasm.submit_pick.mockReturnValue(view([card("requested"), card("unrelated")]));
    await expect(useDraftStore.getState().pickCard("requested", "sideboard", { column: 5, row: 1 }))
      .resolves.toEqual({ status: "acknowledged" });
    expect(useDraftStore.getState().workspaceState?.placements.requested)
      .toMatchObject({ zone: "sideboard", column: 5, row: 1 });
    expect(useDraftStore.getState().workspaceState?.placements.unrelated.zone).toBe("sideboard");
  });

  it("appends_an_acknowledged_single_pick_to_its_resolved_target_stack", async () => {
    await restoreLegacyQuick({ view: view([card("target")]) });
    useDraftStore.getState().setWorkspacePlacement("target", {
      zone: "deck", row: 0, column: 5, order: 0,
    });
    wasm.submit_pick.mockReturnValue(view([card("target"), card("picked")]));

    await expect(useDraftStore.getState().pickCard("picked", "deck", { column: 5, row: 0 }))
      .resolves.toEqual({ status: "acknowledged" });

    const placements = useDraftStore.getState().workspaceState!.placements;
    expect(placements.target).toEqual({ zone: "deck", column: 5, row: 0, order: 0 });
    expect(placements.picked).toEqual({ zone: "deck", column: 5, row: 0, order: 1 });
  });

  it("acknowledges_a_selected_card_through_confirm_pick", async () => {
    await restoreLegacyQuick();
    useDraftStore.getState().selectCard("selected");
    wasm.submit_pick.mockReturnValue(view([card("selected")]));
    await expect(useDraftStore.getState().confirmPick("sideboard", { column: 2 }))
      .resolves.toEqual({ status: "acknowledged" });
    expect(useDraftStore.getState().workspaceState?.placements.selected)
      .toMatchObject({ zone: "sideboard", column: 2 });
    expect(useDraftStore.getState().selectedCard).toBeNull();
  });

  it("ignores_selection_replacement_while_pick_interaction_is_locked", () => {
    useDraftStore.setState({ selectedCard: "prior", pickInteractionLocked: true });

    useDraftStore.getState().selectCard("replacement");
    expect(useDraftStore.getState().selectedCard).toBe("prior");

    useDraftStore.setState({ pickInteractionLocked: false });
    useDraftStore.getState().selectCard("replacement");
    expect(useDraftStore.getState().selectedCard).toBe("replacement");
  });

  it.each([
    ["unchanged", [], []],
    ["pre-existing", [card("requested")], [card("requested")]],
    ["duplicate", [], [card("requested"), card("requested")]],
  ])("rejects ordinary %s acknowledgment", async (_label, before, after) => {
    await restoreLegacyQuick({ view: view(before) });
    const original = useDraftStore.getState().workspaceState;
    wasm.submit_pick.mockReturnValue(view(after));
    await expect(useDraftStore.getState().pickCard("requested"))
      .resolves.toEqual({ status: "rejected", reason: "unacknowledged" });
    expect(useDraftStore.getState().workspaceState).toBe(original);
    expect(useDraftStore.getState()).toMatchObject({
      pendingPickIntent: null,
      pickInteractionLocked: false,
    });
  });

  it("passes_distinct_mutable_two_element_copy", async () => {
    await restoreLegacyQuick({ view: view([card("effect")]) });
    const tuple = ["first", "second"] as const;
    const leaseSpy = vi.spyOn(DraftEngineOperationLease.prototype, "submitPickWithDraftEffect");
    wasm.submit_pick_with_draft_effect.mockReturnValue(view([
      card("effect"), card("first"), card("second"),
    ]));

    await expect(useDraftStore.getState().pickCardWithDraftEffect("effect", tuple))
      .resolves.toEqual({ status: "acknowledged" });

    const adapterIds = leaseSpy.mock.calls[0]?.[1];
    expect(adapterIds).toEqual(tuple);
    expect(adapterIds).not.toBe(tuple);
  });

  it("appends_a_hint_less_pool_draft_effect_pick_in_request_order", async () => {
    // `appends_acknowledged_draft_effect_cards_in_request_order`, below, sends
    // `"sideboard"` with a `{ column: 4 }` hint, so `operationResolvesOwnPlacement`
    // excludes both ids from the arriving pass and that test stays green whichever
    // side of the switch the pass runs on. THIS case — deck, no hint — is what
    // `PackDisplay.request` dispatches, and it is the one that makes the pass's
    // position relative to the switch observable: run the pass after
    // `applyDestination` instead and these two land in POOL order (`first` then
    // `second`) rather than the requested order.
    await restoreLegacyQuick({ view: view([card("effect")]) });
    wasm.submit_pick_with_draft_effect.mockReturnValue(view([
      { ...cardWithCmc("effect", 3) },
      { ...cardWithCmc("first", 3) },
      { ...cardWithCmc("second", 3) },
    ]));

    await expect(useDraftStore.getState().pickCardWithDraftEffect(
      "effect", ["second", "first"], "deck",
    )).resolves.toEqual({ status: "acknowledged" });

    const placements = useDraftStore.getState().workspaceState!.placements;
    expect(placements.second.order).toBe(0);
    expect(placements.first.order).toBe(1);
  });

  it("appends_acknowledged_draft_effect_cards_in_request_order", async () => {
    await restoreLegacyQuick({ view: view([card("effect")]) });
    wasm.submit_pick_with_draft_effect.mockReturnValue(view([
      card("effect"), card("first"), card("second"),
    ]));
    await expect(useDraftStore.getState().pickCardWithDraftEffect(
      "effect", ["first", "second"], "sideboard", { column: 4 },
    )).resolves.toEqual({ status: "acknowledged" });
    const placements = useDraftStore.getState().workspaceState!.placements;
    expect(placements.effect.zone).toBe("sideboard");
    expect(placements.first).toEqual({ zone: "sideboard", column: 4, row: 0, order: 0 });
    expect(placements.second).toEqual({ zone: "sideboard", column: 4, row: 0, order: 1 });
  });

  it.each([
    ["partial", [card("effect"), card("first")]],
    ["unchanged", [card("effect")]],
    ["duplicate", [card("effect"), card("first"), card("first"), card("second")]],
  ])("rejects effect %s acknowledgment atomically", async (_label, returnedPool) => {
    await restoreLegacyQuick({ view: view([card("effect")]) });
    const original = useDraftStore.getState().workspaceState;
    wasm.submit_pick_with_draft_effect.mockReturnValue(view(returnedPool));
    await expect(useDraftStore.getState().pickCardWithDraftEffect("effect", ["first", "second"]))
      .resolves.toEqual({ status: "rejected", reason: "unacknowledged" });
    expect(useDraftStore.getState().workspaceState).toBe(original);
  });

  it("sorts_an_auto_picked_card_that_carries_no_hint_of_its_own", async () => {
    // The other direction of the `acknowledged-auto-pick` arm, and the solo twin
    // of the pod store's `sorts an auto-picked card that carries no hint of its
    // own`. `performPick` builds this card's hint as
    // `request.placementHints?.[addedInstanceId]`, so an id the page's
    // pack-keyed map does not cover — or any bare `autoPickCard("sideboard")` —
    // arrives with no decision of its own and must be sorted, not parked in
    // column 0.
    await restoreLegacyQuick();
    wasm.auto_pick.mockReturnValue(view([cardWithCmc("added", 6)]));

    await expect(useDraftStore.getState().autoPickCard("sideboard"))
      .resolves.toEqual({ status: "acknowledged" });

    expect(useDraftStore.getState().workspaceState!.placements.added.column).toBe(5);
  });

  it("leaves_a_row_less_auto_pick_hint_on_a_two_row_board_in_the_reconcile_default_row", async () => {
    // The `acknowledged-auto-pick` arm of the same exclusion. `validPlacementHint`
    // admits a hint with no `row`, and `DraftPage.handleAutoPick` builds its hints
    // from `resolveWorkspacePickPlacement`, which omits `row` on a one-row board —
    // a persisted or restored intent can therefore carry that shape into a
    // two-row board. Without the arm the arriving pass decides the row instead.
    setArrivingCardBoardPreferences({
      sort: "cmc", order: "none", columnCount: 7, rows: "two", showHeaders: true,
    });
    await restoreLegacyQuick();
    wasm.auto_pick.mockReturnValue(view([
      { ...cardWithCmc("added", 6), type_line: "Creature — Bear" },
    ]));

    await expect(useDraftStore.getState().autoPickCard("sideboard", { added: { column: 2 } }))
      .resolves.toEqual({ status: "acknowledged" });

    const placement = useDraftStore.getState().workspaceState!.placements.added;
    expect(placement.column).toBe(2);
    expect(placement.row).toBe(0);
  });

  it("appends_the_acknowledged_auto_pick_to_its_resolved_target_stack", async () => {
    await restoreLegacyQuick({ view: view([card("existing"), card("target")]) });
    useDraftStore.getState().setWorkspacePlacement("existing", {
      zone: "sideboard", row: 0, column: 2, order: 0,
    });
    useDraftStore.getState().setWorkspacePlacement("target", {
      zone: "sideboard", row: 1, column: 4, order: 0,
    });
    wasm.auto_pick.mockReturnValue(view([card("existing"), card("target"), card("added")]));
    await expect(useDraftStore.getState().autoPickCard("sideboard", {
      added: { column: 4, row: 1 },
    }))
      .resolves.toEqual({ status: "acknowledged" });
    expect(useDraftStore.getState().workspaceState?.placements.existing.zone).toBe("sideboard");
    expect(useDraftStore.getState().workspaceState?.placements.target)
      .toEqual({ zone: "sideboard", column: 4, row: 1, order: 0 });
    expect(useDraftStore.getState().workspaceState?.placements.added)
      .toEqual({ zone: "sideboard", column: 4, row: 1, order: 1 });
  });

  it.each([
    ["unchanged", [card("existing")]],
    ["duplicate growth", [card("existing"), card("existing")]],
    ["removal", []],
    ["substitution", [card("replacement")]],
    ["multiple additions", [card("existing"), card("one"), card("two")]],
  ])("rejects auto-pick %s acknowledgment", async (_label, returnedPool) => {
    await restoreLegacyQuick({ view: view([card("existing")]) });
    const original = useDraftStore.getState().workspaceState;
    wasm.auto_pick.mockReturnValue(view(returnedPool));
    await expect(useDraftStore.getState().autoPickCard())
      .resolves.toEqual({ status: "rejected", reason: "unacknowledged" });
    expect(useDraftStore.getState().workspaceState).toBe(original);
  });

  it("blocks_all_workspace_mutations_when_each_authority_signal_is_independently_set", async () => {
    const attemptAll = async (): Promise<void> => {
      const state = useDraftStore.getState();
      useDraftStore.getState().setWorkspaceState({
        ...state.workspaceState!,
        placements: {},
      });
      useDraftStore.getState().setWorkspacePlacement("one", {
        zone: "sideboard", row: 0, column: 1, order: 0,
      });
      useDraftStore.getState().addBasicLand("Island");
      useDraftStore.getState().removeBasicLand("Island");
      await useDraftStore.getState().autoSuggestDeck();
      await useDraftStore.getState().autoSuggestLands();
    };

    await restoreLegacyQuick({ view: view([card("one", "Shared"), card("two", "Shared")]) });
    await settleTimers();
    vi.clearAllMocks();
    const baseline = useDraftStore.getState().workspaceState;

    useDraftStore.setState({ pickInteractionLocked: true });
    let notifications = 0;
    let unsubscribe = useDraftStore.subscribe(() => { notifications += 1; });
    await attemptAll();
    unsubscribe();
    expect(notifications).toBe(0);
    expect(useDraftStore.getState().workspaceState).toBe(baseline);

    useDraftStore.getState().reset();
    await restoreLegacyQuick({ view: view([card("one", "Shared"), card("two", "Shared")]) });
    const intentBaseline = useDraftStore.getState().workspaceState;
    useDraftStore.setState({
      pendingPickIntent: { kind: "pick", instanceIds: ["held"], destination: "deck" },
    });
    notifications = 0;
    unsubscribe = useDraftStore.subscribe(() => { notifications += 1; });
    await attemptAll();
    unsubscribe();
    expect(notifications).toBe(0);
    expect(useDraftStore.getState().workspaceState).toBe(intentBaseline);

    useDraftStore.getState().reset();
    await restoreLegacyQuick({ view: view([card("one", "Shared"), card("two", "Shared")]) });
    const tokenBaseline = useDraftStore.getState().workspaceState;
    const submitResult = deferred<DraftPlayerView>();
    wasm.submit_deck.mockReturnValue(submitResult.promise);
    const submit = useDraftStore.getState().submitDeck();
    await Promise.resolve();
    notifications = 0;
    unsubscribe = useDraftStore.subscribe(() => { notifications += 1; });
    await attemptAll();
    unsubscribe();
    expect(notifications).toBe(0);
    expect(useDraftStore.getState().workspaceState).toBe(tokenBaseline);
    expect(wasm.suggest_deck).not.toHaveBeenCalled();
    expect(wasm.suggest_lands).not.toHaveBeenCalled();
    submitResult.resolve(view([card("one", "Shared"), card("two", "Shared")]));
    await submit;

    wasm.suggest_deck.mockReturnValue({ main_deck: ["Shared"], lands: {} });
    wasm.suggest_lands.mockReturnValue({ Island: 1 });
    useDraftStore.getState().setWorkspaceState(useDraftStore.getState().workspaceState!);
    useDraftStore.getState().setWorkspacePlacement("one", {
      zone: "sideboard", row: 0, column: 1, order: 0,
    });
    useDraftStore.getState().addBasicLand("Island");
    useDraftStore.getState().removeBasicLand("Island");
    await useDraftStore.getState().autoSuggestDeck();
    await useDraftStore.getState().autoSuggestLands();
    expect(wasm.suggest_deck).toHaveBeenCalledOnce();
    expect(wasm.suggest_lands).toHaveBeenCalledOnce();
  });

  it.each([
    ["deck fulfillment", "deck", false],
    ["deck rejection", "deck", true],
    ["land fulfillment", "lands", false],
    ["land rejection", "lands", true],
  ] as const)("invalidated deferred %s settles inert after pick admission", async (
    _label,
    family,
    rejectSuggestion,
  ) => {
    await restoreLegacyQuick({ view: view([card("existing")]) });
    await settleTimers();
    vi.clearAllMocks();
    const suggestionResult = deferred<unknown>();
    if (family === "deck") wasm.suggest_deck.mockReturnValue(suggestionResult.promise);
    else wasm.suggest_lands.mockReturnValue(suggestionResult.promise);
    const suggestion = family === "deck"
      ? useDraftStore.getState().autoSuggestDeck()
      : useDraftStore.getState().autoSuggestLands();
    const suggestionMock = family === "deck" ? wasm.suggest_deck : wasm.suggest_lands;
    await vi.waitFor(() => expect(suggestionMock).toHaveBeenCalledOnce());
    const pickResult = deferred<DraftPlayerView>();
    wasm.submit_pick.mockReturnValue(pickResult.promise);
    const pick = useDraftStore.getState().pickCard("picked");
    const before = useDraftStore.getState().workspaceState;

    if (rejectSuggestion) suggestionResult.reject(new Error("late suggestion"));
    else suggestionResult.resolve(family === "deck" ? { main_deck: [], lands: {} } : {});
    await expect(suggestion).resolves.toBeUndefined();
    expect(useDraftStore.getState().workspaceState).toBe(before);

    pickResult.resolve(view([card("existing"), card("picked")]));
    await expect(pick).resolves.toEqual({ status: "acknowledged" });
  });

  it.each([
    ["deck fulfillment", "deck", false],
    ["deck rejection", "deck", true],
    ["land fulfillment", "lands", false],
    ["land rejection", "lands", true],
  ] as const)("invalidated deferred %s settles inert after lifecycle replacement", async (
    _label,
    family,
    rejectSuggestion,
  ) => {
    await restoreLegacyQuick({ view: view([card("existing")]) });
    const suggestionResult = deferred<unknown>();
    if (family === "deck") wasm.suggest_deck.mockReturnValue(suggestionResult.promise);
    else wasm.suggest_lands.mockReturnValue(suggestionResult.promise);
    const suggestion = family === "deck"
      ? useDraftStore.getState().autoSuggestDeck()
      : useDraftStore.getState().autoSuggestLands();
    const suggestionMock = family === "deck" ? wasm.suggest_deck : wasm.suggest_lands;
    await vi.waitFor(() => expect(suggestionMock).toHaveBeenCalledOnce());
    useDraftStore.getState().reset();
    const replacement = useDraftStore.getState();

    if (rejectSuggestion) suggestionResult.reject(new Error("late suggestion"));
    else suggestionResult.resolve(family === "deck" ? { main_deck: [], lands: {} } : {});
    await expect(suggestion).resolves.toBeUndefined();
    expect(useDraftStore.getState()).toMatchObject({
      interactionGeneration: replacement.interactionGeneration,
      workspaceState: null,
    });
  });

  it("preserves_fresh_suggestion_failures", async () => {
    await restoreLegacyQuick({ view: view([card("existing")]) });
    wasm.suggest_deck.mockRejectedValue(new Error("live suggestion"));
    await expect(useDraftStore.getState().autoSuggestDeck()).rejects.toThrow("live suggestion");
  });

  it("recovers a submitted Cube run without its separate session and launches its exact stage at Hard", async () => {
    const run: DraftRunState = {
      format: "run", results: [], playerDeck: ["Player"], opponentDeck: ["Opponent"],
      usedBotSeats: [2], booster_pack_pool: [],
      activeMatch: { draftId: "durable", gameId: "same-game", format: "run",
        resultCountAtLaunch: 0, botSeat: 2, opponentDeck: ["Opponent"] },
    };
    const actualPersistence = await vi.importActual<typeof import("../../services/quickDraftPersistence")>(
      "../../services/quickDraftPersistence",
    );
    localStorage.setItem(ACTIVE_QUICK_DRAFT_KEY, JSON.stringify({
      id: "durable", setCode: "custom-cube", difficulty: 3, kind: "Quick",
      phase: "playing", pickCount: 40, updatedAt: Date.now(),
    }));
    persistence.inspectActiveQuickDraftLifecycle.mockImplementationOnce(() =>
      actualPersistence.inspectActiveQuickDraftLifecycle("inspect"));
    persistence.loadDraftRun.mockResolvedValue(run);
    persistence.loadQuickDraftSession.mockResolvedValue(null);
    const outcome = await useDraftStore.getState().resumeDraft();
    expect(outcome).toEqual({ status: "resumed", draftId: "durable" });
    expect(useDraftStore.getState()).toMatchObject({ draftId: "durable", phase: "playing",
      difficulty: 3, runFormat: "run", runState: run, adapter: null, view: null, workspaceState: null });
    expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();

    const navigate = vi.fn();
    await useDraftStore.getState().launchNextMatch(navigate);
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    expect(formatGate.evaluate.mock.calls.map(([request]) => (request as { main_deck: string[] }).main_deck))
      .toEqual([["Player"], ["Opponent"]]);
    expect(persistence.publishStagedDraftMatch).toHaveBeenCalledWith(expect.objectContaining({
      draftId: "durable", gameId: "same-game", payload: expect.objectContaining({ booster_pack_pool: [] }),
    }));
    expect(navigate).toHaveBeenCalledWith(expect.stringContaining("difficulty=Hard"));
    expect(navigate).toHaveBeenCalledWith(expect.stringContaining("/game/same-game?"));
    localStorage.removeItem(ACTIVE_QUICK_DRAFT_KEY);
  });

  it("uses stored Bo3 format for run-only preflight and refuses unsupported empty sideboards", async () => {
    const run: DraftRunState = { format: "bo3", results: [], playerDeck: ["Player"],
      opponentDeck: ["Opponent"], usedBotSeats: [1], booster_pack_pool: [],
      activeMatch: { draftId: "bo3-run", gameId: "bo3-game", format: "bo3",
        resultCountAtLaunch: 0, botSeat: 1, opponentDeck: ["Opponent"] } };
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
      id: "bo3-run", setCode: "custom-cube", difficulty: 2, kind: "Quick", phase: "playing",
    });
    persistence.loadDraftRun.mockResolvedValue(run);
    persistence.loadQuickDraftSession.mockResolvedValue(null);
    expect(await useDraftStore.getState().resumeDraft()).toEqual({ status: "resumed", draftId: "bo3-run" });
    formatGate.evaluate.mockImplementation(async (request: unknown) => ({
      compatible: (request as { selected_match_type: string }).selected_match_type !== "Bo3",
      reasons: ["BO3 requires a sideboard"],
    }));
    const navigate = vi.fn();
    await expect(useDraftStore.getState().launchNextMatch(navigate)).rejects.toThrow("BO3 requires a sideboard");
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    for (const [request] of formatGate.evaluate.mock.calls) {
      expect(request).toMatchObject({ selected_format: "Limited", selected_match_type: "Bo3", sideboard: [] });
    }
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
    expect(useDraftStore.getState()).toMatchObject({ phase: "playing", runState: run });
    expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();
  });

  it.each([5, 2.5])("refuses persisted finite invalid difficulty %s while retaining the run ID", async (difficulty) => {
    const run: DraftRunState = { format: "run", results: [], playerDeck: ["Player"],
      opponentDeck: ["Opponent"], usedBotSeats: [1], booster_pack_pool: [] };
    const actualPersistence = await vi.importActual<typeof import("../../services/quickDraftPersistence")>(
      "../../services/quickDraftPersistence",
    );
    localStorage.setItem(ACTIVE_QUICK_DRAFT_KEY, JSON.stringify({
      id: "invalid-difficulty", setCode: "custom-cube", difficulty, kind: "Quick",
      phase: "playing", pickCount: 40, updatedAt: Date.now(),
    }));
    expect((await actualPersistence.inspectActiveQuickDraftLifecycle("inspect"))?.id).toBe("invalid-difficulty");
    persistence.inspectActiveQuickDraftLifecycle.mockImplementationOnce(() =>
      actualPersistence.inspectActiveQuickDraftLifecycle("inspect"));
    persistence.loadDraftRun.mockResolvedValue(run);
    persistence.loadQuickDraftSession.mockResolvedValue(null);
    const outcome = await useDraftStore.getState().resumeDraft();
    expect(outcome).toEqual({ status: "unavailable", draftId: "invalid-difficulty",
      reason: "This draft run is unavailable. End Run to draft again." });
    expect(useDraftStore.getState().draftId).toBe("invalid-difficulty");
    expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();
    expect(formatGate.evaluate).not.toHaveBeenCalled();
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    expect(localStorage.getItem(ACTIVE_QUICK_DRAFT_KEY)).not.toBeNull();
    localStorage.removeItem(ACTIVE_QUICK_DRAFT_KEY);
  });

  it("keeps an unreadable run available for Retry Resume and succeeds after the read recovers", async () => {
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
      id: "read-retry", setCode: "TST", difficulty: 2, kind: "Quick", phase: "playing",
    });
    const run: DraftRunState = { format: "run", results: [], playerDeck: ["Player"],
      opponentDeck: ["Opponent"], usedBotSeats: [1] };
    persistence.loadDraftRun.mockRejectedValueOnce(new Error("IndexedDB read failed")).mockResolvedValue(run);
    persistence.loadQuickDraftSession.mockResolvedValue(null);
    expect(await useDraftStore.getState().resumeDraft()).toEqual({
      status: "unavailable", draftId: "read-retry", reason: "IndexedDB read failed",
    });
    expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();
    expect(await useDraftStore.getState().resumeDraft()).toEqual({ status: "resumed", draftId: "read-retry" });
    expect(useDraftStore.getState().runState).toEqual(run);
    await useDraftStore.getState().launchNextMatch(vi.fn());
    expect(formatGate.evaluate.mock.calls.map(([request]) => (request as { draft_set_codes: string[] }).draft_set_codes))
      .toEqual([[], []]);
  });

  it.each(["session read", "adapter import"])("recovers a complete run when the separate %s fails", async (failure) => {
    const run: DraftRunState = { format: "single", results: [{ gameId: "finished", result: "win" }],
      playerDeck: ["Player"], opponentDeck: ["Opponent"], usedBotSeats: [1], booster_pack_pool: [] };
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
      id: "complete-run", setCode: "custom-cube", difficulty: 2, kind: "Quick", phase: "complete",
    });
    persistence.loadDraftRun.mockResolvedValue(run);
    if (failure === "session read") {
      persistence.loadQuickDraftSession.mockRejectedValueOnce(new Error("session read failed"));
    } else {
      persistence.loadQuickDraftSession.mockResolvedValueOnce({ sessionJson: "broken session",
        mainDeck: [], landCounts: {}, poolSortMode: "color", poolPanelOpen: true, workspace: null });
      wasm.import_draft_session.mockImplementationOnce(() => { throw new Error("import failed"); });
    }
    expect(await useDraftStore.getState().resumeDraft()).toEqual({ status: "resumed", draftId: "complete-run" });
    expect(useDraftStore.getState()).toMatchObject({ phase: "complete", draftId: "complete-run",
      runState: run, runFormat: "single", adapter: null, view: null, workspaceState: null });
    expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();
  });

  it("mints one run-only stage from the stored opponent and refuses a rejecting engine gate", async () => {
    const run: DraftRunState = { format: "run", results: [{ gameId: "prior", result: "draw" }],
      playerDeck: ["Player"], opponentDeck: ["Opponent"], usedBotSeats: [4], booster_pack_pool: [] };
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
      id: "new-stage", setCode: "custom-cube", difficulty: 1, kind: "Quick", phase: "playing",
    });
    persistence.loadDraftRun.mockResolvedValue(run);
    persistence.loadQuickDraftSession.mockResolvedValue(null);
    expect((await useDraftStore.getState().resumeDraft()).status).toBe("resumed");
    formatGate.evaluate.mockImplementation(async (request: unknown) => ({
      compatible: !(request as { main_deck: string[] }).main_deck.includes("Opponent"),
      reasons: ["Opponent deck is not legal"],
    }));
    const navigate = vi.fn();
    await expect(useDraftStore.getState().launchNextMatch(navigate)).rejects.toThrow("Opponent deck is not legal");
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
    expect(wasm.get_bot_deck).not.toHaveBeenCalled();
    expect(useDraftStore.getState().runState).toEqual(run);
    formatGate.evaluate.mockResolvedValue({ compatible: true, reasons: [] });
    await useDraftStore.getState().launchNextMatch(navigate);
    expect(persistence.publishStagedDraftMatch).toHaveBeenCalledWith(expect.objectContaining({
      run: expect.objectContaining({ opponentDeck: ["Opponent"],
        activeMatch: expect.objectContaining({ draftId: "new-stage", botSeat: 4, opponentDeck: ["Opponent"] }) }),
    }));
    expect(wasm.get_bot_deck).not.toHaveBeenCalled();
    expect(navigate).toHaveBeenCalledOnce();
  });

  it.each([null, false])("refuses persisted malformed activeMatch %s before run-only resume and launch", async (activeMatch) => {
    vi.useRealTimers();
    const draftId = `malformed-stage-${String(activeMatch)}`;
    const run: DraftRunState = { format: "run", results: [], playerDeck: ["Player"],
      opponentDeck: ["Opponent"], usedBotSeats: [1], booster_pack_pool: [] };
    const malformedRun = { ...run, activeMatch } as unknown as DraftRunState;
    const actualPersistence = await vi.importActual<typeof import("../../services/quickDraftPersistence")>(
      "../../services/quickDraftPersistence",
    );
    localStorage.setItem(ACTIVE_QUICK_DRAFT_KEY, JSON.stringify({
      id: draftId, setCode: "custom-cube", difficulty: 2, kind: "Quick",
      phase: "playing", pickCount: 40, updatedAt: Date.now(),
    }));
    await actualPersistence.saveDraftRun(draftId, malformedRun);
    persistence.inspectActiveQuickDraftLifecycle.mockImplementation(() =>
      actualPersistence.inspectActiveQuickDraftLifecycle("inspect"));
    persistence.loadDraftRun.mockImplementation(() => actualPersistence.loadDraftRun(draftId));
    persistence.loadQuickDraftSession.mockResolvedValue(null);

    expect(await useDraftStore.getState().resumeDraft()).toEqual({
      status: "unavailable", draftId, reason: "This draft run is unavailable. End Run to draft again.",
    });
    expect(persistence.loadDraftRun).toHaveBeenCalledWith(draftId);
    expect(useDraftStore.getState()).toMatchObject({ draftId, runState: null });
    expect(await actualPersistence.loadDraftRun(draftId)).toEqual(malformedRun);
    expect(localStorage.getItem(ACTIVE_QUICK_DRAFT_KEY)).not.toBeNull();
    expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();

    // An actually absent stage may resume and mint a new game from this run.
    await actualPersistence.saveDraftRun(draftId, run);
    expect(await useDraftStore.getState().resumeDraft()).toEqual({ status: "resumed", draftId });
    expect(useDraftStore.getState().runState).toEqual(run);
    await actualPersistence.saveDraftRun(draftId, malformedRun);
    const navigate = vi.fn();
    await expect(useDraftStore.getState().launchNextMatch(navigate)).rejects.toThrow("This draft run is unavailable. End Run to draft again.");
    expect(await actualPersistence.loadDraftRun(draftId)).toEqual(malformedRun);
    expect(formatGate.evaluate).not.toHaveBeenCalled();
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
    expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();

    await actualPersistence.saveDraftRun(draftId, run);
    await useDraftStore.getState().launchNextMatch(navigate);
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    expect(persistence.publishStagedDraftMatch).toHaveBeenCalledWith(expect.objectContaining({
      draftId, run: expect.objectContaining({ activeMatch: expect.objectContaining({ draftId }) }),
    }));
    expect(navigate).toHaveBeenCalledOnce();
    await actualPersistence.clearDraftRun(draftId);
    localStorage.removeItem(ACTIVE_QUICK_DRAFT_KEY);
  });

  it.each([null, false])("refuses persisted malformed activeMatch %s with a restored full session", async (activeMatch) => {
    vi.useRealTimers();
    const draftId = `full-malformed-stage-${String(activeMatch)}`;
    const run: DraftRunState = { format: "run", results: [], playerDeck: ["Player"],
      opponentDeck: ["Opponent"], usedBotSeats: [1] };
    const malformedRun = { ...run, activeMatch } as unknown as DraftRunState;
    const actualPersistence = await vi.importActual<typeof import("../../services/quickDraftPersistence")>(
      "../../services/quickDraftPersistence",
    );
    localStorage.setItem(ACTIVE_QUICK_DRAFT_KEY, JSON.stringify({
      id: draftId, setCode: "TST", difficulty: 2, kind: "Quick",
      phase: "playing", pickCount: 40, updatedAt: Date.now(),
    }));
    await actualPersistence.saveDraftRun(draftId, malformedRun);
    persistence.inspectActiveQuickDraftLifecycle.mockImplementation(() =>
      actualPersistence.inspectActiveQuickDraftLifecycle("inspect"));
    persistence.loadDraftRun.mockImplementation(() => actualPersistence.loadDraftRun(draftId));
    persistence.loadQuickDraftSession.mockResolvedValue({
      sessionJson: "saved session", mainDeck: ["Player"], landCounts: {},
      poolSortMode: "color", poolPanelOpen: true, workspace: null,
    });
    wasm.import_draft_session.mockReturnValue(view([card("player", "Player")]));

    expect(await useDraftStore.getState().resumeDraft()).toEqual({
      status: "unavailable", draftId, reason: "This draft run is unavailable. End Run to draft again.",
    });
    expect(useDraftStore.getState()).toMatchObject({ draftId, runState: null, adapter: null });
    expect(await actualPersistence.loadDraftRun(draftId)).toEqual(malformedRun);
    expect(persistence.saveDraftRun).not.toHaveBeenCalled();
    expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();

    // A genuinely absent stage in the same full-session path may launch.
    await actualPersistence.saveDraftRun(draftId, run);
    expect(await useDraftStore.getState().resumeDraft()).toEqual({ status: "resumed", draftId });
    expect(wasm.import_draft_session).toHaveBeenCalledWith("saved session", 2);
    expect(useDraftStore.getState()).toMatchObject({ draftId, runState: run, phase: "playing" });
    expect(useDraftStore.getState().adapter).not.toBeNull();
    expect(useDraftStore.getState().workspaceState).not.toBeNull();

    await actualPersistence.saveDraftRun(draftId, malformedRun);
    const navigate = vi.fn();
    await expect(useDraftStore.getState().launchNextMatch(navigate)).rejects.toThrow("This draft run is unavailable. End Run to draft again.");
    expect(await actualPersistence.loadDraftRun(draftId)).toEqual(malformedRun);
    expect(wasm.get_bot_deck).not.toHaveBeenCalled();
    expect(formatGate.evaluate).not.toHaveBeenCalled();
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();

    await actualPersistence.saveDraftRun(draftId, run);
    wasm.get_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
    await useDraftStore.getState().launchNextMatch(navigate);
    expect(wasm.get_bot_deck).toHaveBeenCalled();
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    expect(persistence.publishStagedDraftMatch).toHaveBeenCalledWith(expect.objectContaining({
      draftId, run: expect.objectContaining({ activeMatch: expect.objectContaining({ draftId }) }),
    }));
    expect(navigate).toHaveBeenCalledOnce();
    await actualPersistence.clearDraftRun(draftId);
    localStorage.removeItem(ACTIVE_QUICK_DRAFT_KEY);
  });

  it("refuses an empty durable player deck in a full session and validates the published deck on retry", async () => {
    vi.useRealTimers();
    const draftId = "full-empty-player";
    const run: DraftRunState = { format: "run", results: [], playerDeck: ["Stored"],
      opponentDeck: ["Opponent"], usedBotSeats: [1] };
    const emptyRun = { ...run, playerDeck: [] };
    const actualPersistence = await vi.importActual<typeof import("../../services/quickDraftPersistence")>(
      "../../services/quickDraftPersistence",
    );
    localStorage.setItem(ACTIVE_QUICK_DRAFT_KEY, JSON.stringify({
      id: draftId, setCode: "custom-cube", difficulty: 2, kind: "Quick",
      phase: "playing", pickCount: 40, updatedAt: Date.now(),
    }));
    await actualPersistence.saveDraftRun(draftId, emptyRun);
    persistence.inspectActiveQuickDraftLifecycle.mockImplementation(() =>
      actualPersistence.inspectActiveQuickDraftLifecycle("inspect"));
    persistence.loadDraftRun.mockImplementation(() => actualPersistence.loadDraftRun(draftId));
    persistence.loadQuickDraftSession.mockResolvedValue({
      sessionJson: "saved session", mainDeck: ["Projected"], landCounts: {},
      poolSortMode: "color", poolPanelOpen: true, workspace: null,
    });
    wasm.import_draft_session.mockReturnValue(view([card("projected", "Projected")]));
    wasm.booster_pack_pool_for_game.mockReturnValue([]);

    expect(await useDraftStore.getState().resumeDraft()).toEqual({
      status: "unavailable", draftId, reason: "This draft run is unavailable. End Run to draft again.",
    });
    expect(useDraftStore.getState()).toMatchObject({ draftId, runState: null, adapter: null });
    expect(wasm.import_draft_session).not.toHaveBeenCalled();
    expect(await actualPersistence.loadDraftRun(draftId)).toEqual(emptyRun);
    expect(localStorage.getItem(ACTIVE_QUICK_DRAFT_KEY)).not.toBeNull();
    expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();

    // A complete run without a stage can restore its historical Cube source.
    await actualPersistence.saveDraftRun(draftId, run);
    expect(await useDraftStore.getState().resumeDraft()).toEqual({ status: "resumed", draftId });
    expect(useDraftStore.getState()).toMatchObject({ phase: "playing", runState: {
      playerDeck: ["Stored"], booster_pack_pool: [],
    } });
    expect(useDraftStore.getState().adapter).not.toBeNull();
    wasm.get_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
    const navigate = vi.fn();

    await actualPersistence.saveDraftRun(draftId, emptyRun);
    await expect(useDraftStore.getState().launchNextMatch(navigate)).rejects.toThrow("This draft run is unavailable. End Run to draft again.");
    expect(formatGate.evaluate).not.toHaveBeenCalled();
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();

    await actualPersistence.saveDraftRun(draftId, run);
    formatGate.evaluate.mockImplementation(async (request: unknown) => {
      const deck = request as { main_deck: string[] };
      return {
        compatible: deck.main_deck[0] !== "Stored",
        reasons: deck.main_deck[0] === "Stored" ? ["Stored deck is invalid"] : [],
      };
    });
    await expect(useDraftStore.getState().launchNextMatch(navigate)).rejects.toThrow("Stored deck is invalid");
    expect(formatGate.evaluate).toHaveBeenCalledWith(expect.objectContaining({ main_deck: ["Stored"] }));
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();

    formatGate.evaluate.mockResolvedValue({ compatible: true, reasons: [] });
    await useDraftStore.getState().launchNextMatch(navigate);
    expect(persistence.publishStagedDraftMatch).toHaveBeenCalledWith(expect.objectContaining({
      draftId, run: expect.objectContaining({ playerDeck: ["Stored"], activeMatch: expect.objectContaining({ draftId }) }),
      payload: expect.objectContaining({ player: expect.objectContaining({ main_deck: ["Stored"] }), booster_pack_pool: [] }),
    }));
    expect(navigate).toHaveBeenCalledOnce();
    expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();
    await actualPersistence.clearDraftRun(draftId);
    localStorage.removeItem(ACTIVE_QUICK_DRAFT_KEY);
  });

  it("refuses an empty persisted stage game ID, then retries a valid stage", async () => {
    vi.useRealTimers();
    const draftId = "empty-stage-game";
    const run: DraftRunState = {
      format: "run", results: [], playerDeck: ["Player"], opponentDeck: ["Opponent"],
      usedBotSeats: [1], booster_pack_pool: [],
      activeMatch: { draftId, gameId: "same-stage", format: "run",
        resultCountAtLaunch: 0, botSeat: 1, opponentDeck: ["Opponent"] },
    };
    const emptyGameRun: DraftRunState = {
      ...run, activeMatch: { ...run.activeMatch!, gameId: "" },
    };
    const actualPersistence = await vi.importActual<typeof import("../../services/quickDraftPersistence")>(
      "../../services/quickDraftPersistence",
    );
    localStorage.setItem(ACTIVE_QUICK_DRAFT_KEY, JSON.stringify({
      id: draftId, setCode: "custom-cube", difficulty: 2, kind: "Quick",
      phase: "playing", pickCount: 40, updatedAt: Date.now(),
    }));
    await actualPersistence.saveDraftRun(draftId, emptyGameRun);
    persistence.inspectActiveQuickDraftLifecycle.mockImplementation(() =>
      actualPersistence.inspectActiveQuickDraftLifecycle("inspect"));
    persistence.loadDraftRun.mockImplementation(() => actualPersistence.loadDraftRun(draftId));
    persistence.loadQuickDraftSession.mockResolvedValue(null);

    expect(await useDraftStore.getState().resumeDraft()).toEqual({
      status: "unavailable", draftId, reason: "This draft run is unavailable. End Run to draft again.",
    });
    expect(useDraftStore.getState()).toMatchObject({ draftId, runState: null });
    expect(await actualPersistence.loadDraftRun(draftId)).toEqual(emptyGameRun);
    expect(localStorage.getItem(ACTIVE_QUICK_DRAFT_KEY)).not.toBeNull();
    expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();

    await actualPersistence.saveDraftRun(draftId, run);
    expect(await useDraftStore.getState().resumeDraft()).toEqual({ status: "resumed", draftId });
    expect(useDraftStore.getState()).toMatchObject({ phase: "playing", runState: run });
    await actualPersistence.saveDraftRun(draftId, emptyGameRun);
    const navigate = vi.fn();
    await expect(useDraftStore.getState().launchNextMatch(navigate)).rejects.toThrow("This draft run is unavailable. End Run to draft again.");
    expect(await actualPersistence.loadDraftRun(draftId)).toEqual(emptyGameRun);
    expect(formatGate.evaluate).not.toHaveBeenCalled();
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
    expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();

    await actualPersistence.saveDraftRun(draftId, run);
    await useDraftStore.getState().launchNextMatch(navigate);
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    expect(persistence.publishStagedDraftMatch).toHaveBeenCalledWith(expect.objectContaining({
      draftId, gameId: "same-stage",
    }));
    expect(navigate).toHaveBeenCalledWith(expect.stringContaining("/game/same-stage?"));
    await actualPersistence.clearDraftRun(draftId);
    localStorage.removeItem(ACTIVE_QUICK_DRAFT_KEY);
  });

  it("refuses a persisted stage owned by another draft on resume and launch", async () => {
    vi.useRealTimers();
    const draftId = "stage-owner";
    const run: DraftRunState = {
      format: "run", results: [], playerDeck: ["Player"], opponentDeck: ["Opponent"],
      usedBotSeats: [1], booster_pack_pool: [],
      activeMatch: { draftId, gameId: "same-stage", format: "run",
        resultCountAtLaunch: 0, botSeat: 1, opponentDeck: ["Opponent"] },
    };
    const wrongOwnerRun: DraftRunState = {
      ...run, activeMatch: { ...run.activeMatch!, draftId: "another-draft" },
    };
    const actualPersistence = await vi.importActual<typeof import("../../services/quickDraftPersistence")>(
      "../../services/quickDraftPersistence",
    );
    localStorage.setItem(ACTIVE_QUICK_DRAFT_KEY, JSON.stringify({
      id: draftId, setCode: "custom-cube", difficulty: 2, kind: "Quick",
      phase: "playing", pickCount: 40, updatedAt: Date.now(),
    }));
    await actualPersistence.saveDraftRun(draftId, wrongOwnerRun);
    persistence.inspectActiveQuickDraftLifecycle.mockImplementation(() =>
      actualPersistence.inspectActiveQuickDraftLifecycle("inspect"));
    persistence.loadDraftRun.mockImplementation(() => actualPersistence.loadDraftRun(draftId));
    persistence.loadQuickDraftSession.mockResolvedValue(null);

    expect(await useDraftStore.getState().resumeDraft()).toEqual({
      status: "unavailable", draftId, reason: "This draft run is unavailable. End Run to draft again.",
    });
    expect(useDraftStore.getState()).toMatchObject({ draftId, runState: null });
    expect(await actualPersistence.loadDraftRun(draftId)).toEqual(wrongOwnerRun);
    expect(localStorage.getItem(ACTIVE_QUICK_DRAFT_KEY)).not.toBeNull();
    expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();

    await actualPersistence.saveDraftRun(draftId, run);
    expect(await useDraftStore.getState().resumeDraft()).toEqual({ status: "resumed", draftId });
    expect(useDraftStore.getState()).toMatchObject({ phase: "playing", runState: run });
    await actualPersistence.saveDraftRun(draftId, wrongOwnerRun);
    const navigate = vi.fn();
    await expect(useDraftStore.getState().launchNextMatch(navigate)).rejects.toThrow("This draft run is unavailable. End Run to draft again.");
    expect(await actualPersistence.loadDraftRun(draftId)).toEqual(wrongOwnerRun);
    expect(formatGate.evaluate).not.toHaveBeenCalled();
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
    expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();

    await actualPersistence.saveDraftRun(draftId, run);
    await useDraftStore.getState().launchNextMatch(navigate);
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    expect(persistence.publishStagedDraftMatch).toHaveBeenCalledWith(expect.objectContaining({
      draftId, gameId: "same-stage",
    }));
    expect(navigate).toHaveBeenCalledOnce();
    await actualPersistence.clearDraftRun(draftId);
    localStorage.removeItem(ACTIVE_QUICK_DRAFT_KEY);
  });

  it("refuses a nonfinite in-memory difficulty changed through the store after a valid resume", async () => {
    const run: DraftRunState = { format: "run", results: [], playerDeck: ["Player"],
      opponentDeck: ["Opponent"], usedBotSeats: [1] };
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
      id: "difficulty-change", setCode: "TST", difficulty: 3, kind: "Quick", phase: "playing",
    });
    persistence.loadDraftRun.mockResolvedValue(run);
    persistence.loadQuickDraftSession.mockResolvedValue(null);
    expect((await useDraftStore.getState().resumeDraft()).status).toBe("resumed");
    useDraftStore.getState().setDifficulty(Number.NaN);
    const navigate = vi.fn();
    await expect(useDraftStore.getState().launchNextMatch(navigate)).rejects.toThrow("This draft run is unavailable. End Run to draft again.");
    expect(formatGate.evaluate).not.toHaveBeenCalled();
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
  });

  it("keeps the same unresolved run-only stage after publisher rejection and retries it", async () => {
    const run: DraftRunState = { format: "run", results: [], playerDeck: ["Player"],
      opponentDeck: ["Opponent"], usedBotSeats: [1],
      activeMatch: { draftId: "publish-retry", gameId: "same-stage", format: "run",
        resultCountAtLaunch: 0, botSeat: 1, opponentDeck: ["Opponent"] } };
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
      id: "publish-retry", setCode: "TST", difficulty: 2, kind: "Quick", phase: "playing",
    });
    persistence.loadDraftRun.mockResolvedValue(run);
    persistence.loadQuickDraftSession.mockResolvedValue(null);
    expect((await useDraftStore.getState().resumeDraft()).status).toBe("resumed");
    persistence.publishStagedDraftMatch.mockRejectedValueOnce(new Error("handoff write failed"));
    const navigate = vi.fn();
    await expect(useDraftStore.getState().launchNextMatch(navigate)).rejects.toThrow("handoff write failed");
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    expect(useDraftStore.getState()).toMatchObject({ phase: "playing", runState: run });
    expect(navigate).not.toHaveBeenCalled();
    await useDraftStore.getState().launchNextMatch(navigate);
    const publishedCalls = persistence.publishStagedDraftMatch.mock.calls as unknown as Array<[{ gameId: string }]>;
    expect(publishedCalls.map(([input]) => input.gameId)).toEqual(["same-stage", "same-stage"]);
    expect(navigate).toHaveBeenCalledOnce();
  });

  it.each(["serialized", "literal"])("keeps nonfinite %s metadata at the parser boundary", async (encoding) => {
    const actualPersistence = await vi.importActual<typeof import("../../services/quickDraftPersistence")>(
      "../../services/quickDraftPersistence",
    );
    const raw = encoding === "serialized"
      ? JSON.stringify({ id: "nonfinite", setCode: "TST", difficulty: Number.NaN,
        phase: "playing", pickCount: 40, updatedAt: Date.now() })
      : `{ "id": "nonfinite", "setCode": "TST", "difficulty": NaN, "phase": "playing", "pickCount": 40, "updatedAt": ${Date.now()} }`;
    localStorage.setItem(ACTIVE_QUICK_DRAFT_KEY, raw);
    expect(await actualPersistence.inspectActiveQuickDraftLifecycle("inspect")).toBeNull();
    expect(localStorage.getItem(ACTIVE_QUICK_DRAFT_KEY)).toBeNull();
    expect(persistence.loadDraftRun).not.toHaveBeenCalled();
  });

  it("routes_resume_suggestions_and_submit_through_workspace_installation", async () => {
    // This drafting-session case has no durable run, regardless of earlier launch fixtures.
    persistence.loadDraftRun.mockReset().mockResolvedValue(null);
    const savedWorkspace = {
      ...createDraftWorkspaceState(),
      placements: {
        stale: { zone: "sideboard" as const, row: 0, column: 0, order: 0 },
      },
    };
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
      id: "resume-id",
      setCode: "TST",
      setName: "Test",
      difficulty: 2,
      kind: "Quick",
      phase: "drafting",
    });
    persistence.loadQuickDraftSession.mockResolvedValue({
      sessionJson: "session",
      phase: "drafting",
      mainDeck: [],
      landCounts: {},
      poolSortMode: "color",
      poolPanelOpen: true,
      workspace: savedWorkspace,
    });
    wasm.import_draft_session.mockReturnValue(view([
      card("fresh", "Fresh"), card("same-name", "Fresh"), card("surplus", "Fresh"),
    ]));

    await useDraftStore.getState().resumeDraft();
    expect(useDraftStore.getState().workspaceState?.placements).not.toHaveProperty("stale");
    expect(useDraftStore.getState().workspaceState?.placements.fresh.zone).toBe("sideboard");
    expect(vi.getTimerCount()).toBe(0);
    expect(projectWorkspaceMainDeck(useDraftStore.getState().workspaceState!, useDraftStore.getState().view!.pool)).toEqual([]);

    wasm.suggest_deck.mockReturnValue({ main_deck: ["Fresh", "Fresh"], lands: { Island: 2 } });
    await useDraftStore.getState().autoSuggestDeck();
    const afterSuggestion = useDraftStore.getState().workspaceState!;
    expect(afterSuggestion.placements.fresh.zone).toBe("deck");
    expect(afterSuggestion.placements["same-name"].zone).toBe("deck");
    expect(afterSuggestion.placements.surplus.zone).toBe("sideboard");
    expect(projectWorkspaceLandCounts(useDraftStore.getState().workspaceState!)).toEqual({ Island: 2 });

    wasm.suggest_lands.mockReturnValue({ Plains: 1 });
    await useDraftStore.getState().autoSuggestLands();
    const afterLands = useDraftStore.getState().workspaceState!;
    expect(projectWorkspaceLandCounts(afterLands)).toEqual({ Plains: 1 });
    for (const id of ["fresh", "same-name", "surplus"]) {
      expect(afterLands.placements[id]).toBe(afterSuggestion.placements[id]);
    }

    const submittedView = { ...view([card("returned", "Returned")]), status: "Pairing" as const };
    wasm.submit_deck.mockReturnValue(submittedView);
    await useDraftStore.getState().submitDeck();
    expect(useDraftStore.getState()).toMatchObject({
      view: submittedView,
      phase: "launching",
    });
    expect(useDraftStore.getState().workspaceState?.placements).not.toHaveProperty("fresh");
    expect(useDraftStore.getState().workspaceState?.placements.returned.zone).toBe("sideboard");
    expect(projectWorkspaceMainDeck(
      useDraftStore.getState().workspaceState!,
      useDraftStore.getState().view!.pool,
    )).toEqual([]);
  });

  it.each([
    {
      label: "Sealed run between games (session Pairing, run in progress)",
      kind: "Sealed",
      persistedPhase: "playing",
      sessionStatus: "Pairing",
      expectedPhase: "playing",
    },
    {
      label: "Sealed run finished (session Pairing, run complete)",
      kind: "Sealed",
      persistedPhase: "complete",
      sessionStatus: "Pairing",
      expectedPhase: "complete",
    },
    {
      label: "Quick run between games (session Complete, run in progress)",
      kind: "Quick",
      persistedPhase: "playing",
      sessionStatus: "Complete",
      expectedPhase: "playing",
    },
    {
      label: "Quick run finished (session Complete, run complete)",
      kind: "Quick",
      persistedPhase: "complete",
      sessionStatus: "Complete",
      expectedPhase: "complete",
    },
  ])("resume keeps the run phase: $label", async ({
    kind,
    persistedPhase,
    sessionStatus,
    expectedPhase,
  }) => {
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
      id: "run-id",
      setCode: "TST",
      setName: "Test",
      difficulty: 2,
      kind,
      phase: persistedPhase,
      runFormat: "run",
      runWins: persistedPhase === "complete" ? 7 : 1,
      runLosses: persistedPhase === "complete" ? 3 : 0,
      runDraws: 0,
    });
    persistence.loadQuickDraftSession.mockResolvedValue({
      sessionJson: "session",
      mainDeck: ["C1", "C2"],
      landCounts: {},
      poolSortMode: "color",
      poolPanelOpen: true,
      workspace: null,
    });
    persistence.loadDraftRun.mockResolvedValue({
      format: "run",
      results: persistedPhase === "complete"
        ? [
          { gameId: "g1", result: "win" }, { gameId: "g2", result: "win" },
          { gameId: "g3", result: "win" }, { gameId: "g4", result: "win" },
          { gameId: "g5", result: "win" }, { gameId: "g6", result: "win" },
          { gameId: "g7", result: "win" },
        ]
        : [{ gameId: "g1", result: "win" }],
      playerDeck: ["C1", "C2"],
      opponentDeck: ["O1", "O2"],
      usedBotSeats: [1],
    });
    wasm.import_draft_session.mockReturnValue({
      ...view([card("c1", "C1"), card("c2", "C2")]),
      kind,
      status: sessionStatus,
    });

    await useDraftStore.getState().resumeDraft();

    expect(useDraftStore.getState().phase).toBe(expectedPhase);
    // A Sealed run launched as Full Run must resume as Full Run, not fall
    // back to the event's single-match default — next-match staging compares
    // the store format against the persisted run's format.
    expect(useDraftStore.getState().runFormat).toBe("run");
    expect(useDraftStore.getState().runState?.format).toBe("run");
  });

  it("resume before a Sealed run's first match keeps launching with the remembered format", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response("database", { status: 200 })));
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
      id: "sealed-pre-run-id",
      setCode: "TST",
      setName: "Test",
      difficulty: 2,
      kind: "Sealed",
      phase: "launching",
      runFormat: "run", // user already picked Full Run on the format picker
    });
    persistence.loadQuickDraftSession.mockResolvedValue({
      sessionJson: "session",
      mainDeck: ["C1", "C2"],
      landCounts: { Plains: 2 },
      poolSortMode: "color",
      poolPanelOpen: true,
      workspace: null,
    });
    persistence.loadDraftRun.mockResolvedValue(null);
    wasm.import_draft_session.mockReturnValue({
      ...view([card("c1", "C1"), card("c2", "C2")]),
      kind: "Sealed",
      status: "Pairing",
    });

    await useDraftStore.getState().resumeDraft();

    expect(useDraftStore.getState().phase).toBe("launching");
    expect(useDraftStore.getState().runFormat).toBe("run");
    expect(useDraftStore.getState().runState).toBeNull();
  });

  it("persists a nondefault format picker choice before the first match and restores it on resume", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response("database", { status: 200 })));
    const poolView = {
      ...view([card("c1", "C1"), card("c2", "C2")]),
      kind: "Sealed" as const,
      status: "Deckbuilding" as const,
    };
    wasm.start_sealed_draft.mockReturnValue(poolView);
    await useDraftStore.getState().startSealedDraft("pool", "TST", "Test", 2);
    useDraftStore.getState().completeSealedOpening();
    wasm.submit_deck.mockReturnValue({ ...poolView, status: "Pairing" });
    await useDraftStore.getState().submitDeck();
    expect(useDraftStore.getState().phase).toBe("launching");
    expect(useDraftStore.getState().runFormat).toBe("single");
    const metaOf = (): { runFormat?: string; phase?: string } | null => {
      const calls = persistence.persistQuickDraftSnapshot.mock.calls;
      return calls.length > 0 ? calls[calls.length - 1][3] : null;
    };

    await settleTimers();
    // Deck submission persisted the Sealed default (Single Match).
    expect(metaOf()?.runFormat).toBe("single");

    // Choosing Full Run on the picker must persist: the run record only
    // appears at Start Match, so the persisted meta is the sole pre-run
    // resume authority. Without the schedule, the last meta stays "single".
    useDraftStore.getState().setRunFormat("run");
    await settleTimers();
    expect(metaOf()?.runFormat).toBe("run");

    // Reload before a run exists — the resumed picker must show the choice.
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue(
      metaOf(),
    );
    persistence.loadQuickDraftSession.mockResolvedValue({
      sessionJson: "session",
      mainDeck: ["C1", "C2"],
      landCounts: {},
      poolSortMode: "color",
      poolPanelOpen: true,
      workspace: null,
    });
    persistence.loadDraftRun.mockResolvedValue(null);
    wasm.import_draft_session.mockReturnValue({ ...poolView, status: "Pairing" });

    await useDraftStore.getState().resumeDraft();

    expect(useDraftStore.getState().phase).toBe("launching");
    expect(useDraftStore.getState().runFormat).toBe("run");
    expect(useDraftStore.getState().runState).toBeNull();
  });

  it("resumes an interrupted first-match launch from the durable run (stale launching meta)", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response("database", { status: 200 })));
    // Crash between publishInitialDraftMatch's run write and meta write:
    // meta still says "launching", but the durable run is committed with an
    // active staged match. Resume must show Between Matches, not the picker.
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValueOnce({
      id: "interrupted-launch-id",
      setCode: "TST",
      setName: "Test",
      difficulty: 2,
      kind: "Sealed",
      phase: "launching",
      runFormat: "run",
    });
    persistence.loadQuickDraftSession.mockResolvedValueOnce({
      sessionJson: "session",
      mainDeck: ["C1", "C2"],
      landCounts: {},
      poolSortMode: "color",
      poolPanelOpen: true,
      workspace: null,
    });
    persistence.loadDraftRun.mockResolvedValueOnce({
      format: "run",
      results: [],
      playerDeck: ["C1", "C2"],
      opponentDeck: ["O1", "O2"],
      usedBotSeats: [1],
      activeMatch: {
        draftId: "interrupted-launch-id",
        gameId: "g1",
        format: "run",
        resultCountAtLaunch: 0,
        botSeat: 1,
        opponentDeck: ["O1", "O2"],
      },
    });
    wasm.import_draft_session.mockReturnValue({
      ...view([card("c1", "C1"), card("c2", "C2")]),
      kind: "Sealed",
      status: "Pairing",
    });

    await useDraftStore.getState().resumeDraft();

    expect(useDraftStore.getState().phase).toBe("playing");
    expect(useDraftStore.getState().runState?.activeMatch?.gameId).toBe("g1");
  });

  it("resumes a terminal run as complete (stale playing meta)", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response("database", { status: 200 })));
    // Crash between recordDraftMatchResult's run write and meta write: meta
    // still says "playing", but the durable run has hit the 3-loss limit.
    // Resume must show RunComplete — Between Matches would reject Next Match.
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValueOnce({
      id: "interrupted-result-id",
      setCode: "TST",
      setName: "Test",
      difficulty: 2,
      kind: "Sealed",
      phase: "playing",
      runFormat: "run",
    });
    persistence.loadQuickDraftSession.mockResolvedValueOnce({
      sessionJson: "session",
      mainDeck: ["C1", "C2"],
      landCounts: {},
      poolSortMode: "color",
      poolPanelOpen: true,
      workspace: null,
    });
    persistence.loadDraftRun.mockResolvedValueOnce({
      format: "run",
      results: [
        { gameId: "g1", result: "loss" },
        { gameId: "g2", result: "loss" },
        { gameId: "g3", result: "loss" },
      ],
      playerDeck: ["C1", "C2"],
      opponentDeck: ["O1", "O2"],
      usedBotSeats: [1],
      activeMatch: undefined,
    });
    wasm.import_draft_session.mockReturnValue({
      ...view([card("c1", "C1"), card("c2", "C2")]),
      kind: "Sealed",
      status: "Pairing",
    });

    await useDraftStore.getState().resumeDraft();

    expect(useDraftStore.getState().phase).toBe("complete");
    expect(useDraftStore.getState().runState?.results).toHaveLength(3);
  });

  it("records a resumed run's result with legacy metadata lacking runFormat", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response("database", { status: 200 })));
    // ActiveQuickDraftMeta deliberately permits an absent runFormat (legacy
    // metadata shape). Resume restores the format from the durable run —
    // result recording must not gate out on the absent meta field and drop
    // the match, and the replacement metadata must learn the run's format so
    // a later recording is not dropped the same way.
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
      id: "legacy-meta-id",
      setCode: "TST",
      setName: "Test",
      difficulty: 2,
      kind: "Sealed",
      phase: "playing",
      // no runFormat field — legacy shape
    });
    persistence.loadQuickDraftSession.mockResolvedValueOnce({
      sessionJson: "session",
      mainDeck: ["C1", "C2"],
      landCounts: {},
      poolSortMode: "color",
      poolPanelOpen: true,
      workspace: null,
    });
    persistence.loadDraftRun.mockResolvedValueOnce({
      format: "run",
      results: [{ gameId: "g1", result: "win" }],
      playerDeck: ["C1", "C2"],
      opponentDeck: ["O1", "O2"],
      usedBotSeats: [1],
      activeMatch: undefined,
    });
    wasm.import_draft_session.mockReturnValue({
      ...view([card("c1", "C1"), card("c2", "C2")]),
      kind: "Sealed",
      status: "Pairing",
    });

    await useDraftStore.getState().resumeDraft();
    expect(useDraftStore.getState().phase).toBe("playing");
    expect(useDraftStore.getState().runFormat).toBe("run");

    const recorded: Array<{
      gameId: string;
      result: DraftMatchResult;
      metaRunFormat?: string;
      metaPhase?: string;
    }> = [];
    persistence.recordDraftMatchResult.mockImplementation(async (input) => {
      const nextRun: DraftRunState = {
        format: "run",
        results: [{ gameId: input.gameId, result: input.result }],
        playerDeck: ["C1", "C2"],
        opponentDeck: ["O1", "O2"],
        usedBotSeats: [1],
      };
      const meta = input.makeMeta(nextRun);
      recorded.push({
        gameId: input.gameId,
        result: input.result,
        metaRunFormat: meta.runFormat,
        metaPhase: meta.phase,
      });
      return { run: nextRun, meta };
    });

    await useDraftStore.getState().recordMatchResult("g2", "win");

    // The result reached the durable writer at all (not gated out), and the
    // replacement metadata carries the run's format for future recordings.
    expect(recorded).toHaveLength(1);
    expect(recorded[0]?.gameId).toBe("g2");
    expect(recorded[0]?.result).toBe("win");
    expect(recorded[0]?.metaRunFormat).toBe("run");
    expect(recorded[0]?.metaPhase).toBe("playing");
    expect(useDraftStore.getState().runState?.results).toHaveLength(1);
    expect(useDraftStore.getState().phase).toBe("playing");
  });

  it.each([
    {
      label: "without virtual lands",
      addLands: [] as string[],
      expected: ["Spell"],
    },
    {
      label: "with virtual lands",
      addLands: ["Plains", "Island"],
      expected: ["Spell", "Plains", "Island"],
    },
  ])("submits the exact deck $label", async ({ addLands, expected }) => {
    await restoreLegacyQuick({ view: view([card("spell", "Spell")]) });
    useDraftStore.getState().setWorkspacePlacement("spell", { zone: "deck", row: 0, column: 0, order: 0 });
    for (const land of addLands) useDraftStore.getState().addBasicLand(land);

    wasm.submit_deck.mockReturnValue({ ...view(), status: "Pairing" });
    await useDraftStore.getState().submitDeck();

    expect(wasm.submit_deck).toHaveBeenCalledWith(JSON.stringify(expected), "[]", null, JSON.stringify(["spell", ...addLands.map(() => null)]));
  });

  it("excludes sideboard virtual lands from the submitted deck", async () => {
    await restoreLegacyQuick({ view: view([card("spell", "Spell")]) });
    useDraftStore.getState().setWorkspacePlacement("spell", { zone: "deck", row: 0, column: 0, order: 0 });
    useDraftStore.getState().addBasicLand("Plains");
    useDraftStore.getState().addBasicLand("Island");
    const workspace = useDraftStore.getState().workspaceState!;
    const sideboardIsland = workspace.virtualBasics.find((basic) => basic.name === "Island")!;
    useDraftStore.getState().setWorkspacePlacement(sideboardIsland.instanceId, {
      zone: "sideboard",
      row: 0,
      column: 0,
      order: 0,
    });

    wasm.submit_deck.mockReturnValue({ ...view(), status: "Pairing" });
    await useDraftStore.getState().submitDeck();

    expect(wasm.submit_deck).toHaveBeenCalledWith(JSON.stringify(["Spell", "Plains"]), "[]", null, '["spell",null]');
  });

  it("starts Sealed and acknowledges the final Quick pick with nonempty Pool and empty Deck", async () => {
    const sealed = { ...view([card("sealed-spell", "Wind Drake")]), kind: "Sealed" as const, status: "Deckbuilding" as const };
    wasm.start_sealed_draft.mockReturnValue(sealed);
    await useDraftStore.getState().startSealedDraft("pool", "TST", "Test", 2);
    useDraftStore.getState().completeSealedOpening();
    const get = useDraftStore.getState;
    expect(get().phase).toBe("deckbuilding");
    expect(get().workspaceState?.placements["sealed-spell"].zone).toBe("sideboard");
    expect(projectWorkspaceMainDeck(get().workspaceState!, sealed.pool)).toEqual([]);

    const opening = fifoView({ currentPack: [card("final")] });
    wasm.start_quick_draft.mockReturnValue({ owner: 7, view: opening });
    await get().startDraft("pool", "TST", "Test", 2);
    const last = fifoView({
      pool: [{ ...card("final"), cmc: 3 }], currentPack: [], promptGeneration: null, status: "Deckbuilding",
    });
    wasm.local_fifo_select.mockReturnValue(last);
    await expect(get().pickCard("final")).resolves.toEqual({ status: "acknowledged" });
    expect(get().phase).toBe("deckbuilding");
    expect(get().workspaceState?.placements.final).toMatchObject({ zone: "sideboard", column: 3 });
    expect(projectWorkspaceMainDeck(get().workspaceState!, last.pool)).toEqual([]);
  });

  it("persists a repaired displaced grant and retains the drafted copy during resume", async () => {
    const name = "The Prismatic Piper";
    const physical = { zone: "sideboard", row: 1, column: 3, order: 7 } as const;
    await restoreLegacyQuick({
      view: { ...view([card("drafted-piper", name)]), grantable_commander_fillers: [{ card_name: name, max_copies: 1 }] },
      workspace: {
        ...createDraftWorkspaceState(),
        placements: { "drafted-piper": physical, grant: { ...physical, order: 8 } },
        virtualBasics: [{ instanceId: "grant", name }],
      },
    });
    const restored = useDraftStore.getState().workspaceState!;
    expect(restored.placements["drafted-piper"]).toEqual(physical);
    expect(restored.placements).not.toHaveProperty("grant");
    expect(restored.virtualBasics).toEqual([]);
    await settleTimers();
    expect(persistence.persistQuickDraftSnapshot).toHaveBeenCalledWith(
      "legacy-draft", "session", expect.objectContaining({ workspace: restored }), expect.any(Object),
    );
    useDraftStore.getState().addBasicLand(name);
    const next = useDraftStore.getState().workspaceState!;
    expect(next.virtualBasics).toHaveLength(1);
    expect(next.virtualBasics[0]).toMatchObject({ name });
    expect(next.virtualBasics[0].instanceId).not.toBe("grant");
    expect(next.placements[next.virtualBasics[0].instanceId].zone).toBe("deck");
  });

  // R11 seam: the repair applied on restore is the ENGINE's answer, whatever
  // it names, and the repaired snapshot is persisted on the skip path.
  it("applies exactly the engine's repair on restore and persists it", async () => {
    wasm.resolve_workspace_policy.mockImplementation((json) => {
      const request = JSON.parse(json) as { virtual_copies: { instance_id: string }[] };
      return {
        addable: [],
        remaining_materialization: 1000 - request.virtual_copies.length + 1,
        virtual_deck_only_ids: [],
        remove_virtual_ids: ["custom"],
      };
    });
    const deck = { zone: "deck", row: 0, column: 0, order: 0 } as const;
    await restoreLegacyQuick({
      view: { ...view([card("drafted", "Wind Drake")]), addable_cards: ["Island", "Academy Ruins"] },
      workspace: {
        ...createDraftWorkspaceState(),
        placements: { drafted: deck, custom: { ...deck, order: 1 }, island: { ...deck, order: 2 } },
        virtualBasics: [{ instanceId: "custom", name: "Academy Ruins" }, { instanceId: "island", name: "Island" }],
      },
    });
    const request = JSON.parse(wasm.resolve_workspace_policy.mock.calls[0]![0]);
    expect(request).toEqual({
      addable_cards: ["Island", "Academy Ruins"],
      grantable_commander_fillers: [],
      virtual_copies: [
        { instance_id: "custom", name: "Academy Ruins", zone: "deck" },
        { instance_id: "island", name: "Island", zone: "deck" },
      ],
    });
    const restored = useDraftStore.getState().workspaceState!;
    expect(restored.virtualBasics).toEqual([{ instanceId: "island", name: "Island" }]);
    expect(restored.placements).not.toHaveProperty("custom");
    expect(restored.placements.drafted).toEqual(deck);
    await settleTimers();
    expect(persistence.persistQuickDraftSnapshot).toHaveBeenCalledWith(
      "legacy-draft", "session", expect.objectContaining({ workspace: restored }), expect.any(Object),
    );
  });

  // R9: at the exact cap, the displaced copy is repaired before capacity is
  // read, and the repair and the replacement install as one workspace.
  it("adds a grant replacement against the repaired workspace at the exact cap", async () => {
    const name = "The Prismatic Piper";
    const grantView = { ...view([card("drafted", name)]), grantable_commander_fillers: [{ card_name: name, max_copies: 2 }] };
    await restoreLegacyQuick({ view: grantView });
    const deck = { zone: "deck", row: 0, column: 0, order: 0 } as const;
    // An unreconciled workspace, as a store holding a legacy snapshot would.
    useDraftStore.setState({
      workspaceState: {
        ...createDraftWorkspaceState(),
        placements: {
          drafted: { zone: "sideboard", row: 0, column: 0, order: 0 },
          kept: deck,
          displaced: { zone: "sideboard", row: 0, column: 0, order: 1 },
        },
        virtualBasics: [{ instanceId: "kept", name }, { instanceId: "displaced", name }],
      },
    });
    const installs: unknown[] = [];
    const unsubscribe = useDraftStore.subscribe((state, previous) => {
      if (state.workspaceState !== previous.workspaceState) installs.push(state.workspaceState);
    });
    useDraftStore.getState().addBasicLand(name);
    unsubscribe();
    expect(installs).toHaveLength(1);
    const installed = useDraftStore.getState().workspaceState!;
    const ids = installed.virtualBasics.map(({ instanceId }) => instanceId);
    expect(ids).toHaveLength(2);
    expect(ids[0]).toBe("kept");
    expect(ids).not.toContain("displaced");
    expect(installed.placements).not.toHaveProperty("displaced");
    expect(installed.placements[ids[1]].zone).toBe("deck");
    expect(installed.placements.drafted.zone).toBe("sideboard");
    await settleTimers();
    expect(persistence.persistQuickDraftSnapshot).toHaveBeenLastCalledWith(
      "legacy-draft", "session", expect.objectContaining({ workspace: installed }), expect.any(Object),
    );
    // The cap is exact: a third copy is refused.
    useDraftStore.getState().addBasicLand(name);
    expect(useDraftStore.getState().workspaceState).toBe(installed);
  });

  // R4: a CustomOnly cube authorizes Island and Academy Ruins, not Plains.
  it.each(["Auto Lands", "Suggest Deck"] as const)(
    "installs only authorized suggested names in a CustomOnly cube (%s)",
    async (control) => {
      const cube = { ...view([card("spell", "Spell")]), draft_set_codes: ["custom-cube"], addable_cards: ["Island", "Academy Ruins"] };
      await restoreLegacyQuick({
        view: cube,
        workspace: {
          ...createDraftWorkspaceState(),
          placements: { spell: { zone: "deck", row: 0, column: 0, order: 0 }, ruins: { zone: "deck", row: 0, column: 0, order: 1 } },
          virtualBasics: [{ instanceId: "ruins", name: "Academy Ruins" }],
        },
      });
      // The land suggester resolves against the event's authority, so it names
      // only authorized sources; a full suggested deck's lands may include a
      // name the planner drops.
      const requested = control === "Auto Lands" ? { Island: 9 } : { Plains: 7, Island: 9 };
      if (control === "Auto Lands") {
        wasm.suggest_lands.mockReturnValue(requested);
        await useDraftStore.getState().autoSuggestLands();
      } else {
        wasm.suggest_deck.mockReturnValue({ main_deck: ["Spell"], lands: requested });
        await useDraftStore.getState().autoSuggestDeck();
      }
      const plan = JSON.parse(wasm.plan_workspace_suggestion.mock.lastCall![0]);
      expect(plan).toMatchObject({ mode: control === "Auto Lands" ? "AutoLands" : "FullDeck", requested });
      const installed = useDraftStore.getState().workspaceState!;
      const names = installed.virtualBasics.map(({ name }) => name);
      expect(names).not.toContain("Plains");
      expect(names.filter((name) => name === "Island")).toHaveLength(9);
      // Auto Lands keeps the custom addition; a full suggested deck replaces it.
      expect(names.includes("Academy Ruins")).toBe(control === "Auto Lands");
      await settleTimers();
      expect(persistence.persistQuickDraftSnapshot).toHaveBeenLastCalledWith(
        "legacy-draft", "session", expect.objectContaining({ workspace: installed }), expect.any(Object),
      );
    },
  );

  // Review F2: a land suggestion naming a basic the event authorizes in no
  // form has no replacement for that color, so the Deck keeps its lands.
  it("keeps the Deck's lands when Auto Lands cannot be honored", async () => {
    const cube = { ...view([card("spell", "Spell")]), draft_set_codes: ["custom-cube"], addable_cards: ["Snow-Covered Swamp"] };
    const workspace = {
      ...createDraftWorkspaceState(),
      placements: { spell: { zone: "deck", row: 0, column: 0, order: 0 }, swamp: { zone: "deck", row: 0, column: 0, order: 1 } },
      virtualBasics: [{ instanceId: "swamp", name: "Snow-Covered Swamp" }],
    } as ReturnType<typeof createDraftWorkspaceState>;
    await restoreLegacyQuick({ view: cube, workspace });
    const before = useDraftStore.getState().workspaceState;
    wasm.suggest_lands.mockReturnValue({ Plains: 8, "Snow-Covered Swamp": 9 });
    await useDraftStore.getState().autoSuggestLands();
    expect(useDraftStore.getState().workspaceState).toBe(before);
    expect(before!.virtualBasics).toEqual([{ instanceId: "swamp", name: "Snow-Covered Swamp" }]);
  });

  it("installs nothing when an unchanged suggestion plans no edit", async () => {
    await restoreLegacyQuick({
      view: { ...view([card("spell", "Spell")]), addable_cards: ["Island"] },
      workspace: {
        ...createDraftWorkspaceState(),
        placements: { spell: { zone: "deck", row: 0, column: 0, order: 0 }, isle: { zone: "deck", row: 0, column: 0, order: 1 } },
        virtualBasics: [{ instanceId: "isle", name: "Island" }],
      },
    });
    const before = useDraftStore.getState().workspaceState;
    wasm.suggest_lands.mockReturnValue({ Island: 1 });
    await useDraftStore.getState().autoSuggestLands();
    expect(useDraftStore.getState().workspaceState).toBe(before);
  });

  it("admits only exact addable basic names on a restored custom Cube workspace", async () => {
    await restoreLegacyQuick({ view: {
      ...view([card("drafted-wastes", "Wastes")]),
      draft_set_codes: ["custom-cube"], addable_cards: ["Plains"],
    } });
    const initial = useDraftStore.getState().workspaceState;
    const publish = vi.fn();
    const unsubscribe = useDraftStore.subscribe(publish);
    try {
      useDraftStore.getState().addBasicLand("Wastes");
      expect(publish).not.toHaveBeenCalled();
      expect(useDraftStore.getState().workspaceState).toBe(initial);
      useDraftStore.getState().addBasicLand("Plains");
      expect(publish).toHaveBeenCalledOnce();
      const admitted = useDraftStore.getState().workspaceState!;
      expect(admitted.virtualBasics.map(({ name }) => name)).toEqual(["Plains"]);
      expect(admitted.placements[admitted.virtualBasics[0].instanceId].zone).toBe("deck");
    } finally {
      unsubscribe();
    }
  });

  it("projects custom addables as spells for persistence and land suggestions", async () => {
    await restoreLegacyQuick({
      view: { ...view([card("spell", "Wind Drake")]), addable_cards: ["Plains", "Academy Ruins"] },
    });
    useDraftStore.getState().setWorkspacePlacement("spell", { zone: "deck", row: 0, column: 0, order: 0 });
    await settleTimers();
    vi.clearAllMocks();

    useDraftStore.getState().addBasicLand("Academy Ruins");
    useDraftStore.getState().addBasicLand("Plains");
    await settleTimers();

    expect(persistence.persistQuickDraftSnapshot).toHaveBeenCalledWith(
      expect.any(String),
      "session",
      expect.objectContaining({
        mainDeck: ["Wind Drake", "Academy Ruins"],
        landCounts: { Plains: 1 },
      }),
      expect.any(Object),
    );

    wasm.suggest_lands.mockReturnValue({});
    await useDraftStore.getState().autoSuggestLands();
    expect(wasm.suggest_lands).toHaveBeenCalledWith(
      JSON.stringify(["Wind Drake", "Academy Ruins"]),
    );

    wasm.submit_deck.mockReturnValue({ ...view(), status: "Pairing" });
    await useDraftStore.getState().submitDeck();
    expect(wasm.submit_deck).toHaveBeenCalledWith(
      JSON.stringify(["Wind Drake", "Academy Ruins"]), "[]", null, '["spell",null]',
    );
  });

  it("admits_once_and_uses_exact_terminal_notification_counts", async () => {
    await restoreLegacyQuick();
    await settleTimers();
    vi.clearAllMocks();
    const observations: Array<{ locked: boolean; pending: unknown; pool: string[] }> = [];
    const unsubscribe = useDraftStore.subscribe((state) => observations.push({
      locked: state.pickInteractionLocked,
      pending: state.pendingPickIntent,
      pool: state.view?.pool.map((entry) => entry.instance_id) ?? [],
    }));
    const result = deferred<DraftPlayerView>();
    wasm.submit_pick.mockReturnValue(result.promise);
    const pick = useDraftStore.getState().pickCard("picked", "sideboard");
    expect(observations).toHaveLength(1);
    expect(observations[0]).toMatchObject({ locked: true, pool: [] });
    await expect(useDraftStore.getState().pickCard("busy"))
      .resolves.toEqual({ status: "ignored", reason: "busy" });
    expect(observations).toHaveLength(1);

    result.resolve(view([card("picked")]));
    await expect(pick).resolves.toEqual({ status: "acknowledged" });
    unsubscribe();
    expect(observations).toHaveLength(2);
    expect(observations[1]).toMatchObject({ locked: false, pending: null, pool: ["picked"] });
    expect(vi.getTimerCount()).toBe(1);
  });

  it("unacknowledged_has_admission_and_cleanup_only", async () => {
    await restoreLegacyQuick({ view: view([card("existing")]) });
    await settleTimers();
    vi.clearAllMocks();
    const original = useDraftStore.getState();
    const observations: unknown[] = [];
    const unsubscribe = useDraftStore.subscribe((state) => observations.push(state));
    wasm.submit_pick.mockReturnValue(view([card("existing")]));

    await expect(useDraftStore.getState().pickCard("missing"))
      .resolves.toEqual({ status: "rejected", reason: "unacknowledged" });
    unsubscribe();

    expect(observations).toHaveLength(2);
    expect(useDraftStore.getState()).toMatchObject({
      view: original.view,
      workspaceState: original.workspaceState,
      selectedCard: original.selectedCard,
      pendingPickIntent: null,
      pickInteractionLocked: false,
    });
    expect(vi.getTimerCount()).toBe(0);
  });

  it("stale_pick_settles_without_cleanup_write_before_adapter_invocation", async () => {
    await restoreLegacyQuick();
    const suggestionResult = deferred<unknown>();
    wasm.suggest_deck.mockReturnValue(suggestionResult.promise);
    const suggestion = useDraftStore.getState().autoSuggestDeck();
    await Promise.resolve();
    const pick = useDraftStore.getState().pickCard("late");
    useDraftStore.getState().reset();
    const notificationsAfterReplacement: unknown[] = [];
    const unsubscribe = useDraftStore.subscribe((state) => notificationsAfterReplacement.push(state));
    suggestionResult.resolve({ main_deck: [], lands: {} });
    await suggestion;
    await expect(pick).resolves.toEqual({ status: "ignored", reason: "stale" });
    unsubscribe();
    expect(wasm.submit_pick).not.toHaveBeenCalled();
    expect(notificationsAfterReplacement).toHaveLength(0);
  });

  it("retries_after_live_rejections", async () => {
    await restoreLegacyQuick();
    wasm.submit_pick
      .mockImplementationOnce(() => { throw new Error("adapter failure"); })
      .mockReturnValueOnce(view([]))
      .mockReturnValueOnce(view([card("picked")]));
    await expect(useDraftStore.getState().pickCard("picked"))
      .resolves.toEqual({ status: "rejected", reason: "adapter" });
    await expect(useDraftStore.getState().pickCard("picked"))
      .resolves.toEqual({ status: "rejected", reason: "unacknowledged" });
    await expect(useDraftStore.getState().pickCard("picked"))
      .resolves.toEqual({ status: "acknowledged" });
    expect(wasm.submit_pick).toHaveBeenCalledTimes(3);
  });

  it("publishes_monotonic_generations_across_lifecycle_invocations", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response("database", { status: 200 })));
    wasm.start_quick_draft.mockReturnValue({ owner: 11, view: fifoView() });
    wasm.start_sealed_draft.mockReturnValue({ ...view(), kind: "Sealed", status: "Deckbuilding" });
    wasm.start_quick_cube_draft.mockReturnValue({ owner: 12, view: fifoView() });
    const generations: number[] = [];
    let previous = useDraftStore.getState().interactionGeneration;
    const unsubscribe = useDraftStore.subscribe((state) => {
      if (state.interactionGeneration !== previous) {
        previous = state.interactionGeneration;
        generations.push(previous);
      }
    });

    await useDraftStore.getState().startDraft("pool", "TST", "Test", 2);
    await useDraftStore.getState().startSealedDraft("pool", "TST", "Test", 2);
    await useDraftStore.getState().startCubeDraft("cube", "Cube", {
      pod_size: 8,
      pack_count: 3,
      cards_per_pack: 15,
      min_deck_size: 40,
      addable_cards: { policy: "StandardBasics", custom: [] },
    }, 2);
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValueOnce(null);
    await useDraftStore.getState().resumeDraft();
    await useDraftStore.getState().abandonDraft();
    await useDraftStore.getState().endRun();
    useDraftStore.getState().reset();
    wasm.start_quick_draft.mockImplementationOnce(() => { throw new Error("failed start"); });
    await expect(useDraftStore.getState().startDraft("pool", "TST", "Test", 2))
      .rejects.toThrow("failed start");
    unsubscribe();

    // One per lifecycle invocation, and one more for each started FIFO view's
    // prompt: the Quick and cube starts each install one.
    expect(generations).toHaveLength(10);
    expect(generations.every((generation, index) => (
      index === 0 || generation === generations[index - 1]! + 1
    ))).toBe(true);
  });

  it("applies an effect destination independently and excludes the effect card", async () => {
    await restoreLegacyQuick({ view: view([card("effect")]) });
    useDraftStore.getState().setWorkspacePlacement("effect", { zone: "deck", row: 0, column: 0, order: 0 });
    wasm.submit_pick_with_draft_effect.mockReturnValue(view([
      card("effect"), card("first"), card("second"),
    ]));

    await useDraftStore.getState().pickCardWithDraftEffect(
      "effect", ["first", "second"], "sideboard",
    );
    const placements = useDraftStore.getState().workspaceState!.placements;
    expect(placements.effect.zone).toBe("deck");
    expect(placements.first.zone).toBe("sideboard");
    expect(placements.second.zone).toBe("sideboard");
  });

  it("resolves contended pick families without disturbing the admitted intent", async () => {
    await restoreLegacyQuick();
    const result = deferred<DraftPlayerView>();
    wasm.submit_pick.mockReturnValue(result.promise);

    const first = useDraftStore.getState().pickCard("first");
    const pending = useDraftStore.getState().pendingPickIntent;
    await useDraftStore.getState().autoPickCard();
    await useDraftStore.getState().pickCard("second", "sideboard");
    expect(useDraftStore.getState().pendingPickIntent).toBe(pending);
    expect(wasm.submit_pick).toHaveBeenCalledOnce();
    expect(wasm.auto_pick).not.toHaveBeenCalled();

    result.resolve(view([card("first")]));
    await first;
  });

  it("projects workspace and compatibility fields in one subscriber-visible commit", async () => {
    await restoreLegacyQuick({ view: view([card("one", "Shared"), card("two", "Shared")]) });
    useDraftStore.getState().setWorkspacePlacement("one", { zone: "deck", row: 0, column: 0, order: 0 });
    useDraftStore.getState().setWorkspacePlacement("two", { zone: "deck", row: 0, column: 0, order: 1 });
    const observations: Array<{ zone?: string; deck: string[] }> = [];
    const unsubscribe = useDraftStore.subscribe((state) => {
      observations.push({
        zone: state.workspaceState?.placements.one.zone,
        deck: state.workspaceState
          ? projectWorkspaceMainDeck(state.workspaceState, state.view!.pool)
          : [],
      });
    });

    useDraftStore.getState().setWorkspacePlacement("one", {
      zone: "sideboard", row: 0, column: 0, order: 0,
    });
    unsubscribe();

    expect(observations).toHaveLength(1);
    expect(observations[0]).toEqual({ zone: "sideboard", deck: ["Shared"] });
    expect(wasm.submit_pick).not.toHaveBeenCalled();
  });

  it("keeps workspace null and exposes no legacy deck facade fields", () => {
    const state = useDraftStore.getState();
    expect(state).toMatchObject({
      workspaceState: null,
      pendingPickIntent: null,
    });
    expect("mainDeck" in state).toBe(false);
    expect("landCounts" in state).toBe(false);
    expect("addToDeck" in state).toBe(false);
    expect("removeFromDeck" in state).toBe(false);
    expect("setLandCount" in state).toBe(false);
  });

  it("bounds virtual materialization and interactive collision fallback", () => {
    const migrated = migrateLegacyWorkspace([], {
      mainDeck: [],
      landCounts: { Island: MAX_MATERIALIZED_VIRTUAL_BASICS + 20, Plains: 2 },
    });
    expect(migrated.virtualBasics).toHaveLength(MAX_MATERIALIZED_VIRTUAL_BASICS);

    vi.spyOn(crypto, "randomUUID")
      .mockReturnValue("00000000-0000-4000-8000-000000000000");
    const workspace = {
      ...createDraftWorkspaceState(),
      placements: {
        "workspace-basic:interactive:00000000-0000-4000-8000-000000000000": {
          zone: "deck" as const, row: 0, column: 0, order: 0,
        },
        "workspace-basic:interactive:fallback:0": {
          zone: "deck" as const, row: 0, column: 0, order: 1,
        },
      },
    };
    expect(makeInteractiveVirtualBasicInstanceId(workspace, []))
      .toBe("workspace-basic:interactive:fallback:1");
  });

  it("adds below the shared virtual basic ceiling but no-ops once the global total is reached", async () => {
    await restoreLegacyQuick();
    const names = ["Island", "Plains", "Mountain"];
    const belowCeiling = {
      ...useDraftStore.getState().workspaceState!,
      virtualBasics: Array.from(
        { length: MAX_MATERIALIZED_VIRTUAL_BASICS - 1 },
        (_, index) => ({ instanceId: `basic-${index}`, name: names[index % names.length] }),
      ),
    };
    useDraftStore.getState().setWorkspaceState(belowCeiling);
    await settleTimers();
    expect(useDraftStore.getState().workspaceState!.virtualBasics)
      .toHaveLength(MAX_MATERIALIZED_VIRTUAL_BASICS - 1);

    useDraftStore.getState().addBasicLand("Island");
    const atCeiling = useDraftStore.getState().workspaceState;
    expect(atCeiling!.virtualBasics).toHaveLength(MAX_MATERIALIZED_VIRTUAL_BASICS);

    useDraftStore.getState().addBasicLand("Plains");
    expect(useDraftStore.getState().workspaceState).toBe(atCeiling);
    expect(useDraftStore.getState().workspaceState!.virtualBasics)
      .toHaveLength(MAX_MATERIALIZED_VIRTUAL_BASICS);
  });

  it("cleans matching start failures and permits a successful retry", async () => {
    wasm.start_quick_draft.mockImplementationOnce(() => {
      throw new Error("initialize failed");
    });
    await expect(useDraftStore.getState().startDraft("pool", "TST", "Test", 2))
      .rejects.toThrow("initialize failed");
    expect(useDraftStore.getState()).toMatchObject({
      draftId: null, workspaceState: null, pendingPickIntent: null,
    });

    wasm.start_quick_draft.mockReturnValue({ owner: 11, view: fifoView({ pool: [card("retry")] }) });
    await useDraftStore.getState().startDraft("pool", "TST", "Test", 2);
    expect(useDraftStore.getState().workspaceState?.placements.retry.zone).toBe("sideboard");
  });

  it("clears a matching rejected pick without changing its workspace", async () => {
    await restoreLegacyQuick({ view: view([card("existing")]) });
    const workspace = useDraftStore.getState().workspaceState;
    wasm.submit_pick.mockImplementation(() => {
      throw new Error("pick rejected");
    });

    await expect(useDraftStore.getState().pickCard("picked", "sideboard"))
      .resolves.toEqual({ status: "rejected", reason: "adapter" });
    expect(useDraftStore.getState().pendingPickIntent).toBeNull();
    expect(useDraftStore.getState().workspaceState).toBe(workspace);
  });

  it.each(["success", "adapter rejection", "invalid acknowledgment"] as const)(
    "ignores stale pick %s after reset",
    async (settlement) => {
    await restoreLegacyQuick();
    const result = deferred<DraftPlayerView>();
    wasm.submit_pick.mockReturnValue(result.promise);
    const pick = useDraftStore.getState().pickCard("late");

    await Promise.resolve();
    await Promise.resolve();
    expect(wasm.submit_pick).toHaveBeenCalledOnce();
    useDraftStore.getState().reset();
    const observations: unknown[] = [];
    const unsubscribe = useDraftStore.subscribe((state) => observations.push(state));
    if (settlement === "adapter rejection") result.reject(new Error("late rejection"));
    else if (settlement === "invalid acknowledgment") result.resolve(view());
    else result.resolve(view([card("late")]));
    await expect(pick).resolves.toEqual({ status: "ignored", reason: "stale" });
    unsubscribe();
    expect(useDraftStore.getState()).toMatchObject({
      workspaceState: null, pendingPickIntent: null,
    });
    expect(observations).toHaveLength(0);
  });

  it("does not queue submit or launch behind an admitted pick", async () => {
    await restoreLegacyQuick();
    const result = deferred<DraftPlayerView>();
    wasm.submit_pick.mockReturnValue(result.promise);
    const pick = useDraftStore.getState().pickCard("first");

    await useDraftStore.getState().submitDeck();
    await useDraftStore.getState().launchMatch(vi.fn());
    expect(wasm.submit_deck).not.toHaveBeenCalled();
    expect(wasm.get_bot_deck).not.toHaveBeenCalled();

    result.resolve(view([card("first")]));
    await pick;
  });

  it.each([
    { durable: undefined, projected: [], expected: [], saves: 1 },
    { durable: undefined, projected: undefined, expected: undefined, saves: 0 },
    { durable: ["Original", "Original"], projected: ["Other"], expected: ["Original", "Original"], saves: 1 },
    { durable: [], projected: ["Other"], expected: [], saves: 1 },
    { durable: null, projected: ["Other"], expected: null, saves: 0 },
  ])("resumes legacy source metadata only from the host accessor: $durable / $projected", async ({ durable, projected, expected, saves }) => {
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
      id: "legacy", setCode: "custom-cube", setName: "Same label", difficulty: 2,
      kind: "Quick", phase: "playing",
    });
    persistence.loadQuickDraftSession.mockResolvedValue({
      sessionJson: "legacy session", mainDeck: [], landCounts: {},
      poolSortMode: "color", poolPanelOpen: true, workspace: null,
    });
    persistence.loadDraftRun.mockResolvedValueOnce({
      format: "run", results: [], playerDeck: ["Player"], opponentDeck: ["Opponent"],
      usedBotSeats: [1], booster_pack_pool: durable,
    });
    const imported = view([card("picked")]);
    wasm.import_draft_session.mockReturnValue(imported);
    wasm.booster_pack_pool_for_game.mockReturnValue(projected);
    const outcome = await useDraftStore.getState().resumeDraft();
    expect(wasm.import_draft_session).toHaveBeenCalledWith("legacy session", 2);
    if (Array.isArray(expected)) {
      expect(outcome).toEqual({ status: "resumed", draftId: "legacy" });
      expect(useDraftStore.getState().view).toEqual(imported);
      expect(useDraftStore.getState().runState?.booster_pack_pool).toEqual(expected);
    } else {
      expect(outcome).toEqual({ status: "unavailable", draftId: "legacy", reason: "This draft run is unavailable. End Run to draft again." });
      expect(useDraftStore.getState().runState).toBeNull();
    }
    expect(persistence.saveDraftRun).toHaveBeenCalledTimes(saves);
    if (saves) expect(persistence.saveDraftRun).toHaveBeenCalledWith("legacy", expect.objectContaining({ booster_pack_pool: expected, lastOpponentSeat: 1, draft_set_codes: [] }));
  });

  it.each([false, true])("durably upgrades a legacy staged launch from the engine view (next=%s)", async (next) => {
    const projected = view([card("spell")]);
    wasm.booster_pack_pool_for_game.mockReturnValue([]);
    await restoreLegacyQuick({ view: projected });
    const draftId = useDraftStore.getState().draftId!;
    const run: DraftRunState = {
      format: "run", results: [], playerDeck: ["spell"], opponentDeck: ["Opponent"], usedBotSeats: [1],
      activeMatch: { draftId, gameId: "staged-legacy", format: "run", resultCountAtLaunch: 0, botSeat: 1, opponentDeck: ["Opponent"] },
    };
    persistence.loadDraftRun.mockResolvedValueOnce(run);
    const navigate = vi.fn();
    if (next) await useDraftStore.getState().launchNextMatch(navigate);
    else await useDraftStore.getState().launchMatch(navigate);
    expect(navigate).toHaveBeenCalledOnce();
    expect(persistence.publishStagedDraftMatch).toHaveBeenCalledWith(expect.objectContaining({
      run: expect.objectContaining({ booster_pack_pool: [] }),
      payload: expect.objectContaining({ booster_pack_pool: [] }),
    }));
  });

  it.each([
    { pool: ["Cube A", "Cube A", "Undealt sentinel"] }, { pool: [] },
    { pool: undefined }, { pool: null },
  ])("retains the original cube source through initial publication, retry, and next match: $pool", async ({ pool }) => {
    const draftView = view([card("spell")]);
    draftView.seats = [{
      seat_index: 1,
      display_name: "Bot",
      is_bot: true,
      connected: true,
      has_submitted_deck: true,
      pick_status: "NotDrafting",
      active_pack_count: 0,
      drafted_card_count: 0,
      face_up_draft_cards: [],
    }];
    if (Array.isArray(pool)) {
      vi.stubGlobal("fetch", vi.fn(async () => new Response("database", { status: 200 })));
      await restoreLegacyQuick({ view: draftView, meta: { setCode: "custom-cube", setName: "Same label" } });
    } else {
      await restoreLegacyQuick({ view: draftView });
    }
    useDraftStore.getState().setWorkspacePlacement("spell", { zone: "deck", row: 0, column: 0, order: 0 });
    wasm.booster_pack_pool_for_game.mockReturnValue(pool);
    wasm.get_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
    const randomUuid = vi.spyOn(crypto, "randomUUID")
      .mockReturnValue("00000000-0000-4000-8000-000000000123");
    let stagedRun: unknown;
    persistence.loadDraftRun.mockResolvedValueOnce(null);
    persistence.publishInitialDraftMatch.mockImplementationOnce(async (input: { run: unknown }) => {
      stagedRun = input.run;
      // The publication reached the durable run write before metadata failed.
      persistence.loadDraftRun.mockResolvedValue(stagedRun);
      throw new Error("metadata failed");
    });
    const navigate = vi.fn();

    await expect(useDraftStore.getState().launchMatch(navigate)).rejects.toThrow("metadata failed");
    expect(stagedRun).toMatchObject({ booster_pack_pool: pool });
    expect(persistence.publishInitialDraftMatch).toHaveBeenCalledWith(expect.objectContaining({
      run: expect.objectContaining({ booster_pack_pool: pool }),
      payload: expect.objectContaining({ booster_pack_pool: pool }),
    }));
    expect(persistence.persistQuickDraftSnapshot).not.toHaveBeenCalled();
    // A later same-labelled cube must never replace an already bound source.
    if (pool !== undefined) wasm.booster_pack_pool_for_game.mockReturnValue(["Other cube"]);
    await useDraftStore.getState().launchMatch(navigate);

    expect(randomUuid).toHaveBeenCalledOnce();
    expect(wasm.get_bot_deck).toHaveBeenCalledOnce();
    // The session is now exported and saved alongside the run when the
    // retried match is published, so export_draft_session runs twice here.
    expect(wasm.export_draft_session).toHaveBeenCalledTimes(2);
    expect(persistence.publishStagedDraftMatch).toHaveBeenCalledOnce();
    expect(navigate).toHaveBeenCalledWith(expect.stringContaining("00000000-0000-4000-8000-000000000123"));
    expect(persistence.publishStagedDraftMatch).toHaveBeenLastCalledWith(expect.objectContaining({
      payload: expect.objectContaining({ booster_pack_pool: pool }),
    }));
    const completed = { ...(stagedRun as DraftRunState), activeMatch: undefined,
      results: [{ gameId: "finished", result: "win" as const }] };
    persistence.loadDraftRun.mockResolvedValueOnce(completed);
    await useDraftStore.getState().launchNextMatch(navigate);
    expect(navigate).toHaveBeenCalledTimes(2);
    expect(persistence.publishStagedDraftMatch).toHaveBeenLastCalledWith(expect.objectContaining({
      run: expect.objectContaining({ booster_pack_pool: pool }),
      payload: expect.objectContaining({ booster_pack_pool: pool }),
    }));
  });

  describe("draft deck autosave", () => {
    beforeEach(async () => {
      // Real timers for this block: fake-indexeddb schedules through setImmediate, which the
      // outer `beforeEach`'s vi.useFakeTimers() would otherwise stall, including inside the
      // saved-deck transaction the autosave runs under during the test body.
      vi.useRealTimers();
      installFifoWebLocks();
      await resetSavedDeckLibraryForTests();
      useAppNotificationStore.setState({ notification: null, expiresAt: 0 });
    });
    afterEach(() => {
      uninstallWebLocks();
      localStorage.clear();
    });

    it("saves a quick draft submission as the Quick Draft autosave", async () => {
      await restoreLegacyQuick({ view: view([card("bolt", "Bolt")]) });
      useDraftStore.getState().setWorkspacePlacement("bolt", { zone: "deck", row: 0, column: 0, order: 0 });
      wasm.submit_deck.mockReturnValue({ ...view([card("bolt", "Bolt")]), status: "Pairing" });

      await useDraftStore.getState().submitDeck();
      await awaitSavedDeckLibraryIdle();

      expect(loadSavedDeck("[Autosave] Quick Draft")?.main).toEqual([{ name: "Bolt", count: 1 }]);
      expect(loadSavedDeckFormat("[Autosave] Quick Draft")).toBe("Limited");
      expect(getDeckMeta("[Autosave] Quick Draft")?.autosaveSlot).toBe("Quick");
    });

    it("keeps a drafted sideboard card in the autosave when a virtual card of the same name is in the main deck", async () => {
      await restoreLegacyQuick({ view: view([card("bolt", "Bolt"), card("dplains", "Plains")]) });
      useDraftStore.getState().setWorkspacePlacement("bolt", { zone: "deck", row: 0, column: 0, order: 0 });
      useDraftStore.getState().setWorkspacePlacement("dplains", { zone: "sideboard", row: 0, column: 0, order: 0 });
      useDraftStore.getState().addBasicLand("Plains");
      wasm.submit_deck.mockReturnValue({
        ...view([card("bolt", "Bolt"), card("dplains", "Plains")]),
        status: "Pairing",
      });

      await useDraftStore.getState().submitDeck();
      await awaitSavedDeckLibraryIdle();

      expect(formatGate.evaluate).toHaveBeenCalledWith(expect.objectContaining({
        main_deck: ["Bolt", "Plains"], sideboard: [], commander: [],
      }));
      expect(wasm.submit_deck).toHaveBeenLastCalledWith(JSON.stringify(["Bolt", "Plains"]), "[]", null, '["bolt",null]');
      const saved = loadSavedDeck("[Autosave] Quick Draft");
      expect(saved?.main).toEqual(expect.arrayContaining([
        { name: "Bolt", count: 1 }, { name: "Plains", count: 1 },
      ]));
      expect(saved?.sideboard).toEqual([{ name: "Plains", count: 1 }]);
    });

    // Review F3, CR 100.4b: the saved sideboard is the registration's -- the
    // unused drafted copies -- so an addition staged in the Pool stays in the
    // workspace but is no card of the saved deck.
    it("saves the registration sideboard: an unused drafted copy, never a staged addition", async () => {
      const pool = [card("bolt", "Bolt"), card("spare", "Spare")];
      await restoreLegacyQuick({ view: { ...view(pool), addable_cards: ["Academy Ruins", "Plains"] } });
      useDraftStore.getState().setWorkspacePlacement("bolt", { zone: "deck", row: 0, column: 0, order: 0 });
      useDraftStore.getState().setWorkspacePlacement("spare", { zone: "sideboard", row: 0, column: 0, order: 0 });
      useDraftStore.getState().addBasicLand("Academy Ruins");
      const ruins = useDraftStore.getState().workspaceState!.virtualBasics.find(({ name }) => name === "Academy Ruins")!;
      useDraftStore.getState().setWorkspacePlacement(ruins.instanceId, { zone: "sideboard", row: 0, column: 0, order: 1 });
      wasm.submit_deck.mockReturnValue({ ...view(pool), addable_cards: ["Academy Ruins", "Plains"], status: "Pairing" });

      await useDraftStore.getState().submitDeck();
      await awaitSavedDeckLibraryIdle();

      const saved = loadSavedDeck("[Autosave] Quick Draft");
      expect(saved?.main).toEqual([{ name: "Bolt", count: 1 }]);
      expect(saved?.sideboard).toEqual([{ name: "Spare", count: 1 }]);
      // The staged addition is still the player's, in the Pool.
      const workspace = useDraftStore.getState().workspaceState!;
      expect(workspace.virtualBasics.map(({ name }) => name)).toContain("Academy Ruins");
      expect(workspace.placements[ruins.instanceId]?.zone).toBe("sideboard");
    });

    it("saves a solo sealed submission as the Sealed autosave", async () => {
      vi.stubGlobal("fetch", vi.fn(async () => new Response("database", { status: 200 })));
      const sealedView = { ...view([card("bolt", "Bolt")]), kind: "Sealed" as const, status: "Deckbuilding" as const };
      wasm.start_sealed_draft.mockReturnValue(sealedView);
      await useDraftStore.getState().startSealedDraft("pool", "TST", "Test", 2);
      useDraftStore.getState().setWorkspacePlacement("bolt", { zone: "deck", row: 0, column: 0, order: 0 });
      wasm.submit_deck.mockReturnValue({ ...sealedView, status: "Pairing" });

      await useDraftStore.getState().submitDeck();
      await awaitSavedDeckLibraryIdle();

      expect(getDeckMeta("[Autosave] Sealed")?.autosaveSlot).toBe("Sealed");
    });

    it("saves a solo cube submission as the Cube Draft autosave, not the Quick Draft one", async () => {
      vi.stubGlobal("fetch", vi.fn(async () => new Response("database", { status: 200 })));
      const cubeView = view([card("bolt", "Bolt")]);
      await restoreLegacyQuick({ view: cubeView, meta: { setCode: "custom-cube", setName: "Cube" } });
      useDraftStore.getState().setWorkspacePlacement("bolt", { zone: "deck", row: 0, column: 0, order: 0 });
      wasm.submit_deck.mockReturnValue({ ...cubeView, status: "Pairing" });

      await useDraftStore.getState().submitDeck();
      await awaitSavedDeckLibraryIdle();

      expect(getDeckMeta("[Autosave] Cube Draft")?.autosaveSlot).toBe("Cube");
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "[Autosave] Quick Draft")).toBeNull();
    });

    it("still resolves the submission when the autosave write throws", async () => {
      await restoreLegacyQuick({ view: view([card("bolt", "Bolt")]) });
      useDraftStore.getState().setWorkspacePlacement("bolt", { zone: "deck", row: 0, column: 0, order: 0 });
      wasm.submit_deck.mockReturnValue({ ...view([card("bolt", "Bolt")]), status: "Pairing" });
      // A stub object (rather than spying `Storage.prototype.setItem`) is used
      // deliberately.
      const backing = new Map<string, string>();
      for (let i = 0; i < localStorage.length; i++) {
        const key = localStorage.key(i)!;
        backing.set(key, localStorage.getItem(key)!);
      }
      let setItemCalls = 0;
      vi.stubGlobal("localStorage", {
        get length() { return backing.size; },
        key: (index: number) => [...backing.keys()][index] ?? null,
        getItem: (key: string) => backing.get(key) ?? null,
        removeItem: (key: string) => { backing.delete(key); },
        setItem: (key: string, value: string) => {
          setItemCalls += 1;
          if (key.startsWith(STORAGE_KEY_PREFIX)) {
            throw new DOMException("Quota exceeded", "QuotaExceededError");
          }
          backing.set(key, value);
        },
        clear: () => { backing.clear(); },
      });

      const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});

      await expect(useDraftStore.getState().submitDeck()).resolves.toBeUndefined();
      await awaitSavedDeckLibraryIdle();
      await vi.waitFor(() =>
        expect(warnSpy).toHaveBeenCalledWith("[draftDeckAutosave] autosave failed:", expect.anything()),
      );

      expect(useDraftStore.getState().phase).toBe("launching");
      expect(listSavedDeckNames()).toEqual([]);
      expect(setItemCalls).toBeGreaterThan(0);
      vi.unstubAllGlobals();
    });

    it("writes no autosave when the submission is rejected", async () => {
      await restoreLegacyQuick({ view: view([card("bolt", "Bolt")]) });
      wasm.submit_deck.mockImplementationOnce(() => { throw new Error("engine rejected submission"); });

      await expect(useDraftStore.getState().submitDeck()).rejects.toThrow("engine rejected submission");

      expect(listSavedDeckNames()).toEqual([]);
    });

    it("the submission resolves while the autosave waits for the library", async () => {
      await restoreLegacyQuick({ view: view([card("bolt", "Bolt")]) });
      useDraftStore.getState().setWorkspacePlacement("bolt", { zone: "deck", row: 0, column: 0, order: 0 });
      wasm.submit_deck.mockReturnValue({ ...view([card("bolt", "Bolt")]), status: "Pairing" });

      let releaseHolder!: () => void;
      const held = new Promise<void>((resolve) => {
        releaseHolder = resolve;
      });
      const holder = withSavedDeckLibrary(() => held);
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).held).toHaveLength(1);
      });

      let settled = false;
      void useDraftStore.getState().submitDeck().then(() => {
        settled = true;
      });
      await vi.waitFor(() => expect(settled).toBe(true));
      expect((await navigator.locks.query()).pending).toHaveLength(1);

      releaseHolder();
      await holder;
      await awaitSavedDeckLibraryIdle();
      expect(loadSavedDeck("[Autosave] Quick Draft")).not.toBeNull();
    });

    it("shows a busy toast when the autosave is skipped by a lock-wait timeout, and the submission still resolves", async () => {
      await restoreLegacyQuick({ view: view([card("bolt", "Bolt")]) });
      useDraftStore.getState().setWorkspacePlacement("bolt", { zone: "deck", row: 0, column: 0, order: 0 });
      wasm.submit_deck.mockReturnValue({ ...view([card("bolt", "Bolt")]), status: "Pairing" });

      let releaseHolder!: () => void;
      const held = new Promise<void>((resolve) => {
        releaseHolder = resolve;
      });
      const holder = withSavedDeckLibrary(() => held);
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).held).toHaveLength(1);
      });
      setSavedDeckTxnLockWaitForTests(50);

      await expect(useDraftStore.getState().submitDeck()).resolves.toBeUndefined();

      await vi.waitFor(() => {
        expect(useAppNotificationStore.getState().notification).toEqual({
          title: "Couldn't autosave your draft deck",
          description: "Another Phase tab is busy. Close other Phase tabs and try again.",
        });
      });

      setSavedDeckTxnLockWaitForTests(Number.POSITIVE_INFINITY);
      releaseHolder();
      await holder;
    });

    it("shows no toast when the autosave commits", async () => {
      await restoreLegacyQuick({ view: view([card("bolt", "Bolt")]) });
      useDraftStore.getState().setWorkspacePlacement("bolt", { zone: "deck", row: 0, column: 0, order: 0 });
      wasm.submit_deck.mockReturnValue({ ...view([card("bolt", "Bolt")]), status: "Pairing" });

      await useDraftStore.getState().submitDeck();
      await awaitSavedDeckLibraryIdle();

      expect(loadSavedDeck("[Autosave] Quick Draft")).not.toBeNull();
      expect(useAppNotificationStore.getState().notification).toBeNull();
    });
  });
  it("rejects an ante human deck before SubmitDeck while admitting its legal sibling", async () => {
    const pool = [card("ante", "Contract from Below"), card("legal", "Forest")];
    await restoreLegacyQuick({ view: view(pool) });
    useDraftStore.getState().setWorkspacePlacement("ante", { zone: "deck", row: 0, column: 0, order: 0 });
    useDraftStore.getState().setWorkspacePlacement("legal", { zone: "deck", row: 0, column: 0, order: 1 });
    const reason = "Can't be in a deck or sideboard unless the game is played for ante: Contract from Below";
    formatGate.evaluate.mockResolvedValueOnce({ compatible: false, reasons: [reason] });
    await expect(useDraftStore.getState().submitDeck()).rejects.toThrow(reason);
    expect(formatGate.evaluate).toHaveBeenCalledWith(expect.objectContaining({
      main_deck: ["Contract from Below", "Forest"], sideboard: [], commander: [],
      draft_set_codes: [], selected_format: "Limited", selected_match_type: "Bo1", player_count: 2,
    }));
    expect(wasm.submit_deck).not.toHaveBeenCalled();
    expect(useDraftStore.getState().phase).toBe("drafting");

    useDraftStore.getState().setWorkspacePlacement("ante", { zone: "sideboard", row: 0, column: 0, order: 0 });
    wasm.submit_deck.mockReturnValue({ ...view(pool), status: "Pairing" });
    await useDraftStore.getState().submitDeck();
    expect(formatGate.evaluate).toHaveBeenLastCalledWith(expect.objectContaining({ main_deck: ["Forest"] }));
    expect(wasm.submit_deck).toHaveBeenCalledOnce();
    expect(useDraftStore.getState().phase).toBe("launching");
  });

  it("fails closed on unavailable submission gates and invalidates an edited pending deck", async () => {
    await restoreLegacyQuick({ view: view([card("first", "Forest")]) });
    formatGate.evaluate.mockRejectedValueOnce(new Error("gate transport failed"));
    await expect(useDraftStore.getState().submitDeck()).rejects.toThrow("gate transport failed");
    expect(wasm.submit_deck).not.toHaveBeenCalled();

    const delayed = deferred<{ compatible: boolean; reasons: string[] }>();
    formatGate.evaluate.mockReturnValueOnce(delayed.promise);
    const submission = useDraftStore.getState().submitDeck();
    await vi.waitFor(() => expect(formatGate.evaluate).toHaveBeenCalledTimes(2));
    useDraftStore.setState({ workspaceState: { ...useDraftStore.getState().workspaceState! } });
    delayed.resolve({ compatible: true, reasons: [] });
    await expect(submission).rejects.toThrow("Stale draft deck submission");
    expect(wasm.submit_deck).not.toHaveBeenCalled();
  });

  it("preflights both exact Bo1 seats before initial publication and rejects an invalid opponent", async () => {
    await restoreLegacyQuick({ view: view([card("human", "Forest")]) });
    useDraftStore.setState({ phase: "launching" });
    useDraftStore.getState().setWorkspacePlacement("human", { zone: "deck", row: 0, column: 0, order: 0 });
    wasm.get_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
    persistence.loadDraftRun.mockResolvedValue(null);
    const navigate = vi.fn();
    await useDraftStore.getState().launchMatch(navigate);
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    const published = persistence.publishInitialDraftMatch.mock.calls[0][0] as {
      payload: { player: { main_deck: string[]; sideboard: string[]; commander: string[] }; opponent: { main_deck: string[]; sideboard: string[]; commander: string[] } };
      run: DraftRunState; meta: { runFormat: string };
    };
    expect(published.payload.player.main_deck).toEqual(["Forest"]);
    expect(published.payload.opponent.main_deck).toEqual(["Opponent"]);
    for (const deck of [published.payload.player, published.payload.opponent]) {
      expect(formatGate.evaluate).toHaveBeenCalledWith(expect.objectContaining({
        main_deck: deck.main_deck, sideboard: deck.sideboard, commander: deck.commander,
        selected_format: "Limited", selected_match_type: "Bo1", player_count: 2,
      }));
      expect(deck.sideboard).toEqual([]);
    }
    expect(published.run.format).toBe("run");
    expect(published.run.activeMatch?.format).toBe("run");
    expect(published.meta.runFormat).toBe("run");
    expect(navigate).toHaveBeenCalledWith(expect.stringContaining("match=bo1"));

    useDraftStore.getState().reset();
    await restoreLegacyQuick({ view: view([card("human", "Forest")]) });
    useDraftStore.setState({ phase: "launching" });
    wasm.get_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
    persistence.loadDraftRun.mockResolvedValue(null);
    persistence.publishInitialDraftMatch.mockClear();
    navigate.mockClear();
    formatGate.evaluate.mockClear();
    formatGate.evaluate.mockImplementation(async (request: unknown) => ({
      compatible: (request as { main_deck: string[] }).main_deck[0] !== "Opponent",
      reasons: (request as { main_deck: string[] }).main_deck[0] === "Opponent" ? ["opponent rejected"] : [],
    }));
    await expect(useDraftStore.getState().launchMatch(navigate)).rejects.toThrow("opponent rejected");
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    expect(persistence.publishInitialDraftMatch).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
    expect(useDraftStore.getState().phase).toBe("launching");
  });

  it("tries a second bot after an exact opponent refusal and publishes only that seat", async () => {
    await startLaunchWithBotSeats([1, 2]);
    vi.spyOn(Math, "random").mockReturnValue(0);
    vi.spyOn(crypto, "randomUUID").mockReturnValue("00000000-0000-4000-8000-000000000222");
    wasm.get_bot_deck.mockImplementation((seat: number) => ({
      main_deck: [seat === 1 ? "Rejected Bot" : "Legal Bot"], lands: { Forest: 39 },
    }));
    formatGate.evaluate.mockImplementation(async (request: unknown) => ({
      compatible: (request as { main_deck: string[] }).main_deck[0] !== "Rejected Bot",
      reasons: (request as { main_deck: string[] }).main_deck[0] === "Rejected Bot"
        ? ["opponent rejected"] : [],
    }));
    const navigate = vi.fn();
    await useDraftStore.getState().launchMatch(navigate);

    expect(wasm.get_bot_deck.mock.calls.map(([seat]) => seat)).toEqual([1, 2]);
    expect(formatGate.evaluate).toHaveBeenCalledTimes(3);
    expect(formatGate.evaluate).toHaveBeenNthCalledWith(1, expect.objectContaining({
      main_deck: ["Forest"], sideboard: [], selected_format: "Limited", selected_match_type: "Bo1",
    }));
    expect(formatGate.evaluate).toHaveBeenNthCalledWith(2, expect.objectContaining({
      main_deck: ["Rejected Bot", ...Array<string>(39).fill("Forest")], sideboard: [],
    }));
    expect(formatGate.evaluate).toHaveBeenNthCalledWith(3, expect.objectContaining({
      main_deck: ["Legal Bot", ...Array<string>(39).fill("Forest")], sideboard: [],
    }));
    expect(persistence.publishInitialDraftMatch).toHaveBeenCalledOnce();
    const published = persistence.publishInitialDraftMatch.mock.calls[0][0] as {
      run: DraftRunState; payload: { opponent: { main_deck: string[] } }; gameId: string;
    };
    expect(published.run.usedBotSeats).toEqual([2]);
    expect(published.run.activeMatch).toMatchObject({ botSeat: 2, gameId: published.gameId });
    expect(published.run.opponentDeck).toEqual(published.payload.opponent.main_deck);
    expect(published.payload.opponent.main_deck[0]).toBe("Legal Bot");
    expect(navigate).toHaveBeenCalledOnce();
  });

  it("keeps first-valid selection finite and leaves an all-invalid run unpublished", async () => {
    await startLaunchWithBotSeats([1, 2]);
    vi.spyOn(Math, "random").mockReturnValue(0);
    wasm.get_bot_deck.mockImplementation((seat: number) => ({ main_deck: [`Bot ${seat}`], lands: {} }));
    const navigate = vi.fn();
    await useDraftStore.getState().launchMatch(navigate);
    expect(wasm.get_bot_deck.mock.calls.map(([seat]) => seat)).toEqual([1]);
    expect(persistence.publishInitialDraftMatch).toHaveBeenCalledOnce();
    expect(navigate).toHaveBeenCalledOnce();

    useDraftStore.getState().reset();
    await startLaunchWithBotSeats([1, 2]);
    wasm.get_bot_deck.mockClear();
    persistence.publishInitialDraftMatch.mockClear();
    navigate.mockClear();
    formatGate.evaluate.mockClear();
    formatGate.evaluate.mockImplementation(async (request: unknown) => ({
      compatible: (request as { main_deck: string[] }).main_deck[0] === "Forest",
      reasons: (request as { main_deck: string[] }).main_deck[0] === "Forest" ? [] : ["opponent rejected"],
    }));
    await expect(useDraftStore.getState().launchMatch(navigate)).rejects.toThrow("opponent rejected");
    expect(wasm.get_bot_deck.mock.calls.map(([seat]) => seat)).toEqual([1, 2]);
    expect(formatGate.evaluate).toHaveBeenCalledTimes(3);
    expect(persistence.publishInitialDraftMatch).not.toHaveBeenCalled();
    expect(useDraftStore.getState().runState).toBeNull();
    expect(useDraftStore.getState().phase).toBe("launching");
    expect(navigate).not.toHaveBeenCalled();
  });

  it("tries the next bot after generation failure but aborts on gate transport or player refusal", async () => {
    await startLaunchWithBotSeats([]);
    vi.spyOn(Math, "random").mockReturnValue(0);
    wasm.get_bot_deck.mockImplementation((seat: number) => {
      if (seat === 1) throw new Error("card database unavailable");
      return { main_deck: ["Legal Bot"], lands: {} };
    });
    await useDraftStore.getState().launchMatch(vi.fn());
    expect(wasm.get_bot_deck.mock.calls.map(([seat]) => seat)).toEqual([1, 2]);
    expect(persistence.publishInitialDraftMatch).toHaveBeenCalledOnce();

    for (const failure of ["transport", "malformed", "player"] as const) {
      useDraftStore.getState().reset();
      await startLaunchWithBotSeats([1, 2]);
      wasm.get_bot_deck.mockReset();
      wasm.get_bot_deck.mockReturnValue({ main_deck: ["Legal Bot"], lands: {} });
      formatGate.evaluate.mockReset();
      formatGate.evaluate.mockImplementation(async (request: unknown) => {
        if (failure === "transport") throw new Error("gate transport failed");
        if (failure === "malformed") return {} as { compatible: boolean; reasons: string[] };
        return (request as { main_deck: string[] }).main_deck[0] === "Forest"
          ? { compatible: false, reasons: ["player rejected"] }
          : { compatible: true, reasons: [] };
      });
      persistence.publishInitialDraftMatch.mockClear();
      await expect(useDraftStore.getState().launchMatch(vi.fn())).rejects.toThrow(
        failure === "transport" ? "gate transport failed"
          : failure === "malformed" ? "Deck compatibility is unavailable right now — try again before submitting." : "player rejected",
      );
      expect(wasm.get_bot_deck).toHaveBeenCalledOnce();
      expect(persistence.publishInitialDraftMatch).not.toHaveBeenCalled();
    }
  });

  it("rematches a previously used legal seat after the unused seat fails", async () => {
    await startLaunchWithBotSeats([1, 2]);
    vi.spyOn(Math, "random").mockReturnValue(0);
    useDraftStore.getState().setRunFormat("run");
    const draftId = useDraftStore.getState().draftId!;
    const prior: DraftRunState = {
      format: "run", results: [{ gameId: "finished", result: "win" }],
      playerDeck: ["Forest"], opponentDeck: ["Old Bot"], usedBotSeats: [1],
    };
    useDraftStore.setState({ phase: "playing", runState: prior });
    persistence.loadDraftRun.mockResolvedValue(prior);
    wasm.get_bot_deck.mockImplementation((seat: number) => ({
      main_deck: [seat === 2 ? "Bad Bot" : "Returning Bot"], lands: {},
    }));
    formatGate.evaluate.mockImplementation(async (request: unknown) => ({
      compatible: (request as { main_deck: string[] }).main_deck[0] !== "Bad Bot",
      reasons: (request as { main_deck: string[] }).main_deck[0] === "Bad Bot" ? ["bad bot deck"] : [],
    }));
    const navigate = vi.fn();
    await useDraftStore.getState().launchNextMatch(navigate);
    expect(wasm.get_bot_deck.mock.calls.map(([seat]) => seat)).toEqual([2, 1]);
    expect(formatGate.evaluate).toHaveBeenCalledTimes(3);
    const published = (persistence.publishStagedDraftMatch.mock.calls as unknown as Array<[unknown]>)[0][0] as {
      run: DraftRunState; payload: { opponent: { main_deck: string[] } };
    };
    expect(published.run.activeMatch).toMatchObject({ draftId, botSeat: 1, resultCountAtLaunch: 1 });
    expect(published.run.usedBotSeats).toEqual([1]);
    expect(published.run.results).toEqual(prior.results);
    expect(published.payload.opponent.main_deck).toEqual(["Returning Bot"]);
    expect(navigate).toHaveBeenCalledOnce();
  });

  it("leaves a next-match run unchanged when every distinct bot seat is refused", async () => {
    await startLaunchWithBotSeats([1, 2, 2]);
    vi.spyOn(Math, "random").mockReturnValue(0);
    useDraftStore.getState().setRunFormat("run");
    const prior: DraftRunState = {
      format: "run", results: [{ gameId: "finished", result: "win" }],
      playerDeck: ["Forest"], opponentDeck: ["Old Bot"], usedBotSeats: [1],
    };
    useDraftStore.setState({ phase: "playing", runState: prior });
    persistence.loadDraftRun.mockResolvedValue(prior);
    wasm.get_bot_deck.mockImplementation((seat: number) => ({ main_deck: [`Bad Bot ${seat}`], lands: {} }));
    formatGate.evaluate.mockImplementation(async (request: unknown) => ({
      compatible: (request as { main_deck: string[] }).main_deck[0] === "Forest",
      reasons: (request as { main_deck: string[] }).main_deck[0] === "Forest" ? [] : ["no legal bot deck"],
    }));
    const navigate = vi.fn();
    await expect(useDraftStore.getState().launchNextMatch(navigate)).rejects.toThrow("no legal bot deck");
    expect(wasm.get_bot_deck.mock.calls.map(([seat]) => seat)).toEqual([2, 1]);
    expect(formatGate.evaluate).toHaveBeenCalledTimes(3);
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    expect(useDraftStore.getState().runState).toBe(prior);
    expect(useDraftStore.getState().runState?.usedBotSeats).toEqual([1]);
    expect(useDraftStore.getState().runState?.results).toEqual(prior.results);
    expect(navigate).not.toHaveBeenCalled();
  });

  it("keeps Bo3 unpublished on the player's exact sideboard refusal even with another bot", async () => {
    await startLaunchWithBotSeats([1, 2]);
    useDraftStore.setState((state) => ({
      view: { ...state.view!, match_config: { match_type: "Bo3" } },
    }));
    useDraftStore.getState().setRunFormat("bo3");
    vi.spyOn(Math, "random").mockReturnValue(0);
    wasm.get_bot_deck.mockReturnValue({ main_deck: ["Legal Bot"], lands: {} });
    formatGate.evaluate.mockResolvedValue({ compatible: false, reasons: ["BO3 requires a sideboard"] });
    await expect(useDraftStore.getState().launchMatch(vi.fn())).rejects.toThrow("BO3 requires a sideboard");
    expect(wasm.get_bot_deck).toHaveBeenCalledOnce();
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    for (const [request] of formatGate.evaluate.mock.calls) {
      expect(request).toMatchObject({ selected_format: "Limited", selected_match_type: "Bo3", sideboard: [] });
    }
    expect(persistence.publishInitialDraftMatch).not.toHaveBeenCalled();
    expect(useDraftStore.getState().runFormat).toBe("bo3");
  });

  it("keeps a selected Bo3 first match unpublished and saves the choice before immediate resume", async () => {
    const pool = [card("human", "Forest")];
    await restoreLegacyQuick({ view: { ...view(pool), match_config: { match_type: "Bo3" } } });
    useDraftStore.setState({ phase: "launching" });
    wasm.get_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
    persistence.loadDraftRun.mockResolvedValue(null);
    useDraftStore.getState().setRunFormat("bo3");
    formatGate.evaluate.mockImplementation(async (request: unknown) => ({
      compatible: (request as { selected_match_type: string }).selected_match_type !== "Bo3",
      reasons: (request as { selected_match_type: string }).selected_match_type === "Bo3"
        ? ["BO3 requires a sideboard"] : [],
    }));
    const navigate = vi.fn();
    await expect(useDraftStore.getState().launchMatch(navigate)).rejects.toThrow("BO3 requires a sideboard");
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    for (const [request] of formatGate.evaluate.mock.calls) {
      expect(request).toMatchObject({ selected_format: "Limited", selected_match_type: "Bo3", sideboard: [] });
    }
    expect(persistence.publishInitialDraftMatch).not.toHaveBeenCalled();
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
    expect(useDraftStore.getState().runFormat).toBe("bo3");
    expect(vi.getTimerCount()).toBe(0);
    expect(persistence.persistQuickDraftSnapshot).toHaveBeenCalledOnce();
    const snapshot = persistence.persistQuickDraftSnapshot.mock.calls[0];
    expect(snapshot[3].runFormat).toBe("bo3");
    expect(snapshot[2]).toMatchObject({ workspace: useDraftStore.getState().workspaceState });

    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue(snapshot[3]);
    persistence.loadQuickDraftSession.mockResolvedValue({
      sessionJson: snapshot[1], mainDeck: ["Forest"], landCounts: {}, poolSortMode: "color",
      poolPanelOpen: true, workspace: (snapshot[2] as { workspace: unknown }).workspace,
    });
    wasm.import_draft_session.mockReturnValue({ ...view(pool), status: "Pairing", match_config: { match_type: "Bo3" } });
    await useDraftStore.getState().resumeDraft();
    expect(useDraftStore.getState().phase).toBe("launching");
    expect(useDraftStore.getState().runFormat).toBe("bo3");
  });

  it("saves an immediate Bo3 choice when initial publication fails before the durable run write", async () => {
    const pool = [card("human", "Forest")];
    await restoreLegacyQuick({ view: { ...view(pool), match_config: { match_type: "Bo3" } } });
    useDraftStore.setState({ phase: "launching" });
    wasm.get_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
    persistence.loadDraftRun.mockResolvedValue(null);
    useDraftStore.getState().setRunFormat("bo3");
    persistence.publishInitialDraftMatch.mockRejectedValueOnce(new Error("session write failed"));
    const snapshotWrite = deferred<void>();
    persistence.persistQuickDraftSnapshot.mockReturnValueOnce(snapshotWrite.promise);
    const navigate = vi.fn();
    let settled = false;
    const launch = useDraftStore.getState().launchMatch(navigate).finally(() => { settled = true; });

    await vi.waitFor(() => expect(persistence.persistQuickDraftSnapshot).toHaveBeenCalledOnce());
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    expect(persistence.publishInitialDraftMatch).toHaveBeenCalledOnce();
    expect(persistence.loadDraftRun).toHaveBeenCalledTimes(2);
    expect(settled).toBe(false);
    expect(vi.getTimerCount()).toBe(0);
    const snapshot = persistence.persistQuickDraftSnapshot.mock.calls[0];
    expect(snapshot[2]).toMatchObject({ phase: "launching", workspace: useDraftStore.getState().workspaceState });
    expect(snapshot[3]).toMatchObject({ phase: "launching", runFormat: "bo3" });
    snapshotWrite.resolve();
    await expect(launch).rejects.toThrow("session write failed");
    expect(navigate).not.toHaveBeenCalled();
    expect(useDraftStore.getState().phase).toBe("launching");
    expect(useDraftStore.getState().runState).toBeNull();

    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue(snapshot[3]);
    persistence.loadQuickDraftSession.mockResolvedValue({
      sessionJson: snapshot[1], mainDeck: ["Forest"], landCounts: {}, poolSortMode: "color",
      poolPanelOpen: true, workspace: (snapshot[2] as { workspace: unknown }).workspace,
    });
    wasm.import_draft_session.mockReturnValue({ ...view(pool), status: "Pairing", match_config: { match_type: "Bo3" } });
    await useDraftStore.getState().resumeDraft();
    expect(useDraftStore.getState().phase).toBe("launching");
    expect(useDraftStore.getState().runFormat).toBe("bo3");
    expect(useDraftStore.getState().runState).toBeNull();
  });

  it("publishes an immediate nondefault Sealed Full Run choice and reloads it from the durable run", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response("database", { status: 200 })));
    const sealedView = { ...view([card("human", "Forest")]), kind: "Sealed" as const, status: "Deckbuilding" as const };
    wasm.start_sealed_draft.mockReturnValue(sealedView);
    await useDraftStore.getState().startSealedDraft("pool", "TST", "Test", 2);
    useDraftStore.getState().completeSealedOpening();
    useDraftStore.getState().setWorkspacePlacement("human", { zone: "deck", row: 0, column: 0, order: 0 });
    wasm.submit_deck.mockReturnValue({ ...sealedView, status: "Pairing" });
    await useDraftStore.getState().submitDeck();
    expect(useDraftStore.getState().runFormat).toBe("single");
    wasm.get_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
    persistence.loadDraftRun.mockResolvedValue(null);
    formatGate.evaluate.mockClear();
    useDraftStore.getState().setRunFormat("run");
    const navigate = vi.fn();
    await useDraftStore.getState().launchMatch(navigate);
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    for (const [request] of formatGate.evaluate.mock.calls) {
      expect(request).toMatchObject({ selected_format: "Limited", selected_match_type: "Bo1", sideboard: [] });
    }
    expect(persistence.persistQuickDraftSnapshot).not.toHaveBeenCalled();
    expect(persistence.publishInitialDraftMatch).toHaveBeenCalledOnce();
    const published = persistence.publishInitialDraftMatch.mock.calls[0][0] as unknown as {
      run: DraftRunState; meta: ActiveQuickDraftMeta; sessionJson: string;
      snapshot: { mainDeck: string[]; landCounts: Record<string, number>; poolSortMode: string;
        poolPanelOpen: boolean; workspace: unknown };
    };
    expect(published.run.format).toBe("run");
    expect(published.run.activeMatch?.format).toBe("run");
    expect(published.meta.runFormat).toBe("run");
    expect(navigate).toHaveBeenCalledWith(expect.stringContaining("match=bo1"));

    useDraftStore.getState().reset();
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue(published.meta);
    persistence.loadQuickDraftSession.mockResolvedValue({ sessionJson: published.sessionJson, ...published.snapshot });
    persistence.loadDraftRun.mockResolvedValue(published.run);
    wasm.import_draft_session.mockReturnValue({ ...sealedView, status: "Pairing" });
    await useDraftStore.getState().resumeDraft();
    expect(useDraftStore.getState().runFormat).toBe("run");
    expect(useDraftStore.getState().runState?.format).toBe("run");
  });

  it("freezes the first-match choice across a pending gate and permits a new choice after rejection", async () => {
    await restoreLegacyQuick({ view: { ...view([card("human", "Forest")]), match_config: { match_type: "Bo3" } } });
    useDraftStore.setState({ phase: "launching" });
    wasm.get_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
    persistence.loadDraftRun.mockResolvedValue(null);
    const pending = deferred<{ compatible: boolean; reasons: string[] }>();
    formatGate.evaluate.mockReturnValueOnce(pending.promise);
    const navigate = vi.fn();
    const launch = useDraftStore.getState().launchMatch(navigate);
    await vi.waitFor(() => expect(formatGate.evaluate).toHaveBeenCalledTimes(2));
    const timerCount = vi.getTimerCount();
    useDraftStore.getState().setRunFormat("bo3");
    expect(useDraftStore.getState().runFormat).toBe("run");
    expect(vi.getTimerCount()).toBe(timerCount);
    expect(persistence.publishInitialDraftMatch).not.toHaveBeenCalled();
    pending.resolve({ compatible: true, reasons: [] });
    await launch;
    expect(formatGate.evaluate.mock.calls.map(([request]) => (request as { selected_match_type: string }).selected_match_type)).toEqual(["Bo1", "Bo1"]);
    expect(persistence.publishInitialDraftMatch).toHaveBeenCalledOnce();
    const published = persistence.publishInitialDraftMatch.mock.calls[0][0] as unknown as {
      run: DraftRunState; meta: { runFormat: string };
    };
    expect(published.run.format).toBe("run");
    expect(published.run.activeMatch?.format).toBe("run");
    expect(published.meta.runFormat).toBe("run");
    expect(navigate).toHaveBeenCalledWith(expect.stringContaining("match=bo1"));

    useDraftStore.setState({ phase: "launching", runState: null });
    persistence.loadDraftRun.mockResolvedValue(null);
    formatGate.evaluate.mockImplementation(async (request: unknown) => ({
      compatible: (request as { selected_match_type: string }).selected_match_type !== "Bo3",
      reasons: (request as { selected_match_type: string }).selected_match_type === "Bo3" ? ["BO3 requires a sideboard"] : [],
    }));
    useDraftStore.getState().setRunFormat("bo3");
    expect(useDraftStore.getState().runFormat).toBe("bo3");
    await expect(useDraftStore.getState().launchMatch(navigate)).rejects.toThrow("BO3 requires a sideboard");
    expect(formatGate.evaluate).toHaveBeenLastCalledWith(expect.objectContaining({ selected_match_type: "Bo3", sideboard: [] }));
    expect(persistence.publishInitialDraftMatch).toHaveBeenCalledOnce();
  });

  it.each(["staged-retry", "next-match"] as const)("freezes %s through both exact Bo1 seat gates", async (branch) => {
    await restoreLegacyQuick({ view: { ...view([card("human", "Forest")]), match_config: { match_type: "Bo3" } } });
    const draftId = useDraftStore.getState().draftId!;
    const staged: DraftRunState = {
      format: "run", results: [], playerDeck: ["Forest"], opponentDeck: ["Opponent"], usedBotSeats: [1],
      activeMatch: { draftId, gameId: "staged", format: "run", resultCountAtLaunch: 0, botSeat: 1, opponentDeck: ["Opponent"] },
    };
    if (branch === "staged-retry") useDraftStore.setState({ phase: "launching" });
    else {
      staged.results = [{ gameId: "finished", result: "win" }];
      staged.activeMatch = undefined;
      useDraftStore.setState({ phase: "playing", runState: staged });
      wasm.get_bot_deck.mockReturnValue({ main_deck: ["New Opponent"], lands: {} });
    }
    persistence.loadDraftRun.mockResolvedValue(staged);
    const pending = deferred<{ compatible: boolean; reasons: string[] }>();
    formatGate.evaluate.mockReturnValueOnce(pending.promise);
    const navigate = vi.fn();
    const launch = branch === "staged-retry"
      ? useDraftStore.getState().launchMatch(navigate)
      : useDraftStore.getState().launchNextMatch(navigate);
    await vi.waitFor(() => expect(formatGate.evaluate).toHaveBeenCalledTimes(2));
    if (branch === "next-match") {
      await useDraftStore.getState().launchNextMatch(navigate);
      expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    }
    useDraftStore.getState().setRunFormat("bo3");
    expect(useDraftStore.getState().runFormat).toBe("run");
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    pending.resolve({ compatible: true, reasons: [] });
    await launch;
    expect(formatGate.evaluate.mock.calls.map(([request]) => (request as { selected_match_type: string }).selected_match_type)).toEqual(["Bo1", "Bo1"]);
    const published = (persistence.publishStagedDraftMatch.mock.calls as unknown as Array<[unknown]>)[0][0] as {
      payload: { player: { main_deck: string[] }; opponent: { main_deck: string[] } };
      meta: { runFormat: string }; run?: DraftRunState;
    };
    expect(published.payload.player.main_deck).toEqual(["Forest"]);
    expect(published.payload.opponent.main_deck).toEqual(branch === "staged-retry" ? ["Opponent"] : ["New Opponent"]);
    expect(published.meta.runFormat).toBe("run");
    expect(published.run?.activeMatch?.format ?? staged.activeMatch?.format).toBe("run");
    expect(navigate).toHaveBeenCalledWith(expect.stringContaining("match=bo1"));
    expect(persistence.publishStagedDraftMatch).toHaveBeenCalledOnce();
  });

  it.each(["staged-retry", "next-match"] as const)("refuses empty-sideboard Bo3 %s before stage publication", async (branch) => {
    await restoreLegacyQuick({ view: { ...view([card("human", "Forest")]), match_config: { match_type: "Bo3" } } });
    const draftId = useDraftStore.getState().draftId!;
    const run: DraftRunState = {
      format: "bo3", results: [], playerDeck: ["Forest"], opponentDeck: ["Opponent"], usedBotSeats: [1],
      activeMatch: { draftId, gameId: "staged", format: "bo3", resultCountAtLaunch: 0, botSeat: 1, opponentDeck: ["Opponent"] },
    };
    useDraftStore.getState().setRunFormat("bo3");
    if (branch === "staged-retry") useDraftStore.setState({ phase: "launching" });
    else {
      run.results = [{ gameId: "finished", result: "draw" }];
      run.activeMatch = undefined;
      useDraftStore.setState({ phase: "playing", runState: run });
      wasm.get_bot_deck.mockReturnValue({ main_deck: ["New Opponent"], lands: {} });
    }
    persistence.loadDraftRun.mockResolvedValue(run);
    formatGate.evaluate.mockImplementation(async () => ({ compatible: false, reasons: ["BO3 requires a sideboard"] }));
    const navigate = vi.fn();
    const launch = branch === "staged-retry"
      ? useDraftStore.getState().launchMatch(navigate)
      : useDraftStore.getState().launchNextMatch(navigate);
    await expect(launch).rejects.toThrow("BO3 requires a sideboard");
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    for (const [request] of formatGate.evaluate.mock.calls) {
      expect(request).toMatchObject({ selected_format: "Limited", selected_match_type: "Bo3", sideboard: [] });
    }
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
    expect(useDraftStore.getState().runFormat).toBe("bo3");
  });

  it("rejects a non-action choice mutation after a positive gate without publishing", async () => {
    await restoreLegacyQuick({ view: { ...view([card("human", "Forest")]), match_config: { match_type: "Bo3" } } });
    useDraftStore.setState({ phase: "launching" });
    wasm.get_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
    persistence.loadDraftRun.mockResolvedValue(null);
    const pending = deferred<{ compatible: boolean; reasons: string[] }>();
    formatGate.evaluate.mockReturnValueOnce(pending.promise);
    const navigate = vi.fn();
    const launch = useDraftStore.getState().launchMatch(navigate);
    await vi.waitFor(() => expect(formatGate.evaluate).toHaveBeenCalledTimes(2));
    useDraftStore.setState({ runFormat: "bo3" });
    pending.resolve({ compatible: true, reasons: [] });
    await expect(launch).rejects.toThrow("Stale draft match launch");
    expect(persistence.publishInitialDraftMatch).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
    expect(useDraftStore.getState().runFormat).toBe("bo3");
  });

  it("saves the current workspace on first-launch rejection and reports a failed choice save", async () => {
    await restoreLegacyQuick({ view: view([card("human", "Forest")]) });
    useDraftStore.setState({ phase: "launching" });
    wasm.get_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
    persistence.loadDraftRun.mockResolvedValue(null);
    const pending = deferred<{ compatible: boolean; reasons: string[] }>();
    formatGate.evaluate.mockReturnValueOnce(pending.promise);
    const launch = useDraftStore.getState().launchMatch(vi.fn());
    await vi.waitFor(() => expect(formatGate.evaluate).toHaveBeenCalledTimes(2));
    const currentWorkspace = { ...useDraftStore.getState().workspaceState! };
    useDraftStore.setState({ workspaceState: currentWorkspace });
    pending.resolve({ compatible: false, reasons: ["engine rejected"] });
    await expect(launch).rejects.toThrow("engine rejected");
    expect(persistence.persistQuickDraftSnapshot).toHaveBeenCalledOnce();
    expect(persistence.persistQuickDraftSnapshot).toHaveBeenCalledWith(
      expect.any(String), expect.any(String), expect.objectContaining({ workspace: currentWorkspace }), expect.any(Object),
    );

    persistence.persistQuickDraftSnapshot.mockClear();
    persistence.persistQuickDraftSnapshot.mockRejectedValueOnce(new Error("disk unavailable"));
    formatGate.evaluate.mockResolvedValueOnce({ compatible: false, reasons: ["engine rejected"] });
    await expect(useDraftStore.getState().launchMatch(vi.fn())).rejects.toThrow(
      "engine rejected\ndisk unavailable",
    );
    expect(persistence.publishInitialDraftMatch).not.toHaveBeenCalled();
  });

  it("does not write an abandoned first-launch failure snapshot after session replacement", async () => {
    await restoreLegacyQuick({ view: view([card("human", "Forest")]) });
    useDraftStore.setState({ phase: "launching" });
    wasm.get_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
    persistence.loadDraftRun.mockResolvedValue(null);
    const pending = deferred<{ compatible: boolean; reasons: string[] }>();
    formatGate.evaluate.mockReturnValueOnce(pending.promise);
    const launch = useDraftStore.getState().launchMatch(vi.fn());
    await vi.waitFor(() => expect(formatGate.evaluate).toHaveBeenCalledTimes(2));
    useDraftStore.getState().reset();
    pending.resolve({ compatible: false, reasons: ["engine rejected"] });
    await expect(launch).rejects.toThrow("Stale draft match launch");
    expect(persistence.persistQuickDraftSnapshot).not.toHaveBeenCalled();
    expect(persistence.publishInitialDraftMatch).not.toHaveBeenCalled();
  });

  it.each(["success", "failure"] as const)("coalesces a subscriber-reentrant End Run through %s", async (outcome) => {
    await restoreLegacyQuick({ view: view([card("human", "Forest")]) });
    useDraftStore.setState({ phase: "launching" });
    const before = useDraftStore.getState();
    const gate = deferred<void>();
    persistence.cleanupQuickDraftLifecycle.mockReturnValueOnce(gate.promise);
    let nested: Promise<void> | undefined;
    let callbacks = 0;
    const unsubscribe = useDraftStore.subscribe((state) => {
      if (state.interactionGeneration === before.interactionGeneration + 1 && !nested) {
        callbacks += 1;
        nested = useDraftStore.getState().endRun(before.draftId!);
      }
    });

    const outer = useDraftStore.getState().endRun(before.draftId!);
    const duplicate = useDraftStore.getState().endRun(before.draftId!);
    expect(callbacks).toBe(1);
    expect(nested).toBe(outer);
    expect(duplicate).toBe(outer);
    expect(useDraftStore.getState()).toMatchObject({
      draftId: before.draftId, phase: before.phase,
      runState: before.runState, workspaceState: before.workspaceState,
      interactionGeneration: before.interactionGeneration + 1,
    });
    await Promise.resolve();
    expect(persistence.cleanupQuickDraftLifecycle).toHaveBeenCalledExactlyOnceWith(before.draftId);
    let settled = false;
    void outer.then(() => { settled = true; }, () => { settled = true; });
    await Promise.resolve();
    expect(settled).toBe(false);
    unsubscribe();

    if (outcome === "failure") {
      const error = new Error("cleanup unavailable");
      gate.reject(error);
      await expect(outer).rejects.toBe(error);
      await expect(nested).rejects.toBe(error);
      expect(useDraftStore.getState()).toMatchObject({
        draftId: before.draftId, phase: before.phase,
        workspaceState: before.workspaceState,
        interactionGeneration: before.interactionGeneration + 1,
      });
      const retry = useDraftStore.getState().endRun(before.draftId!);
      await retry;
      expect(persistence.cleanupQuickDraftLifecycle).toHaveBeenCalledTimes(2);
      expect(useDraftStore.getState().interactionGeneration).toBe(before.interactionGeneration + 2);
      expect(useDraftStore.getState().draftId).toBeNull();
    } else {
      gate.resolve();
      await expect(outer).resolves.toBeUndefined();
      await expect(nested).resolves.toBeUndefined();
      expect(useDraftStore.getState().draftId).toBeNull();
      expect(useDraftStore.getState().interactionGeneration).toBe(before.interactionGeneration + 1);
      await restoreLegacyQuick();
      wasm.submit_pick.mockReturnValue(view([card("new")]));
      await expect(useDraftStore.getState().pickCard("new"))
        .resolves.toEqual({ status: "acknowledged" });
      expect(wasm.submit_pick).toHaveBeenCalledOnce();
    }
    expect(settled).toBe(true);
  });

  it.each(["success", "failure"] as const)("fences a pending format snapshot through cleanup %s", async (outcome) => {
    await restoreLegacyQuick({ view: view([card("human", "Forest")]) });
    useDraftStore.setState({ phase: "launching" });
    await settleTimers();
    persistence.persistQuickDraftSnapshot.mockClear();
    const id = useDraftStore.getState().draftId!;
    const gate = deferred<void>();
    persistence.cleanupQuickDraftLifecycle.mockReturnValueOnce(gate.promise);
    useDraftStore.getState().setRunFormat("bo3");
    expect(vi.getTimerCount()).toBeGreaterThan(0);
    const ending = useDraftStore.getState().endRun(id);
    useDraftStore.getState().setRunFormat("single");
    expect(useDraftStore.getState().runFormat).toBe("bo3");
    expect(vi.getTimerCount()).toBe(0);
    await settleTimers();
    expect(persistence.persistQuickDraftSnapshot).not.toHaveBeenCalled();
    if (outcome === "success") {
      gate.resolve();
      await expect(ending).resolves.toBeUndefined();
      await settleTimers();
      expect(persistence.persistQuickDraftSnapshot).not.toHaveBeenCalled();
      return;
    }
    const error = new Error("cleanup failed");
    gate.reject(error);
    await expect(ending).rejects.toBe(error);
    expect(persistence.persistQuickDraftSnapshot).not.toHaveBeenCalled();
    useDraftStore.getState().setRunFormat("run");
    expect(useDraftStore.getState().runFormat).toBe("run");
    expect(vi.getTimerCount()).toBeGreaterThan(0);
    await settleTimers();
    expect(persistence.persistQuickDraftSnapshot).toHaveBeenCalledWith(
      id, expect.any(String), expect.any(Object), expect.objectContaining({ runFormat: "run" }),
    );
  });

  it.each([false, true])("fences an engine-queued format export (end=%s)", async (end) => {
    await restoreLegacyQuick({ view: view([card("human", "Forest")]) });
    useDraftStore.setState({ phase: "launching" });
    await settleTimers();
    persistence.persistQuickDraftSnapshot.mockClear();
    const entered = deferred<void>();
    const release = deferred<void>();
    const holding = withDraftEngineOperation(async () => {
      entered.resolve();
      await release.promise;
    });
    await entered.promise;
    useDraftStore.getState().setRunFormat("bo3");
    await vi.advanceTimersByTimeAsync(500);
    const cleanup = deferred<void>();
    if (end) persistence.cleanupQuickDraftLifecycle.mockReturnValueOnce(cleanup.promise);
    const ending = end ? useDraftStore.getState().endRun() : null;
    release.resolve();
    await holding;
    await Promise.resolve();
    await Promise.resolve();
    if (end) {
      cleanup.resolve();
      await ending;
      expect(persistence.cleanupQuickDraftLifecycle).toHaveBeenCalledOnce();
      expect(persistence.persistQuickDraftSnapshot).not.toHaveBeenCalled();
    } else {
      await vi.waitFor(() => expect(persistence.persistQuickDraftSnapshot).toHaveBeenCalledOnce());
    }
  });

  it("blocks initial launch publication and a second launch during End Run", async () => {
    await restoreLegacyQuick({ view: view([card("human", "Forest")]) });
    useDraftStore.setState({ phase: "launching" });
    await settleTimers();
    persistence.persistQuickDraftSnapshot.mockClear();
    wasm.get_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
    const load = deferred<DraftRunState | null>();
    persistence.loadDraftRun.mockReturnValueOnce(load.promise).mockResolvedValue(null);
    const navigate = vi.fn();
    const launch = useDraftStore.getState().launchMatch(navigate);
    expect(persistence.loadDraftRun).toHaveBeenCalledOnce();
    const cleanup = deferred<void>();
    persistence.cleanupQuickDraftLifecycle.mockReturnValueOnce(cleanup.promise);
    const ending = useDraftStore.getState().endRun();
    await useDraftStore.getState().launchMatch(navigate);
    expect(persistence.loadDraftRun).toHaveBeenCalledOnce();
    load.resolve(null);
    await expect(launch).rejects.toThrow("Stale draft match launch");
    expect(persistence.publishInitialDraftMatch).not.toHaveBeenCalled();
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    expect(persistence.persistQuickDraftSnapshot).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
    cleanup.reject(new Error("retry"));
    await expect(ending).rejects.toThrow("retry");
    await useDraftStore.getState().launchMatch(navigate);
    expect(persistence.publishInitialDraftMatch).toHaveBeenCalledOnce();
    expect(navigate).toHaveBeenCalledOnce();
  });

  it.each([false, true])("blocks next-match publication during End Run (run-only=%s)", async (runOnly) => {
    let id: string;
    if (runOnly) {
      id = "resumed-run";
      persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
        id, setCode: "TST", difficulty: 2, kind: "Quick", phase: "playing",
      });
      persistence.loadQuickDraftSession.mockResolvedValue(null);
    } else {
      await restoreLegacyQuick({ view: view([card("human", "Forest")]) });
      id = useDraftStore.getState().draftId!;
    }
    const run: DraftRunState = {
      format: "run", results: [], playerDeck: ["Forest"], opponentDeck: ["Opponent"],
      usedBotSeats: [1], booster_pack_pool: [],
      activeMatch: { draftId: id, gameId: "staged", format: "run", resultCountAtLaunch: 0,
        botSeat: 1, opponentDeck: ["Opponent"] },
    };
    if (runOnly) {
      persistence.loadDraftRun.mockResolvedValue(run);
      expect(await useDraftStore.getState().resumeDraft()).toEqual({ status: "resumed", draftId: id });
      expect(useDraftStore.getState().workspaceState).toBeNull();
    } else {
      useDraftStore.setState({ phase: "playing", runState: run });
      await settleTimers();
    }
    const load = deferred<DraftRunState>();
    persistence.loadDraftRun.mockReturnValueOnce(load.promise).mockResolvedValue(run);
    const navigate = vi.fn();
    const launch = useDraftStore.getState().launchNextMatch(navigate);
    expect(persistence.loadDraftRun).toHaveBeenCalledWith(id);
    const cleanup = deferred<void>();
    persistence.cleanupQuickDraftLifecycle.mockReturnValueOnce(cleanup.promise);
    const ending = useDraftStore.getState().endRun(id);
    await useDraftStore.getState().launchNextMatch(navigate);
    expect(persistence.loadDraftRun).toHaveBeenCalledTimes(runOnly ? 2 : 1);
    load.resolve(run);
    await launch;
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
    cleanup.reject(new Error("retry"));
    await expect(ending).rejects.toThrow("retry");
    await useDraftStore.getState().launchNextMatch(navigate);
    expect(persistence.publishStagedDraftMatch).toHaveBeenCalledOnce();
    expect(navigate).toHaveBeenCalledOnce();
  });

  it.each(["success", "failure"] as const)("keeps a newer run and its launch after old cleanup %s", async (outcome) => {
    await restoreLegacyQuick({ view: view([card("A", "Forest")]), meta: { id: "legacy-draft-a" } });
    useDraftStore.setState({ phase: "launching" });
    const idA = useDraftStore.getState().draftId!;
    const cleanup = deferred<void>();
    persistence.cleanupQuickDraftLifecycle.mockReturnValueOnce(cleanup.promise);
    const endingA = useDraftStore.getState().endRun(idA);
    await Promise.resolve();
    expect(persistence.cleanupQuickDraftLifecycle).toHaveBeenCalledExactlyOnceWith(idA);
    useDraftStore.getState().reset();
    await restoreLegacyQuick({ view: view([card("B", "Forest")]), meta: { id: "legacy-draft-b" } });
    useDraftStore.setState({ phase: "launching" });
    const stateB = useDraftStore.getState();
    expect(stateB.draftId).not.toBe(idA);
    const loadB = deferred<DraftRunState | null>();
    persistence.loadDraftRun.mockReturnValueOnce(loadB.promise);
    wasm.get_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
    const navigate = vi.fn();
    const launchB = useDraftStore.getState().launchMatch(navigate);
    expect(persistence.loadDraftRun).toHaveBeenCalledOnce();
    await expect(useDraftStore.getState().endRun(stateB.draftId!))
      .rejects.toThrow("Another draft run is ending");
    expect(persistence.cleanupQuickDraftLifecycle).toHaveBeenCalledOnce();
    expect(useDraftStore.getState().interactionGeneration).toBe(stateB.interactionGeneration);
    if (outcome === "failure") {
      const error = new Error("A cleanup failed");
      cleanup.reject(error);
      await expect(endingA).rejects.toBe(error);
    } else {
      cleanup.resolve();
      await expect(endingA).resolves.toBeUndefined();
    }
    expect(useDraftStore.getState()).toMatchObject({
      draftId: stateB.draftId, phase: stateB.phase, runState: stateB.runState,
      workspaceState: stateB.workspaceState,
      interactionGeneration: stateB.interactionGeneration,
    });
    await useDraftStore.getState().launchMatch(navigate);
    expect(persistence.loadDraftRun).toHaveBeenCalledOnce();
    loadB.resolve(null);
    await launchB;
    expect(persistence.publishInitialDraftMatch).toHaveBeenCalledOnce();
    expect(navigate).toHaveBeenCalledOnce();
  });

  it.each(["seat", "codes"])("preserves retained %s authority after a rejected run-only gate and retry", async (assertion) => {
    const codes = ["opaque+token", "CaseToken", "opaque+token"];
    const run: DraftRunState = { format: "run", results: [{ gameId: "prior", result: "draw" }],
      playerDeck: ["Player"], opponentDeck: ["Bot 4"], usedBotSeats: [1, 4],
      lastOpponentSeat: 4, draft_set_codes: codes };
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({ id: "retained", setCode: "DISPLAY+ONLY",
      difficulty: 2, phase: "playing" });
    persistence.loadDraftRun.mockResolvedValue(run);
    persistence.loadQuickDraftSession.mockResolvedValue(null);
    expect((await useDraftStore.getState().resumeDraft()).status).toBe("resumed");
    formatGate.evaluate.mockResolvedValueOnce({ compatible: true, reasons: [] })
      .mockResolvedValueOnce({ compatible: false, reasons: ["opponent rejected"] });
    const navigate = vi.fn();
    await expect(useDraftStore.getState().launchNextMatch(navigate)).rejects.toThrow("opponent rejected");
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    expect(useDraftStore.getState().runState).toEqual(run);
    expect(navigate).not.toHaveBeenCalled();
    await useDraftStore.getState().launchNextMatch(navigate);
    expect(formatGate.evaluate).toHaveBeenCalledTimes(4);
    expect(persistence.publishStagedDraftMatch).toHaveBeenCalledOnce();
    expect(navigate).toHaveBeenCalledOnce();
    if (assertion === "seat") {
      expect(useDraftStore.getState().runState?.activeMatch).toMatchObject({ botSeat: 4, opponentDeck: ["Bot 4"] });
    } else {
      for (const [request] of formatGate.evaluate.mock.calls) expect(request).toMatchObject({ draft_set_codes: codes });
    }
  });

  it.each([4, 1])("retains the exact seat/deck pair and opaque tokens through launch, retry, result, and run-only recovery (seat=%s)", async (finalSeat) => {
    const codes = ["opaque+token", "CaseToken", "opaque+token"];
    await startLaunchWithBotSeats([1, 4]);
    const draftId = useDraftStore.getState().draftId!;
    useDraftStore.setState((state) => ({ selectedSet: "DISPLAY+ONLY",
      view: { ...state.view!, draft_set_codes: codes } }));
    wasm.submit_deck.mockReturnValue({ ...useDraftStore.getState().view!, status: "Pairing" });
    await useDraftStore.getState().submitDeck();
    expect(wasm.submit_deck).toHaveBeenCalledOnce();
    vi.spyOn(Math, "random").mockReturnValue(0);
    const opponentDeck = ["Walking Corpse"];
    const rowsFor = (seat: number) => [{
      section: "main_deck", name: "Walking Corpse", count: 1,
      printing: { set_code: "ISD", collector_number: "126", ...(seat === 1 ? { finish: { foil: "standard" } } : {}) },
    }];
    wasm.get_bot_deck.mockImplementation((seat) => ({ main_deck: opponentDeck, lands: {}, main_printings: rowsFor(seat) }));
    let durable: DraftRunState | null = null;
    persistence.loadDraftRun.mockImplementation(async () => durable);
    persistence.publishInitialDraftMatch.mockImplementationOnce(async (input) => {
      durable = input.run as DraftRunState;
      throw new Error("metadata failed");
    });
    persistence.publishStagedDraftMatch.mockImplementation(async (...args: unknown[]) => {
      const input = args[0] as { run?: DraftRunState };
      if (input.run) durable = input.run;
    });
    const meta: ActiveQuickDraftMeta = { id: draftId, setCode: "DISPLAY+ONLY", difficulty: 2,
      phase: "playing", pickCount: 0, updatedAt: Date.now() };
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue(meta);
    persistence.recordDraftMatchResult.mockImplementation(async (input) => {
      const { activeMatch: _stage, ...run } = durable!;
      durable = { ...run, results: [...run.results, { gameId: input.gameId, result: input.result }] };
      return { run: durable, meta: input.makeMeta(durable) };
    });
    const navigate = vi.fn();
    await expect(useDraftStore.getState().launchMatch(navigate)).rejects.toThrow("metadata failed");
    expect(durable).toMatchObject({ lastOpponentSeat: 1, draft_set_codes: codes,
      opponentMainPrintings: rowsFor(1), activeMatch: { botSeat: 1, opponentDeck, opponentMainPrintings: rowsFor(1) } });
    // Durable publication wins over both the display label and a newer view.
    useDraftStore.setState((state) => ({ view: { ...state.view!, draft_set_codes: ["OTHER"] } }));
    await useDraftStore.getState().launchMatch(navigate);
    expect(wasm.get_bot_deck).toHaveBeenCalledTimes(1);
    await useDraftStore.getState().recordMatchResult(useDraftStore.getState().runState!.activeMatch!.gameId, "draw");
    await useDraftStore.getState().launchNextMatch(navigate);
    expect(useDraftStore.getState().runState).toMatchObject({ usedBotSeats: [1, 4],
      lastOpponentSeat: 4, opponentDeck, opponentMainPrintings: rowsFor(4), activeMatch: { botSeat: 4, opponentMainPrintings: rowsFor(4) } });
    if (finalSeat === 1) {
      await useDraftStore.getState().recordMatchResult(useDraftStore.getState().runState!.activeMatch!.gameId, "draw");
      await useDraftStore.getState().launchNextMatch(navigate);
    }
    expect(useDraftStore.getState().runState).toMatchObject({ usedBotSeats: [1, 4],
      lastOpponentSeat: finalSeat, opponentDeck, opponentMainPrintings: rowsFor(finalSeat), draft_set_codes: codes });
    await useDraftStore.getState().recordMatchResult(useDraftStore.getState().runState!.activeMatch!.gameId, "draw");
    persistence.loadQuickDraftSession.mockResolvedValue(null);
    expect(await useDraftStore.getState().resumeDraft()).toEqual({ status: "resumed", draftId });
    expect(useDraftStore.getState().adapter).toBeNull();
    await useDraftStore.getState().launchNextMatch(navigate);
    const rounds = finalSeat === 1 ? 3 : 2;
    expect(wasm.get_bot_deck).toHaveBeenCalledTimes(rounds);
    expect(persistence.recordDraftMatchResult).toHaveBeenCalledTimes(rounds);
    expect(navigate).toHaveBeenCalledTimes(rounds + 1);
    expect(formatGate.evaluate).toHaveBeenCalledTimes(1 + 2 * (rounds + 2));
    for (const [request] of formatGate.evaluate.mock.calls) expect(request).toMatchObject({ draft_set_codes: codes });
    expect(useDraftStore.getState().runState).toMatchObject({ lastOpponentSeat: finalSeat,
      draft_set_codes: codes, opponentDeck, opponentMainPrintings: rowsFor(finalSeat),
      activeMatch: { botSeat: finalSeat, opponentDeck, opponentMainPrintings: rowsFor(finalSeat) } });
    const coherent = structuredClone(useDraftStore.getState().runState!);
    persistence.loadDraftRun.mockResolvedValue({
      ...coherent, activeMatch: { ...coherent.activeMatch!, opponentMainPrintings: rowsFor(finalSeat === 1 ? 4 : 1) },
    });
    await expect(useDraftStore.getState().launchNextMatch(navigate)).rejects.toThrow(i18n.t("draft:run.resumeUnavailable"));
    expect(navigate).toHaveBeenCalledTimes(rounds + 1);
  });

  it.each([undefined, [] as string[], ["Stored+Token"]])("latches only absent run codes from a restored view (%j)", async (stored) => {
    const codes = ["View+Token", "CaseToken", "View+Token"];
    const run: DraftRunState = { format: "run", results: [], playerDeck: ["Forest"],
      opponentDeck: ["Bot 4"], usedBotSeats: [1, 4], lastOpponentSeat: 4,
      ...(stored === undefined ? {} : { draft_set_codes: stored }) };
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({ id: "codes", setCode: "DISPLAY+ONLY",
      difficulty: 2, phase: "playing" });
    persistence.loadDraftRun.mockResolvedValue(run);
    persistence.loadQuickDraftSession.mockResolvedValue({ sessionJson: "session", mainDeck: ["Forest"],
      landCounts: {}, poolSortMode: "color", poolPanelOpen: true, workspace: null });
    wasm.import_draft_session.mockReturnValue({ ...view([card("human", "Forest")]), draft_set_codes: codes });
    wasm.booster_pack_pool_for_game.mockReturnValue(undefined);
    expect(await useDraftStore.getState().resumeDraft()).toEqual({ status: "resumed", draftId: "codes" });
    const expected = stored ?? codes;
    expect(useDraftStore.getState().runState?.draft_set_codes).toEqual(expected);
    if (stored === undefined) expect(persistence.saveDraftRun).toHaveBeenCalledWith("codes", expect.objectContaining({ draft_set_codes: codes }));
    else expect(persistence.saveDraftRun).not.toHaveBeenCalled();
    wasm.submit_deck.mockReturnValue({ ...useDraftStore.getState().view!, status: "Pairing" });
    await useDraftStore.getState().submitDeck();
    wasm.get_bot_deck.mockReturnValue({ main_deck: ["Bot 1"], lands: {} });
    const navigate = vi.fn();
    await useDraftStore.getState().launchNextMatch(navigate);
    expect(navigate).toHaveBeenCalledOnce();
    expect(formatGate.evaluate).toHaveBeenCalledTimes(3);
    for (const [request] of formatGate.evaluate.mock.calls) expect(request).toMatchObject({ draft_set_codes: expected });
  });

  it("replays a matching legacy active stage from multi-seat history without choosing a new opponent", async () => {
    const run: DraftRunState = { format: "run", results: [], playerDeck: ["Player"],
      opponentDeck: ["Bot 4"], usedBotSeats: [1, 4],
      activeMatch: { draftId: "legacy-active", gameId: "same-game", format: "run", resultCountAtLaunch: 0,
        botSeat: 4, opponentDeck: ["Bot 4"] } };
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({ id: "legacy-active", setCode: "DISPLAY+ONLY",
      difficulty: 2, phase: "playing" });
    persistence.loadDraftRun.mockResolvedValue(run);
    persistence.loadQuickDraftSession.mockResolvedValue(null);
    expect((await useDraftStore.getState().resumeDraft()).status).toBe("resumed");
    expect(persistence.saveDraftRun).not.toHaveBeenCalled();
    const navigate = vi.fn();
    await useDraftStore.getState().launchNextMatch(navigate);
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    expect(wasm.get_bot_deck).not.toHaveBeenCalled();
    expect(persistence.publishStagedDraftMatch).toHaveBeenCalledWith(expect.objectContaining({
      gameId: "same-game", run: expect.objectContaining({ lastOpponentSeat: 4, draft_set_codes: [] }) }));
    expect(navigate).toHaveBeenCalledWith(expect.stringContaining("same-game"));
  });

  it("keeps ambiguous legacy history readable but refuses a new run-only stage until an adapter selects a pair", async () => {
    const run: DraftRunState = { format: "run", results: [], playerDeck: ["Forest"],
      opponentDeck: ["Unknown Bot"], usedBotSeats: [1, 4] };
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({ id: "ambiguous", setCode: "DISPLAY+ONLY", difficulty: 2, phase: "playing" });
    persistence.loadDraftRun.mockResolvedValue(run);
    persistence.loadQuickDraftSession.mockResolvedValue(null);
    expect(await useDraftStore.getState().resumeDraft()).toEqual({ status: "resumed", draftId: "ambiguous" });
    const navigate = vi.fn();
    await expect(useDraftStore.getState().launchNextMatch(navigate)).rejects.toThrow("This draft run is unavailable. End Run to draft again.");
    expect(formatGate.evaluate).not.toHaveBeenCalled();
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    expect(persistence.saveDraftRun).not.toHaveBeenCalled();
    expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();
    expect(useDraftStore.getState().runState).toEqual(run);
    expect(navigate).not.toHaveBeenCalled();
    persistence.loadQuickDraftSession.mockResolvedValue({ sessionJson: "session", mainDeck: ["Forest"],
      landCounts: {}, poolSortMode: "color", poolPanelOpen: true, workspace: null });
    wasm.import_draft_session.mockReturnValue(view([card("human", "Forest")]));
    wasm.get_bot_deck.mockReturnValue({ main_deck: ["Selected Bot"], lands: {} });
    expect((await useDraftStore.getState().resumeDraft()).status).toBe("resumed");
    await useDraftStore.getState().launchNextMatch(navigate);
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    expect(persistence.publishStagedDraftMatch).toHaveBeenCalledOnce();
    expect(navigate).toHaveBeenCalledOnce();
    expect(useDraftStore.getState().runState).toMatchObject({ lastOpponentSeat: 1,
      opponentDeck: ["Selected Bot"], activeMatch: { botSeat: 1 } });
  });

  it.each([null, "TST", [7]])("rejects malformed persisted codes %j before gates and accepts stored empty authority", async (codes) => {
    const run: DraftRunState = { format: "run", results: [], playerDeck: ["Player"],
      opponentDeck: ["Bot 4"], usedBotSeats: [1, 4], lastOpponentSeat: 4 };
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({ id: "invalid-codes", setCode: "DISPLAY+ONLY", difficulty: 2, phase: "playing" });
    persistence.loadQuickDraftSession.mockResolvedValue(null);
    persistence.loadDraftRun.mockResolvedValue({ ...run, draft_set_codes: codes });
    expect((await useDraftStore.getState().resumeDraft()).status).toBe("unavailable");
    expect(formatGate.evaluate).not.toHaveBeenCalled();
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    persistence.loadDraftRun.mockResolvedValue({ ...run, draft_set_codes: [] });
    expect((await useDraftStore.getState().resumeDraft()).status).toBe("resumed");
    const navigate = vi.fn();
    persistence.loadDraftRun.mockResolvedValue({ ...run, draft_set_codes: codes });
    await expect(useDraftStore.getState().launchNextMatch(navigate)).rejects.toThrow("This draft run is unavailable. End Run to draft again.");
    expect(formatGate.evaluate).not.toHaveBeenCalled();
    expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
    persistence.loadDraftRun.mockResolvedValue({ ...run, draft_set_codes: [] });
    await useDraftStore.getState().launchNextMatch(navigate);
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    for (const [request] of formatGate.evaluate.mock.calls) expect(request).toMatchObject({ draft_set_codes: [] });
    expect(navigate).toHaveBeenCalledOnce();
  });

  describe("local FIFO session", () => {
    it("dispatches_a_fifo_pick_bound_to_its_prompt_at_explicit_time", async () => {
      await resumeFifo();
      wasm.local_fifo_select.mockReturnValue(fifoView({ pool: [card("pk-a")], promptGeneration: 4 }));

      await expect(useDraftStore.getState().pickCard("pk-a")).resolves.toEqual({ status: "acknowledged" });

      expect(wasm.local_fifo_select).toHaveBeenCalledExactlyOnceWith(7, expect.any(String), 1_700_000_000_000n);
      expect(localFifoSelection(0)).toEqual({
        prompt_id: { session_id: "local-0123456789abcdef", seat: 0, generation: 3 },
        picked_card_instance_ids: ["pk-a"],
        burned_card_instance_ids: [],
        effect_card_instance_ids: [],
      });
      expect(wasm.submit_pick).not.toHaveBeenCalled();
      expect(useDraftStore.getState().workspaceState!.placements["pk-a"].zone).toBe("sideboard");
    });

    it.each([
      { kind: "Quick" as const, picks: 1, added: ["auto-1"] },
      // CR 903.13b: Commander Draft's count, which no Quick session publishes;
      // it separates the published count from a literal one.
      { kind: "CommanderDraft" as const, picks: 2, added: ["auto-1", "auto-2"] },
    ])("acknowledges_a_fifo_auto_select_by_its_published_pick_count ($picks)", async ({ kind, picks, added }) => {
      const requirements = { picks, burns: 0 };
      await resumeFifo({ view: fifoView({ kind, requirements }) });
      const hints = { "auto-1": { column: 4 }, "auto-2": { column: 5 } };
      wasm.local_fifo_auto_select.mockReturnValue(fifoView({
        kind, requirements, pool: added.map((instanceId) => card(instanceId)), promptGeneration: 4,
      }));

      await expect(useDraftStore.getState().autoPickCard("sideboard", hints)).resolves.toEqual({ status: "acknowledged" });

      expect(wasm.local_fifo_auto_select).toHaveBeenCalledExactlyOnceWith(
        7,
        JSON.stringify({ session_id: "local-0123456789abcdef", seat: 0, generation: 3 }),
        1_700_000_000_000n,
      );
      expect(wasm.auto_pick).not.toHaveBeenCalled();
      const placements = useDraftStore.getState().workspaceState!.placements;
      for (const instanceId of added) {
        expect(placements[instanceId]).toMatchObject({
          zone: "sideboard",
          column: hints[instanceId as keyof typeof hints].column,
        });
      }
    });

    it("refuses_a_fifo_auto_select_that_adds_fewer_cards_than_its_published_count", async () => {
      const requirements = { picks: 2, burns: 0 };
      await resumeFifo({ view: fifoView({ kind: "CommanderDraft", requirements }) });
      const workspace = useDraftStore.getState().workspaceState;
      wasm.local_fifo_auto_select.mockReturnValue(fifoView({
        kind: "CommanderDraft", requirements, pool: [card("auto-1")], promptGeneration: 4,
      }));

      await expect(useDraftStore.getState().autoPickCard()).resolves.toEqual({
        status: "rejected", reason: "unacknowledged",
      });

      expect(wasm.local_fifo_auto_select).toHaveBeenCalledOnce();
      expect(useDraftStore.getState().workspaceState).toBe(workspace);
    });

    it("keeps_the_view_generation_and_workspace_when_the_engine_refuses_a_fifo_selection", async () => {
      await resumeFifo();
      const before = useDraftStore.getState();
      wasm.local_fifo_select.mockImplementationOnce(() => { throw new Error("stale prompt"); });

      await expect(before.pickCard("pk-a")).resolves.toEqual({ status: "rejected", reason: "adapter" });

      expect(wasm.local_fifo_select).toHaveBeenCalledOnce();
      const after = useDraftStore.getState();
      expect(after.view).toBe(before.view);
      expect(after.workspaceState).toBe(before.workspaceState);
      expect(after.interactionGeneration).toBe(before.interactionGeneration);
      await settleTimers();
      expect(wasm.export_local_fifo_session).not.toHaveBeenCalled();
    });

    it("refuses_fifo_selection_without_a_prompt", async () => {
      await expect(resumeFifo({ view: fifoView({ promptGeneration: null, currentPack: [] }) }))
        .resolves.toEqual({ status: "resumed", draftId: "fifo-draft" });
      const state = useDraftStore.getState();
      expect(state.runtime).toEqual({ kind: "local-fifo", owner: 7 });
      expect(draftViewPresentation(state.view!).isReadOnly).toBe(false);

      await expect(state.pickCard("pk-a")).resolves.toEqual(INVALID_REQUEST);
      await expect(state.autoPickCard()).resolves.toEqual(INVALID_REQUEST);

      expect(wasm.local_fifo_select).not.toHaveBeenCalled();
      expect(wasm.local_fifo_auto_select).not.toHaveBeenCalled();
    });

    it("blocks_selection_on_a_read_only_fifo_view", async () => {
      // The engine publishes neither a prompt nor effect options outside
      // Drafting; both are present here so neither refusal answers first.
      await resumeFifo({
        view: fifoView({
          status: "Review",
          promptGeneration: 5,
          pool: [cogworkLibrarian()],
          effects: { card_instance_ids: ["cogwork"], requirements: [{ picks: 2, burns: 0 }] },
        }),
      });
      const actions = useDraftStore.getState();

      await expect(actions.pickCard("pk-a")).resolves.toEqual(INVALID_REQUEST);
      await expect(actions.pickCardWithDraftEffect("cogwork", ["pk-a", "pk-b"])).resolves.toEqual(INVALID_REQUEST);
      await expect(actions.autoPickCard()).resolves.toEqual(INVALID_REQUEST);
      actions.selectCard("pk-a");

      expect(useDraftStore.getState().selectedCard).toBeNull();
      expect(wasm.local_fifo_select).not.toHaveBeenCalled();
      expect(wasm.local_fifo_auto_select).not.toHaveBeenCalled();

      useDraftStore.setState({ view: { ...useDraftStore.getState().view!, status: "Drafting" } });
      useDraftStore.getState().selectCard("pk-a");
      expect(useDraftStore.getState().selectedCard).toBe("pk-a");
      wasm.local_fifo_select.mockReturnValue(fifoView({
        pool: [cogworkLibrarian(), card("pk-a")], promptGeneration: 6,
      }));
      await expect(useDraftStore.getState().pickCard("pk-a")).resolves.toEqual({ status: "acknowledged" });
      expect(localFifoSelection(0)).toMatchObject({ prompt_id: { generation: 5 } });
    });

    it("takes_no_barrier_llm_round_on_a_fifo_session", async () => {
      useLlmStore.setState({ draftEnabled: true });
      await restoreLegacyQuick();
      wasm.submit_pick.mockReturnValue(view([card("legacy-pick")]));
      await expect(useDraftStore.getState().pickCard("legacy-pick")).resolves.toEqual({ status: "acknowledged" });
      expect(loadProviderCatalog).toHaveBeenCalledOnce();
      wasm.submit_pick.mockClear();

      await resumeFifo({ view: fifoView({ currentPack: [card("pk-a"), card("pk-b"), card("pk-c")] }) });
      // The catalog offers no usable profile, so the bot seats stay the engine's.
      expect(wasm.local_fifo_set_llm_drafting).toHaveBeenCalledExactlyOnceWith(
        7, JSON.stringify("EngineBots"), 1_700_000_000_000n,
      );
      wasm.local_fifo_select.mockReturnValue(fifoView({ pool: [card("pk-a")], promptGeneration: 4 }));
      await expect(useDraftStore.getState().pickCard("pk-a")).resolves.toEqual({ status: "acknowledged" });

      expect(wasm.local_fifo_select).toHaveBeenCalledOnce();
      expect(wasm.submit_pick).not.toHaveBeenCalled();
      expect(useDraftStore.getState().awaitingDrafters).toBe(false);
    });

    it("uses_the_owner_of_the_latest_import", async () => {
      await resumeFifo({ owner: 7 });
      await resumeFifo({ owner: 8 });
      wasm.local_fifo_select.mockReturnValue(fifoView({ pool: [card("pk-a")], promptGeneration: 4 }));

      await expect(useDraftStore.getState().pickCard("pk-a")).resolves.toEqual({ status: "acknowledged" });

      expect(wasm.local_fifo_select).toHaveBeenCalledOnce();
      expect(wasm.local_fifo_select.mock.calls[0]![0]).toBe(8);
    });

    it("binds_each_selection_to_the_prompt_it_was_composed_on", async () => {
      await resumeFifo();
      wasm.local_fifo_select.mockReturnValueOnce(fifoView({
        pool: [card("pk-a")], promptGeneration: 4, currentPack: [card("pk-b"), card("pk-c")],
      }));
      wasm.local_fifo_select.mockReturnValueOnce(fifoView({
        pool: [card("pk-a"), card("pk-b")], promptGeneration: 5, currentPack: [card("pk-c")],
      }));

      await expect(useDraftStore.getState().pickCard("pk-a")).resolves.toEqual({ status: "acknowledged" });
      await expect(useDraftStore.getState().pickCard("pk-b")).resolves.toEqual({ status: "acknowledged" });

      expect(localFifoSelection(0)).toMatchObject({ prompt_id: { generation: 3 } });
      expect(localFifoSelection(1)).toMatchObject({ prompt_id: { generation: 4 } });
    });

    it.each(["a new head", "a head with the same ids"] as const)(
      "moves_the_interaction_generation_with_the_prompt (%s)",
      async (head) => {
        const before = [card("pk-a"), card("pk-b"), card("pk-c")];
        await resumeFifo({ view: fifoView({ currentPack: before }) });
        useDraftStore.getState().selectCard("pk-b");
        const generation = useDraftStore.getState().interactionGeneration;
        wasm.local_fifo_select.mockReturnValue(fifoView({
          pool: [card("pk-a")],
          promptGeneration: 4,
          currentPack: head === "a new head" ? [card("pk-d"), card("pk-e")] : before.map((entry) => ({ ...entry })),
        }));

        await expect(useDraftStore.getState().pickCard("pk-a")).resolves.toEqual({ status: "acknowledged" });

        expect(useDraftStore.getState().interactionGeneration).not.toBe(generation);
        expect(useDraftStore.getState().selectedCard).toBeNull();
      },
    );

    it("keeps_the_interaction_generation_across_a_legacy_pick", async () => {
      await restoreLegacyQuick();
      const generation = useDraftStore.getState().interactionGeneration;
      const returned = { ...view([card("legacy-pick")]), current_pack: [card("next-1"), card("next-2")] };
      wasm.submit_pick.mockReturnValue(returned);

      await expect(useDraftStore.getState().pickCard("legacy-pick")).resolves.toEqual({ status: "acknowledged" });

      expect(useDraftStore.getState().view).toBe(returned);
      expect(useDraftStore.getState().interactionGeneration).toBe(generation);
    });

    it("keeps_the_interaction_generation_across_a_workspace_edit_on_a_fifo_view", async () => {
      await resumeFifo({ view: fifoView({ pool: [card("human", "Forest")] }) });
      const generation = useDraftStore.getState().interactionGeneration;
      const placement = useDraftStore.getState().workspaceState!.placements.human;

      useDraftStore.getState().setWorkspacePlacement("human", { ...placement, zone: "sideboard" });

      expect(useDraftStore.getState().workspaceState!.placements.human.zone).toBe("sideboard");
      expect(useDraftStore.getState().interactionGeneration).toBe(generation);
    });

    it("never_reissues_an_interaction_generation_after_prompt_moves", async () => {
      const generations: number[] = [];
      let previous = useDraftStore.getState().interactionGeneration;
      const unsubscribe = useDraftStore.subscribe((state) => {
        if (state.interactionGeneration !== previous) {
          previous = state.interactionGeneration;
          generations.push(previous);
        }
      });

      await resumeFifo();
      wasm.local_fifo_select.mockReturnValue(fifoView({ pool: [card("pk-a")], promptGeneration: 4 }));
      await expect(useDraftStore.getState().pickCard("pk-a")).resolves.toEqual({ status: "acknowledged" });
      await expect(useDraftStore.getState().endRun("fifo-draft")).resolves.toBeUndefined();
      useDraftStore.getState().reset();
      unsubscribe();

      expect(generations).toHaveLength(5);
      expect(generations.every((generation, index) => (
        index === 0 || generation > generations[index - 1]!
      ))).toBe(true);
    });

    it("publishes_what_issued_each_interaction_generation", async () => {
      const issued: Array<{ generation: number; cause: string; locked: boolean }> = [];
      let causeMovedAlone = 0;
      const unsubscribe = useDraftStore.subscribe((state, before) => {
        if (state.interactionGeneration !== before.interactionGeneration) {
          issued.push({ generation: state.interactionGeneration, cause: state.interactionGenerationCause, locked: state.pickInteractionLocked });
        } else if (state.interactionGenerationCause !== before.interactionGenerationCause) {
          causeMovedAlone += 1;
        }
      });

      await resumeFifo();
      wasm.local_fifo_select.mockReturnValue(fifoView({ pool: [card("pk-a")], promptGeneration: 4 }));
      await expect(useDraftStore.getState().pickCard("pk-a")).resolves.toEqual({ status: "acknowledged" });
      await expect(useDraftStore.getState().endRun("fifo-draft")).resolves.toBeUndefined();
      useDraftStore.getState().reset();
      unsubscribe();

      expect(issued.map(({ cause, locked }) => ({ cause, locked }))).toEqual([
        { cause: "lifecycle", locked: false },
        { cause: "engine-prompt", locked: false },
        { cause: "accepted-selection", locked: false },
        { cause: "lifecycle", locked: false },
        { cause: "lifecycle", locked: false },
      ]);
      expect(causeMovedAlone).toBe(0);
    });

    it("publishes_a_reset_during_a_pending_fifo_selection_as_a_lifecycle_generation", async () => {
      await resumeFifo();
      const pending = deferred<DraftPlayerView>();
      wasm.local_fifo_select.mockReturnValue(pending.promise);
      const pick = useDraftStore.getState().pickCard("pk-a");
      const locked = useDraftStore.getState();
      expect(locked).toMatchObject({ pickInteractionLocked: true, pendingPickIntent: { kind: "pick", instanceIds: ["pk-a"] } });
      const issued: Array<{ cause: string; locked: boolean; intent: unknown }> = [];
      const unsubscribe = useDraftStore.subscribe((state, before) => {
        if (state.interactionGeneration !== before.interactionGeneration) {
          issued.push({ cause: state.interactionGenerationCause, locked: state.pickInteractionLocked, intent: state.pendingPickIntent });
        }
      });

      useDraftStore.getState().reset();
      unsubscribe();
      pending.resolve(fifoView({ pool: [card("pk-a")], promptGeneration: 4 }));

      expect(issued).toEqual([{ cause: "lifecycle", locked: false, intent: null }]);
      await expect(pick).resolves.toEqual({ status: "ignored", reason: "stale" });
    });

    it("persists_a_fifo_session_through_its_owner_with_its_declared_identity", async () => {
      await resumeFifo();
      wasm.local_fifo_select.mockReturnValue(fifoView({ pool: [card("pk-a")], promptGeneration: 4 }));
      await expect(useDraftStore.getState().pickCard("pk-a")).resolves.toEqual({ status: "acknowledged" });
      await settleTimers();

      expect(wasm.export_local_fifo_session).toHaveBeenCalledWith(7);
      expect(wasm.export_draft_session).not.toHaveBeenCalled();
      expect(persistence.persistQuickDraftSnapshot).toHaveBeenCalledWith(
        "fifo-draft",
        "fifo-export",
        expect.any(Object),
        expect.objectContaining({ localFifoSessionId: "local-0123456789abcdef" }),
      );

      persistence.persistQuickDraftSnapshot.mockClear();
      await restoreLegacyQuick({ view: view([card("legacy", "Legacy")]) });
      // A resume installs without saving; a workspace edit makes the restored
      // legacy session save.
      useDraftStore.getState().setWorkspaceState(useDraftStore.getState().workspaceState!);
      await settleTimers();
      expect(persistence.persistQuickDraftSnapshot).toHaveBeenCalledOnce();
      const [, , , legacyMeta] = persistence.persistQuickDraftSnapshot.mock.calls[0]!;
      expect(legacyMeta).not.toHaveProperty("localFifoSessionId");
    });

    it("routes_a_declared_record_to_the_local_fifo_import", async () => {
      await expect(resumeFifo()).resolves.toEqual({ status: "resumed", draftId: "fifo-draft" });

      expect(wasm.import_local_fifo_session).toHaveBeenCalledExactlyOnceWith("fifo-saved", 3);
      expect(wasm.import_draft_session).not.toHaveBeenCalled();
      expect(wasm.local_fifo_booster_pack_pool_for_game).toHaveBeenCalledWith(7);
      expect(wasm.booster_pack_pool_for_game).not.toHaveBeenCalled();
      expect(useDraftStore.getState()).toMatchObject({
        runtime: { kind: "local-fifo", owner: 7 },
        localFifoSessionId: "local-0123456789abcdef",
      });
    });

    it("keeps_a_declared_snapshot_the_engine_refuses", async () => {
      const outcome = await resumeFifo({ importError: new Error("This draft is not a local FIFO Quick draft") });

      expect(wasm.import_local_fifo_session).toHaveBeenCalledOnce();
      expect(outcome).toEqual({
        status: "unavailable", draftId: "fifo-draft", reason: "This draft is not a local FIFO Quick draft",
      });
      await settleTimers();
      expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();
      expect(persistence.persistQuickDraftSnapshot).not.toHaveBeenCalled();
      expect(useDraftStore.getState().runtime).toBeNull();
    });

    it("refuses_an_import_that_answers_another_session", async () => {
      const outcome = await resumeFifo({ view: fifoView({ sessionId: "local-fedcba9876543210" }) });

      expect(wasm.import_local_fifo_session).toHaveBeenCalledExactlyOnceWith("fifo-saved", 3);
      expect(outcome).toEqual({
        status: "unavailable", draftId: "fifo-draft", reason: i18n.t("draft:run.resumeUnavailable"),
      });
      await settleTimers();
      expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();
      expect(persistence.persistQuickDraftSnapshot).not.toHaveBeenCalled();
      expect(useDraftStore.getState().runtime).toBeNull();
    });

    it("keeps_the_declared_identity_through_a_run_only_resume", async () => {
      const run: DraftRunState = {
        format: "run", results: [], playerDeck: ["Player"], opponentDeck: ["Opponent"], usedBotSeats: [1],
      };
      await expect(resumeFifo({ meta: { phase: "playing", runFormat: "run" }, run, saved: false }))
        .resolves.toEqual({ status: "resumed", draftId: "fifo-draft" });
      expect(useDraftStore.getState().runtime).toBeNull();
      expect(wasm.import_local_fifo_session).not.toHaveBeenCalled();

      await useDraftStore.getState().launchNextMatch(vi.fn());

      expect(persistence.publishStagedDraftMatch).toHaveBeenCalledOnce();
      const [[published]] = persistence.publishStagedDraftMatch.mock.calls as unknown as Array<[{ meta: ActiveQuickDraftMeta }]>;
      expect(published.meta.localFifoSessionId).toBe("local-0123456789abcdef");
    });

    it("suggests_a_fifo_deck_through_its_owner", async () => {
      await resumeFifo({ view: fifoView({ pool: [card("kept", "Kept"), card("cut", "Cut")] }) });
      wasm.local_fifo_suggest_deck.mockReturnValue({ main_deck: ["Kept"], lands: {}, commander: [] });

      await useDraftStore.getState().autoSuggestDeck();

      expect(wasm.local_fifo_suggest_deck).toHaveBeenCalledExactlyOnceWith(7);
      expect(wasm.suggest_deck).not.toHaveBeenCalled();
      const placements = useDraftStore.getState().workspaceState!.placements;
      expect(placements.kept.zone).toBe("deck");
      expect(placements.cut.zone).toBe("sideboard");
    });

    it("suggests_fifo_lands_through_its_owner", async () => {
      await resumeFifo({ view: fifoView({ pool: [card("human", "Forest")] }) });
      const state = useDraftStore.getState();
      const mainDeck = projectWorkspaceMainDeck(state.workspaceState!, state.view!.pool);
      wasm.local_fifo_suggest_lands.mockReturnValue({ Plains: 1 });

      await useDraftStore.getState().autoSuggestLands();

      expect(wasm.local_fifo_suggest_lands).toHaveBeenCalledExactlyOnceWith(7, JSON.stringify(mainDeck));
      expect(wasm.suggest_lands).not.toHaveBeenCalled();
      expect(projectWorkspaceLandCounts(useDraftStore.getState().workspaceState!)).toEqual({ Plains: 1 });
    });

    it("submits_a_fifo_deck_through_its_owner_at_explicit_time", async () => {
      await resumeFifo({ view: fifoView({ pool: [card("human", "Forest")] }) });
      useDraftStore.getState().setWorkspacePlacement("human", { zone: "deck", row: 0, column: 0, order: 0 });
      const state = useDraftStore.getState();
      const main = projectWorkspaceMainDeck(state.workspaceState!, state.view!.pool);
      const submitted = {
        ...fifoView({ pool: [card("human", "Forest")], promptGeneration: null, currentPack: [] }),
        status: "Pairing" as const,
      };
      wasm.local_fifo_submit_deck.mockReturnValue(submitted);
      vi.setSystemTime(FIFO_NOW_MS);

      await useDraftStore.getState().submitDeck();

      expect(wasm.local_fifo_submit_deck).toHaveBeenCalledExactlyOnceWith(7, JSON.stringify(main), "[]", 1_700_000_000_000n, null, '["human"]');
      expect(wasm.submit_deck).not.toHaveBeenCalled();
      expect(useDraftStore.getState()).toMatchObject({ view: submitted, phase: "launching" });
    });

    describe("editing a submitted deck between matches", () => {
      const SUBMITTED = ["Forest", "Swamp"];

      function submittedView(overrides: Partial<DraftPlayerView> = {}): DraftPlayerView {
        return {
          ...fifoView({ pool: [card("human", "Forest"), card("spare", "Elf")], promptGeneration: null, currentPack: [] }),
          status: "Complete",
          deck_submission_open: true,
          submitted_main_deck: SUBMITTED,
          ...overrides,
        } as DraftPlayerView;
      }

      const finishedMatch = { gameId: "finished", result: "win" } as const;

      function runBetweenMatches(): DraftRunState {
        return {
          format: "run", results: [finishedMatch], playerDeck: SUBMITTED, opponentDeck: ["Opponent"],
          usedBotSeats: [1], lastOpponentSeat: 1, booster_pack_pool: null, draft_set_codes: [], companion: null,
        };
      }

      /** Resumes at `phase`, with the submitted deck's Forest and an added Swamp in the Deck. */
      async function resumeSubmitted(run: DraftRunState | null, submitted = submittedView()): Promise<void> {
        await resumeFifo({
          view: submitted, run, meta: { phase: run === null ? "launching" : "playing", runFormat: "run" },
        });
        const store = useDraftStore.getState();
        store.setWorkspacePlacement("human", { zone: "deck", row: 0, column: 0, order: 0 });
        store.setWorkspacePlacement("spare", { zone: "sideboard", row: 0, column: 0, order: 0 });
        store.addBasicLand("Swamp");
        await settleTimers();
        vi.clearAllMocks();
      }

      /** Moves Elf into the Deck and submits; the engine accepts it. */
      async function submitRevision(): Promise<string[]> {
        useDraftStore.getState().setWorkspacePlacement("spare", { zone: "deck", row: 0, column: 0, order: 1 });
        const revised = ["Forest", "Elf", "Swamp"];
        wasm.local_fifo_submit_deck.mockReturnValue(submittedView({ submitted_main_deck: revised }));
        await useDraftStore.getState().submitDeck();
        return revised;
      }

      it("revises the deck before the first match and returns to the format picker", async () => {
        await resumeSubmitted(null);
        expect(useDraftStore.getState().phase).toBe("launching");
        useDraftStore.getState().editSubmittedDeck();
        expect(useDraftStore.getState().phase).toBe("deckbuilding");

        const revised = await submitRevision();

        expect(useDraftStore.getState()).toMatchObject({
          phase: "launching", submittedDeckEdit: null, runState: null,
          view: { submitted_main_deck: revised },
        });
        // `expectedRun: null` drops an abandoned launch with no history and writes the revised session.
        expect(persistence.persistDraftDeckRevision).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
          draftId: "fifo-draft", sessionJson: "fifo-export", expectedRun: null,
          deck: expect.objectContaining({ playerDeck: revised, companion: null }),
          snapshot: expect.objectContaining({ phase: "launching", mainDeck: ["Forest", "Elf"], landCounts: { Swamp: 1 } }),
        }));
        const [preMatchCall] = persistence.persistDraftDeckRevision.mock.calls[0]!;
        expect(preMatchCall.makeMeta(null)).toMatchObject({ phase: "launching", localFifoSessionId: LOCAL_FIFO_SESSION_ID });

        persistence.loadDraftRun.mockResolvedValue(null);
        wasm.local_fifo_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
        await useDraftStore.getState().launchMatch(vi.fn());
        expect(persistence.publishInitialDraftMatch).toHaveBeenCalledWith(expect.objectContaining({
          run: expect.objectContaining({ playerDeck: revised }),
        }));
      });

      it("revises the deck mid-run, keeping the record, and plays it in the next match", async () => {
        await resumeSubmitted(runBetweenMatches());
        expect(useDraftStore.getState().phase).toBe("playing");
        useDraftStore.getState().editSubmittedDeck();

        const revised = await submitRevision();

        const state = useDraftStore.getState();
        expect(state).toMatchObject({ phase: "playing", submittedDeckEdit: null });
        expect(state.runState).toMatchObject({ playerDeck: revised, results: [finishedMatch], usedBotSeats: [1] });
        const [midRunCall] = persistence.persistDraftDeckRevision.mock.calls[0]!;
        expect(midRunCall.expectedRun).toEqual(runBetweenMatches());
        expect(midRunCall.deck).toMatchObject({ playerDeck: revised, companion: null });
        expect(midRunCall.makeMeta(state.runState)).toMatchObject({ phase: "playing", runWins: 1 });

        persistence.loadDraftRun.mockResolvedValue(state.runState);
        wasm.local_fifo_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });
        const navigate = vi.fn();
        await useDraftStore.getState().launchNextMatch(navigate);
        expect(navigate).toHaveBeenCalledOnce();
        expect(persistence.publishStagedDraftMatch).toHaveBeenCalledWith(expect.objectContaining({
          payload: expect.objectContaining({ player: expect.objectContaining({ main_deck: revised }) }),
        }));
      });

      it("rejects a stale cross-tab edit without erasing another tab's pending match or results", async () => {
        const stored = runBetweenMatches();
        await resumeSubmitted(stored);
        const submittedWorkspace = useDraftStore.getState().workspaceState!;
        useDraftStore.getState().editSubmittedDeck();

        const otherTabRun: DraftRunState = {
          ...stored,
          usedBotSeats: [1, 2],
          lastOpponentSeat: 2,
          activeMatch: {
            draftId: "fifo-draft", gameId: "other-tab-match", format: "run",
            resultCountAtLaunch: 1, botSeat: 2, opponentDeck: ["Opponent 2"],
          },
        };
        wasm.export_local_fifo_session.mockReturnValueOnce("pre-edit-session").mockReturnValueOnce("post-edit-session");
        wasm.import_local_fifo_session.mockReturnValueOnce({ owner: 9, view: submittedView() });
        persistence.loadQuickDraftSession.mockResolvedValueOnce({
          sessionJson: "other-tab-durable-session",
          mainDeck: SUBMITTED,
          landCounts: { Swamp: 1 },
          poolSortMode: "color",
          poolPanelOpen: true,
          workspace: submittedWorkspace,
          deckRevision: 1,
        });
        persistence.persistDraftDeckRevision.mockResolvedValueOnce({
          status: "conflict",
          reason: "pending-match",
          currentRun: otherTabRun,
        });

        await expect(submitRevision()).rejects.toThrow();
        // Reconciled with the durable saved session in IndexedDB and synced the other tab's run.
        expect(wasm.import_local_fifo_session).toHaveBeenCalledWith("other-tab-durable-session", 3);
        expect(useDraftStore.getState()).toMatchObject({
          phase: "playing",
          submittedDeckEdit: null,
          pendingDeckRevision: null,
          runState: otherTabRun,
          workspaceState: { placements: submittedWorkspace.placements },
        });
      });

      it("reconciles a rejected pending revision on Next Match conflict so a retry stages the accepted deck", async () => {
        const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
        const initialRun = runBetweenMatches();
        await resumeSubmitted(initialRun);
        const workspaceA = useDraftStore.getState().workspaceState!;

        // Shared durable storage: starts with accepted deck A and 1 match result.
        const durableSessionJson = "session-deck-A";
        const durableWorkspace = workspaceA;
        let durableRun: DraftRunState = initialRun;

        // Tab A edits to deck B, but the first revision save fails transiently.
        useDraftStore.getState().editSubmittedDeck();
        wasm.export_local_fifo_session
          .mockReturnValueOnce("session-deck-A")
          .mockReturnValueOnce("session-deck-B")
          .mockReturnValueOnce("session-deck-B");
        persistence.persistDraftDeckRevision.mockRejectedValueOnce(new Error("quota"));
        const deckB = await submitRevision();
        warn.mockRestore();

        expect(useDraftStore.getState()).toMatchObject({
          phase: "playing",
          view: { submitted_main_deck: deckB },
          pendingDeckRevision: expect.objectContaining({ returnPhase: "playing", expectedRun: initialRun }),
        });

        // Meanwhile Tab B plays and finishes Match 2 using the accepted deck A (no activeMatch remains).
        durableRun = {
          ...initialRun,
          results: [...initialRun.results, { gameId: "tab-b-game-2", result: "loss" }],
          usedBotSeats: [1, 2],
          lastOpponentSeat: 2,
          playerDeck: SUBMITTED,
        };
        persistence.loadQuickDraftSession.mockImplementation(async () => ({
          sessionJson: durableSessionJson,
          mainDeck: SUBMITTED,
          landCounts: {},
          poolSortMode: "color",
          poolPanelOpen: true,
          workspace: durableWorkspace,
          deckRevision: 0,
        }));
        persistence.loadDraftRun.mockImplementation(async () => durableRun);

        // Tab A clicks Next Match (attempt 1): revision flush detects Tab B's newer result and rejects.
        persistence.persistDraftDeckRevision.mockResolvedValueOnce({
          status: "conflict",
          reason: "stale-run",
          currentRun: durableRun,
        });
        wasm.import_local_fifo_session.mockImplementationOnce((json: string) => ({
          owner: 12,
          view: submittedView({ submitted_main_deck: json === "session-deck-A" ? SUBMITTED : deckB }),
        }));
        await expect(useDraftStore.getState().launchNextMatch(vi.fn())).rejects.toThrow();

        // Conflict reconciliation restored deck A into local engine, view, and workspace.
        expect(wasm.import_local_fifo_session).toHaveBeenCalledWith("session-deck-A", 3);
        expect(useDraftStore.getState()).toMatchObject({
          phase: "playing",
          pendingDeckRevision: null,
          runState: durableRun,
          view: { submitted_main_deck: SUBMITTED },
          workspaceState: { placements: workspaceA.placements },
        });
        expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();

        // Tab A clicks Next Match (attempt 2): with no activeMatch left, MUST stage accepted deck A, never rejected deck B.
        let stagedPayload: unknown = null;
        persistence.publishStagedDraftMatch.mockImplementationOnce(async (input: { run?: DraftRunState; payload?: unknown }) => {
          if (input.run) durableRun = input.run;
          stagedPayload = input.payload;
        });
        wasm.local_fifo_bot_deck.mockReturnValue({ main_deck: ["Opponent 3"], lands: {} });
        const navigate = vi.fn();
        await useDraftStore.getState().launchNextMatch(navigate);

        expect(navigate).toHaveBeenCalledOnce();
        expect(stagedPayload).toMatchObject({
          player: expect.objectContaining({ main_deck: SUBMITTED }),
        });
        expect(durableRun.playerDeck).toEqual(SUBMITTED);
        expect(durableRun.results).toHaveLength(2);
        expect(durableSessionJson).toBe("session-deck-A");
      });

      it("reconciles a rejected pending revision on pre-match Start Match conflict", async () => {
        const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
        await resumeSubmitted(null);
        const workspaceA = useDraftStore.getState().workspaceState!;

        useDraftStore.getState().editSubmittedDeck();
        wasm.export_local_fifo_session
          .mockReturnValueOnce("session-deck-A")
          .mockReturnValueOnce("session-deck-B")
          .mockReturnValueOnce("session-deck-B");
        persistence.persistDraftDeckRevision.mockRejectedValueOnce(new Error("quota"));
        const deckB = await submitRevision();
        warn.mockRestore();

        expect(useDraftStore.getState().view?.submitted_main_deck).toEqual(deckB);

        const tabBRun: DraftRunState = {
          format: "run",
          results: [],
          playerDeck: SUBMITTED,
          opponentDeck: ["Opponent"],
          usedBotSeats: [1],
          lastOpponentSeat: 1,
          activeMatch: {
            draftId: "fifo-draft", gameId: "tab-b-first", format: "run",
            resultCountAtLaunch: 0, botSeat: 1, opponentDeck: ["Opponent"],
          },
        };
        persistence.persistDraftDeckRevision.mockResolvedValueOnce({
          status: "conflict",
          reason: "pending-match",
          currentRun: tabBRun,
        });
        persistence.loadQuickDraftSession.mockResolvedValueOnce({
          sessionJson: "session-deck-A",
          mainDeck: SUBMITTED,
          landCounts: {},
          poolSortMode: "color",
          poolPanelOpen: true,
          workspace: workspaceA,
          deckRevision: 1,
        });
        wasm.import_local_fifo_session.mockReturnValueOnce({
          owner: 14,
          view: submittedView({ submitted_main_deck: SUBMITTED }),
        });

        await expect(useDraftStore.getState().launchMatch(vi.fn())).rejects.toThrow();
        expect(useDraftStore.getState()).toMatchObject({
          phase: "playing",
          pendingDeckRevision: null,
          runState: tabBRun,
          durableDeckRevision: 1,
          view: { submitted_main_deck: SUBMITTED },
          workspaceState: { placements: workspaceA.placements },
        });
        expect(persistence.publishInitialDraftMatch).not.toHaveBeenCalled();
      });

      it("restores the durable run's format during conflict recovery so a stale picker choice does not block relaunch", async () => {
        const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
        const initialRun = runBetweenMatches();  // format: "run"
        await resumeSubmitted(initialRun);

        // The player had previously picked Single Match on the format picker (stale).
        useDraftStore.getState().setRunFormat("single");
        expect(useDraftStore.getState().runFormat).toBe("single");

        useDraftStore.getState().editSubmittedDeck();
        wasm.export_local_fifo_session
          .mockReturnValueOnce("session-to-flush")
          .mockReturnValueOnce("session-deck-A")
          .mockReturnValueOnce("session-deck-B")
          .mockReturnValueOnce("session-deck-B");
        persistence.persistDraftDeckRevision.mockRejectedValueOnce(new Error("quota"));
        const deckB = await submitRevision();
        warn.mockRestore();

        expect(useDraftStore.getState()).toMatchObject({
          phase: "playing",
          view: { submitted_main_deck: deckB },
          pendingDeckRevision: expect.objectContaining({ returnPhase: "playing", expectedRun: initialRun }),
          runFormat: "single",
        });

        // Tab B's durable run is Full Run; Tab A still holds Single Match.
        const tabBRun: DraftRunState = {
          ...initialRun,
          format: "run",
          results: [...initialRun.results, { gameId: "tab-b-game-2", result: "loss" }],
          usedBotSeats: [1, 2],
          lastOpponentSeat: 2,
          playerDeck: SUBMITTED,
        };
        persistence.loadQuickDraftSession.mockResolvedValueOnce({
          sessionJson: "session-deck-A",
          mainDeck: SUBMITTED,
          landCounts: {},
          poolSortMode: "color",
          poolPanelOpen: true,
          workspace: useDraftStore.getState().workspaceState!,
          deckRevision: 1,
        });
        persistence.persistDraftDeckRevision.mockResolvedValueOnce({
          status: "conflict",
          reason: "pending-match",
          currentRun: tabBRun,
        });
        wasm.import_local_fifo_session.mockReturnValueOnce({
          owner: 14,
          view: submittedView({ submitted_main_deck: SUBMITTED }),
        });

        // Next Match conflict-rejects, but reconciliation restores runFormat from the durable run,
        // so the next retry can relaunch using the saved format instead of the stale picker choice.
        await expect(useDraftStore.getState().launchNextMatch(vi.fn())).rejects.toThrow();
        expect(useDraftStore.getState().runFormat).toBe("run");
        expect(useDraftStore.getState().runState).toEqual(tabBRun);
        warn.mockRestore();
      });

      it("keeps an accepted revision pending when saving fails, flushes session+run before launch, and retains it after settle and reload", async () => {
        const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
        const stored = runBetweenMatches();
        let persistedSessionJson = "session-deck-A";
        let persistedWorkspace = undefined as unknown;
        let persistedRun: DraftRunState = stored;

        await resumeSubmitted(stored);
        useDraftStore.getState().editSubmittedDeck();

        // First revision write fails (transient quota error).
        wasm.export_local_fifo_session
          .mockReturnValueOnce("session-deck-A")
          .mockReturnValueOnce("session-deck-B")
          .mockReturnValueOnce("session-deck-B")
          .mockReturnValueOnce("session-deck-B");
        persistence.persistDraftDeckRevision.mockRejectedValueOnce(new Error("quota"));
        const revised = await submitRevision();

        expect(warn).toHaveBeenCalledWith("[persistDraftDeckRevision] failed:", expect.any(Error));
        warn.mockRestore();
        expect(useDraftStore.getState()).toMatchObject({
          phase: "playing",
          pendingDeckRevision: { returnPhase: "playing", expectedRun: stored },
        });

        // If retry during launchNextMatch ALSO fails, no match is published and pending revision survives.
        persistence.persistDraftDeckRevision.mockRejectedValueOnce(new Error("still full"));
        await expect(useDraftStore.getState().launchNextMatch(vi.fn())).rejects.toThrow("still full");
        expect(persistence.publishStagedDraftMatch).not.toHaveBeenCalled();
        expect(useDraftStore.getState().pendingDeckRevision).not.toBeNull();

        // Storage recovers: launchNextMatch persists session B + workspace B + run B together BEFORE publishing.
        persistence.persistDraftDeckRevision.mockImplementationOnce(async (input) => {
          persistedSessionJson = input.sessionJson;
          persistedWorkspace = input.snapshot.workspace;
          persistedRun = { ...input.expectedRun!, playerDeck: input.deck.playerDeck, companion: input.deck.companion };
          return { status: "saved", run: persistedRun, deckRevision: 1 };
        });
        persistence.loadDraftRun.mockImplementation(async () => persistedRun);
        persistence.publishStagedDraftMatch.mockImplementationOnce(async (input: { run?: DraftRunState }) => {
          if (input.run) persistedRun = input.run;
        });
        wasm.local_fifo_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });

        await useDraftStore.getState().launchNextMatch(vi.fn());
        expect(useDraftStore.getState().pendingDeckRevision).toBeNull();
        expect(persistedSessionJson).toBe("session-deck-B");
        expect(persistedRun.playerDeck).toEqual(revised);
        expect(persistence.publishStagedDraftMatch).toHaveBeenCalledWith(expect.objectContaining({
          run: expect.objectContaining({ playerDeck: revised, results: [finishedMatch] }),
        }));

        // Match settles (activeMatch cleared, second result appended).
        const { activeMatch: _settledMatch, ...withoutActive } = persistedRun;
        persistedRun = {
          ...withoutActive,
          results: [...persistedRun.results, { gameId: "g2", result: "win" }],
        };

        // Reload: resume restores the DURABLY SAVED session B alongside settled run B.
        persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
          id: "fifo-draft", setCode: "TST", difficulty: 2, phase: "playing", pickCount: 2,
          updatedAt: Date.now(), localFifoSessionId: LOCAL_FIFO_SESSION_ID, runFormat: "run",
        });
        persistence.loadQuickDraftSession.mockResolvedValue({
          sessionJson: persistedSessionJson, mainDeck: revised, landCounts: { Swamp: 1 },
          poolSortMode: "color", poolPanelOpen: true, workspace: persistedWorkspace as never,
        });
        let restoredView = submittedView();
        wasm.import_local_fifo_session.mockImplementationOnce((json: string) => {
          restoredView = submittedView({ submitted_main_deck: json === "session-deck-B" ? revised : SUBMITTED });
          return { owner: 11, view: restoredView };
        });
        wasm.local_fifo_set_llm_drafting.mockImplementationOnce(() => restoredView);
        expect(await useDraftStore.getState().resumeDraft()).toMatchObject({ status: "resumed" });

        // Launch the FOLLOWING match after reload: MUST still use deck B, never revert to deck A!
        persistence.publishStagedDraftMatch.mockClear();
        await useDraftStore.getState().launchNextMatch(vi.fn());
        expect(persistence.publishStagedDraftMatch).toHaveBeenCalledWith(expect.objectContaining({
          run: expect.objectContaining({ playerDeck: revised }),
          payload: expect.objectContaining({ player: expect.objectContaining({ main_deck: revised }) }),
        }));
      });

      it("discards an edit back to the submitted deck, and never writes storage while editing or discarding", async () => {
        await resumeSubmitted(null);
        const submitted = useDraftStore.getState().workspaceState!;
        persistence.persistQuickDraftSnapshot.mockClear();

        useDraftStore.getState().editSubmittedDeck();
        useDraftStore.getState().setWorkspacePlacement("human", { zone: "sideboard", row: 0, column: 0, order: 0 });
        await settleTimers();
        expect(persistence.persistQuickDraftSnapshot).not.toHaveBeenCalled();

        useDraftStore.getState().discardDeckEdit();
        await settleTimers();
        expect(persistence.persistQuickDraftSnapshot).not.toHaveBeenCalled();
        expect(useDraftStore.getState()).toMatchObject({
          phase: "launching", submittedDeckEdit: null, workspaceState: { placements: submitted.placements },
        });
        expect(wasm.local_fifo_submit_deck).not.toHaveBeenCalled();
      });

      it("editing or discarding in a stale pre-match tab preserves another tab's newer session and relaunches its staged match after reload", async () => {
        // Tab A resumes submitted deck A at FormatPicker and opens Edit Deck.
        await resumeSubmitted(null);
        useDraftStore.getState().editSubmittedDeck();
        persistence.persistQuickDraftSnapshot.mockClear();

        // Tab B submits deck B (revision 1) and starts Match 1 (staged run with activeMatch).
        const deckB = ["Forest", "Elf", "Swamp"];
        const tabBWorkspace = useDraftStore.getState().workspaceState!;
        const durableSession = {
          sessionJson: "session-deck-B",
          mainDeck: deckB,
          landCounts: { Swamp: 1 },
          poolSortMode: "color" as const,
          poolPanelOpen: true,
          workspace: tabBWorkspace,
          deckRevision: 1,
        };
        const tabBRun: DraftRunState = {
          format: "run",
          results: [],
          playerDeck: deckB,
          opponentDeck: ["Opponent"],
          usedBotSeats: [1],
          lastOpponentSeat: 1,
          activeMatch: {
            draftId: "fifo-draft", gameId: "tab-b-match-1", format: "run",
            resultCountAtLaunch: 0, botSeat: 1, opponentDeck: ["Opponent"],
          },
        };
        const tabBMeta: ActiveQuickDraftMeta = {
          id: "fifo-draft", setCode: "TST", difficulty: 2, phase: "playing", pickCount: 2,
          updatedAt: Date.now(), localFifoSessionId: LOCAL_FIFO_SESSION_ID, runFormat: "run",
          currentGameId: "tab-b-match-1",
        };

        // Tab A moves a card while editing, lets autosave finish, then discards and lets autosave finish.
        useDraftStore.getState().setWorkspacePlacement("human", { zone: "sideboard", row: 0, column: 0, order: 0 });
        await settleTimers();
        useDraftStore.getState().discardDeckEdit();
        await settleTimers();
        expect(persistence.persistQuickDraftSnapshot).not.toHaveBeenCalled();

        // Even if stale Tab A later triggers a launching snapshot (e.g., changing run format),
        // it passes the durable revision guard so quickDraftPersistence refuses to clobber Tab B.
        useDraftStore.getState().setRunFormat("bo3");
        await settleTimers();
        expect(persistence.persistQuickDraftSnapshot).toHaveBeenCalledWith(
          "fifo-draft",
          expect.any(String),
          expect.objectContaining({
            phase: "launching",
            deckRevision: 0,
            expectedDeckRevision: 0,
            rejectIfRunStarted: true,
          }),
          expect.any(Object),
        );

        // Reload Draft: Tab B's session B, staged run B, and playing meta are intact.
        persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue(tabBMeta);
        persistence.loadQuickDraftSession.mockResolvedValue(durableSession);
        persistence.loadDraftRun.mockResolvedValue(tabBRun);
        let resumedView = submittedView({ submitted_main_deck: deckB });
        wasm.import_local_fifo_session.mockImplementationOnce((json: string) => {
          resumedView = submittedView({ submitted_main_deck: json === "session-deck-B" ? deckB : SUBMITTED });
          return { owner: 15, view: resumedView };
        });
        wasm.local_fifo_set_llm_drafting.mockImplementationOnce(() => resumedView);
        expect(await useDraftStore.getState().resumeDraft()).toMatchObject({ status: "resumed" });
        expect(useDraftStore.getState()).toMatchObject({
          phase: "playing",
          durableDeckRevision: 1,
          view: { submitted_main_deck: deckB },
        });

        // Relaunching the staged match from Draft succeeds with Tab B's deck B.
        const navigate = vi.fn();
        await useDraftStore.getState().launchNextMatch(navigate);
        expect(navigate).toHaveBeenCalledOnce();
        expect(persistence.publishStagedDraftMatch).toHaveBeenCalledWith(expect.objectContaining({
          gameId: "tab-b-match-1",
          payload: expect.objectContaining({ player: expect.objectContaining({ main_deck: deckB }) }),
        }));
      });

      it("keeps the edit open when the engine refuses the revision", async () => {
        await resumeSubmitted(runBetweenMatches());
        useDraftStore.getState().editSubmittedDeck();
        wasm.local_fifo_submit_deck.mockImplementation(() => { throw new Error("minimum is 40"); });
        await expect(useDraftStore.getState().submitDeck()).rejects.toThrow("minimum is 40");
        expect(useDraftStore.getState()).toMatchObject({
          phase: "deckbuilding", submittedDeckEdit: { returnPhase: "playing" }, runState: { playerDeck: SUBMITTED },
        });
        expect(persistence.persistDraftDeckRevision).not.toHaveBeenCalled();
        wasm.local_fifo_submit_deck.mockReset();
      });

      it("reopens nothing while a launched match awaits its result, or once the engine is closed", async () => {
        const staged: DraftRunState = {
          ...runBetweenMatches(),
          activeMatch: {
            draftId: "fifo-draft", gameId: "staged", format: "run", resultCountAtLaunch: 1,
            botSeat: 1, opponentDeck: ["Opponent"],
          },
        };
        await resumeSubmitted(staged);
        useDraftStore.getState().editSubmittedDeck();
        expect(useDraftStore.getState().phase).toBe("playing");

        await resumeSubmitted(null, submittedView({ deck_submission_open: false }));
        useDraftStore.getState().editSubmittedDeck();
        expect(useDraftStore.getState().phase).toBe("launching");
      });
    });

    it("reads_the_pick_log_through_its_owner", async () => {
      await resumeFifo();
      const log = [{ pack_number: 0, pick_number: 0, offered: [card("a")], picked_card_instance_ids: ["a"] }];
      wasm.local_fifo_pick_log.mockReturnValue(log);
      await expect(useDraftStore.getState().loadPickLog()).resolves.toEqual(log);
      expect(wasm.local_fifo_pick_log).toHaveBeenCalledExactlyOnceWith(7);
    });

    it.each([false, true])("freezes the accepted deck through a stale workspace and checks retry rows (next=%s)", async (next) => {
      const printing = { set_code: "ISD", collector_number: "126", finish: { foil: "standard" } };
      const corpse = {
        ...card("corpse", "Walking Corpse"),
        set_code: printing.set_code, collector_number: printing.collector_number, printing,
      };
      const ordinary = {
        ...corpse, instance_id: "ordinary",
        printing: { set_code: corpse.set_code, collector_number: corpse.collector_number },
      };
      await resumeFifo({ view: fifoView({ pool: [corpse, ordinary] }) });
      useDraftStore.getState().setWorkspacePlacement("ordinary", { zone: "sideboard", row: 0, column: 0, order: 0 });
      const state = useDraftStore.getState();
      const row = { section: "main_deck" as const, name: corpse.name, count: 1, printing };
      const accepted = {
        ...state.view!, status: "Complete" as const,
        submitted_main_deck: ["Walking Corpse", "Swamp"],
        submitted_main_printings: [row],
      };
      wasm.local_fifo_submit_deck.mockReturnValue(accepted);
      state.addBasicLand("Swamp");
      const submittedWorkspace = useDraftStore.getState().workspaceState!;
      await state.submitDeck();
      useDraftStore.setState({ workspaceState: state.workspaceState });
      wasm.local_fifo_bot_deck.mockReturnValue({ main_deck: ["Forest"], lands: {} });

      const navigate = vi.fn();
      await useDraftStore.getState().launchMatch(navigate);
      const publication = persistence.publishInitialDraftMatch.mock.calls[0]![0] as {
        run: DraftRunState;
        payload: { player: { main_deck: string[] } };
      };
      expect(publication.run.playerDeck).toEqual(accepted.submitted_main_deck);
      expect(publication.run.playerMainPrintings).toEqual([row]);
      expect(publication.payload.player).not.toHaveProperty("printings");
      expect(publication.payload.player.main_deck).toEqual(accepted.submitted_main_deck);

      const run: DraftRunState = structuredClone(publication.run);
      // This workspace keeps the same names but now points at the ordinary twin.
      const { placements } = submittedWorkspace;
      useDraftStore.setState({ workspaceState: {
        ...submittedWorkspace,
        placements: { ...placements, corpse: placements.ordinary, ordinary: placements.corpse },
      } });
      persistence.loadDraftRun.mockResolvedValue(run);
      const retry = next ? state.launchNextMatch : state.launchMatch;
      await retry(navigate);
      expect(navigate).toHaveBeenLastCalledWith(expect.stringContaining(run.activeMatch!.gameId));

      persistence.loadDraftRun.mockResolvedValue({
        ...run, playerMainPrintings: [{ ...row, printing: { set_code: "ISD", collector_number: "126" } }],
      });
      await expect(retry(navigate)).rejects.toThrow(i18n.t("draft:run.startUnavailable"));
      expect(navigate).toHaveBeenCalledTimes(2);
    });

    it("launches_a_fifo_match_through_its_owner", async () => {
      await resumeFifo({ view: fifoView({ pool: [card("human", "Forest")] }) });
      useDraftStore.setState({ phase: "launching" });
      persistence.loadDraftRun.mockResolvedValue(null);
      wasm.local_fifo_bot_deck.mockReturnValue({ main_deck: ["Opponent"], lands: {} });

      await useDraftStore.getState().launchMatch(vi.fn());

      expect(wasm.export_local_fifo_session).toHaveBeenCalledWith(7);
      expect(wasm.local_fifo_booster_pack_pool_for_game).toHaveBeenCalledWith(7);
      expect(wasm.local_fifo_bot_deck).toHaveBeenCalledWith(7, 1);
      expect(persistence.publishInitialDraftMatch).toHaveBeenCalledOnce();
      const published = persistence.publishInitialDraftMatch.mock.calls[0]![0] as unknown as {
        sessionJson: string;
        meta: ActiveQuickDraftMeta;
      };
      expect(published.sessionJson).toBe("fifo-export");
      expect(published.meta.localFifoSessionId).toBe("local-0123456789abcdef");
      expect(wasm.export_draft_session).not.toHaveBeenCalled();
      expect(wasm.booster_pack_pool_for_game).not.toHaveBeenCalled();
      expect(wasm.get_bot_deck).not.toHaveBeenCalled();
    });

    it.each(["staged-retry", "next-match"] as const)(
      "launches_a_staged_or_next_fifo_match_through_its_owner (%s)",
      async (branch) => {
        await resumeFifo({ view: fifoView({ pool: [card("human", "Forest")] }) });
        const staged: DraftRunState = {
          format: "run", results: [], playerDeck: ["Forest"], opponentDeck: ["Opponent"], usedBotSeats: [1],
          activeMatch: {
            draftId: "fifo-draft", gameId: "staged", format: "run", resultCountAtLaunch: 0,
            botSeat: 1, opponentDeck: ["Opponent"],
          },
        };
        if (branch === "staged-retry") useDraftStore.setState({ phase: "launching" });
        else {
          staged.results = [{ gameId: "finished", result: "win" }];
          staged.activeMatch = undefined;
          useDraftStore.setState({ phase: "playing", runState: staged });
          wasm.local_fifo_bot_deck.mockReturnValue({ main_deck: ["New Opponent"], lands: {} });
        }
        persistence.loadDraftRun.mockResolvedValue(staged);
        // The resume read the same pool through the same export.
        wasm.local_fifo_booster_pack_pool_for_game.mockClear();
        const navigate = vi.fn();

        await (branch === "staged-retry"
          ? useDraftStore.getState().launchMatch(navigate)
          : useDraftStore.getState().launchNextMatch(navigate));

        expect(wasm.local_fifo_booster_pack_pool_for_game).toHaveBeenCalledExactlyOnceWith(7);
        expect(wasm.booster_pack_pool_for_game).not.toHaveBeenCalled();
        expect(persistence.publishStagedDraftMatch).toHaveBeenCalledOnce();
        expect(wasm.local_fifo_booster_pack_pool_for_game.mock.invocationCallOrder[0])
          .toBeLessThan(persistence.publishStagedDraftMatch.mock.invocationCallOrder[0]!);
        if (branch === "next-match") {
          expect(wasm.local_fifo_bot_deck).toHaveBeenCalledWith(7, 1);
          expect(wasm.get_bot_deck).not.toHaveBeenCalled();
        }
      },
    );

    it("sizes_a_fifo_effect_selection_by_its_published_requirement", async () => {
      // CR 903.13b: Commander Draft drafts two cards per pick, so Cogwork
      // Librarian's additional card makes three; Quick's would be two.
      await resumeFifo({
        view: fifoView({
          kind: "CommanderDraft",
          pool: [cogworkLibrarian()],
          currentPack: [card("a"), card("b"), card("c"), card("d")],
          requirements: { picks: 2, burns: 0 },
          effects: { card_instance_ids: ["cogwork"], requirements: [{ picks: 3, burns: 0 }] },
        }),
      });
      const actions = useDraftStore.getState();

      await expect(actions.pickCardWithDraftEffect("cogwork", ["a", "b"])).resolves.toEqual(INVALID_REQUEST);
      await expect(actions.pickCardWithDraftEffect("unpublished", ["a", "b", "c"])).resolves.toEqual(INVALID_REQUEST);
      expect(wasm.local_fifo_select).not.toHaveBeenCalled();

      wasm.local_fifo_select.mockReturnValue(fifoView({
        kind: "CommanderDraft", pool: [card("a"), card("b"), card("c")], promptGeneration: 4, currentPack: [card("d")],
      }));
      await expect(actions.pickCardWithDraftEffect("cogwork", ["a", "b", "c"])).resolves.toEqual({ status: "acknowledged" });

      expect(wasm.local_fifo_select).toHaveBeenCalledOnce();
      expect(localFifoSelection(0)).toMatchObject({
        picked_card_instance_ids: ["a", "b", "c"],
        burned_card_instance_ids: [],
        effect_card_instance_ids: ["cogwork"],
      });
    });
  });

  describe("local FIFO start", () => {
    /** A session id no client constant carries, so only the started view can supply it. */
    const STARTED_SESSION_ID = "local-fedcba9876543210";

    /** Starts a Quick set draft whose constructor answers owner 11 and a FIFO view of the started session. */
    async function startFifoQuick(difficulty: number): Promise<void> {
      vi.setSystemTime(FIFO_NOW_MS);
      wasm.start_quick_draft.mockReturnValue({ owner: 11, view: fifoView({ sessionId: STARTED_SESSION_ID }) });
      await useDraftStore.getState().startDraft("pool", "TST", "Test", difficulty);
    }

    it("starts_a_quick_draft_on_the_local_fifo_runtime_with_its_engine_issued_identity", async () => {
      await startFifoQuick(3);

      expect(wasm.start_quick_draft).toHaveBeenCalledExactlyOnceWith(
        "pool", 3, expect.any(Number), "\"EngineBots\"", 1_700_000_000_000n,
      );
      expect(useDraftStore.getState()).toMatchObject({
        runtime: { kind: "local-fifo", owner: 11 },
        localFifoSessionId: STARTED_SESSION_ID,
      });
      await settleTimers();
      expect(wasm.export_local_fifo_session).toHaveBeenCalledWith(11);
      expect(wasm.export_draft_session).not.toHaveBeenCalled();
      expect(persistence.persistQuickDraftSnapshot).toHaveBeenCalledWith(
        expect.any(String),
        "fifo-export",
        expect.any(Object),
        expect.objectContaining({ localFifoSessionId: STARTED_SESSION_ID }),
      );
    });

    it("resumes_a_started_drafts_saved_record_through_the_local_fifo_import", async () => {
      await startFifoQuick(3);
      await settleTimers();
      const [draftId, sessionJson, , meta] = persistence.persistQuickDraftSnapshot.mock.lastCall!;
      persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue(meta);
      persistence.loadDraftRun.mockResolvedValueOnce(null);
      persistence.loadQuickDraftSession.mockResolvedValue({
        sessionJson, mainDeck: [], landCounts: {},
        poolSortMode: "color", poolPanelOpen: true, workspace: createDraftWorkspaceState(),
      });
      const resumed = fifoView({ sessionId: STARTED_SESSION_ID });
      wasm.import_local_fifo_session.mockReturnValue({ owner: 12, view: resumed });
      wasm.local_fifo_set_llm_drafting.mockReturnValue(resumed);

      await expect(useDraftStore.getState().resumeDraft()).resolves.toEqual({ status: "resumed", draftId });

      expect(wasm.import_local_fifo_session).toHaveBeenCalledExactlyOnceWith("fifo-export", 3);
      expect(wasm.import_draft_session).not.toHaveBeenCalled();
    });

    it("starts_a_cube_draft_on_the_local_fifo_runtime", async () => {
      vi.setSystemTime(FIFO_NOW_MS);
      const settings = {
        pod_size: 4,
        pack_count: 3,
        cards_per_pack: 15,
        min_deck_size: 40,
        addable_cards: { policy: "StandardBasics" as const, custom: [] },
      };
      wasm.start_quick_cube_draft.mockReturnValue({ owner: 11, view: fifoView({ sessionId: STARTED_SESSION_ID }) });

      await useDraftStore.getState().startCubeDraft("1 Alpha", "Cube", settings, 3);

      expect(wasm.start_quick_cube_draft).toHaveBeenCalledExactlyOnceWith(
        "1 Alpha", "Cube", JSON.stringify(settings), 3, expect.any(Number), "\"EngineBots\"", 1_700_000_000_000n,
      );
      expect(useDraftStore.getState()).toMatchObject({
        runtime: { kind: "local-fifo", owner: 11 },
        selectedSet: "custom-cube",
      });
    });

    it("refuses_a_start_whose_view_carries_no_session_identity", async () => {
      // The legacy view: the one shape the identity check refuses.
      wasm.start_quick_draft.mockReturnValue({ owner: 11, view: view([]) });

      await expect(useDraftStore.getState().startDraft("pool", "TST", "Test", 2))
        .rejects.toThrow(i18n.t("draft:run.startUnavailable"));

      expect(wasm.start_quick_draft).toHaveBeenCalledOnce();
      expect(useDraftStore.getState()).toMatchObject({ runtime: null, view: null, draftId: null });
      await settleTimers();
      expect(persistence.persistQuickDraftSnapshot).not.toHaveBeenCalled();
    });

    it("keeps_a_sealed_start_on_the_legacy_runtime", async () => {
      // A drafting desire computed for Sealed would load the catalog.
      useLlmStore.setState({ draftEnabled: true });
      wasm.start_sealed_draft.mockReturnValue({ ...view([]), kind: "Sealed", status: "Deckbuilding" });

      await useDraftStore.getState().startSealedDraft("pool", "TST", "Test", 2);

      expect(wasm.start_sealed_draft).toHaveBeenCalledExactlyOnceWith("pool", 2, expect.any(Number));
      expect(useDraftStore.getState()).toMatchObject({
        runtime: { kind: "legacy" },
        localFifoSessionId: null,
        phase: "opening",
      });
      expect(loadProviderCatalog).not.toHaveBeenCalled();
      expect(wasm.start_quick_draft).not.toHaveBeenCalled();
    });

    it("dispatches_a_started_drafts_pick_through_its_owner_and_prompt", async () => {
      await startFifoQuick(3);
      wasm.local_fifo_select.mockReturnValue(fifoView({
        sessionId: STARTED_SESSION_ID, pool: [card("pk-a")], promptGeneration: 4,
      }));

      await expect(useDraftStore.getState().pickCard("pk-a")).resolves.toEqual({ status: "acknowledged" });

      expect(wasm.local_fifo_select).toHaveBeenCalledExactlyOnceWith(11, expect.any(String), 1_700_000_000_000n);
      expect(localFifoSelection(0).prompt_id).toEqual({ session_id: STARTED_SESSION_ID, seat: 0, generation: 3 });
      expect(wasm.submit_pick).not.toHaveBeenCalled();
    });
  });
});

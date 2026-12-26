import { beforeEach, describe, expect, it, vi } from "vitest";

const idb = vi.hoisted(() => {
  const records = new Map<string, unknown>();
  let transactionCount = 0;
  const storeFn = vi.fn(
    <T,>(_mode: IDBTransactionMode, callback: (objectStore: IDBObjectStore) => T | Promise<T>): Promise<T> => {
      transactionCount += 1;
      const pendingWrites: Array<() => void> = [];
      const tx = {
        error: null as DOMException | null,
        oncomplete: null as (() => void) | null,
        onabort: null as (() => void) | null,
        onerror: null as (() => void) | null,
        abort: () => {
          pendingWrites.length = 0;
          tx.onabort?.();
        },
      };
      let pendingReads = 0;
      let completed = false;
      const objectStore = {
        transaction: tx,
        get: (key: string) => {
          pendingReads += 1;
          const req = {
            result: records.get(key),
            error: null as DOMException | null,
            onsuccess: null as (() => void) | null,
            onerror: null as (() => void) | null,
          };
          queueMicrotask(() => {
            req.onsuccess?.();
            pendingReads -= 1;
            if (pendingReads === 0 && !completed) {
              completed = true;
              if (pendingWrites.length > 0) {
                for (const write of pendingWrites) write();
              }
              tx.oncomplete?.();
            }
          });
          return req;
        },
        put: (value: unknown, key: string) => {
          pendingWrites.push(() => { records.set(key, value); });
        },
        delete: (key: string) => {
          pendingWrites.push(() => { records.delete(key); });
        },
      };
      return Promise.resolve(callback(objectStore as unknown as IDBObjectStore));
    },
  );
  return {
    records,
    storeFn,
    getTransactionCount: () => transactionCount,
    resetTransactionCount: () => { transactionCount = 0; },
    del: vi.fn(async (key: string) => { records.delete(key); }),
    get: vi.fn(async (key: string) => records.get(key)),
    set: vi.fn(async (key: string, value: unknown) => { records.set(key, value); }),
  };
});

vi.mock("idb-keyval", () => ({ del: idb.del, get: idb.get, set: idb.set }));
vi.mock("../draftPersistence", () => ({ getDraftStore: () => idb.storeFn }));

import {
  drainQuickDraftPersistence,
  inspectActiveQuickDraftLifecycle,
  loadActiveQuickDraft,
  loadDraftRun,
  type DraftRunState,
  loadQuickDraftSession,
  persistDraftDeckRevision,
  persistQuickDraftSnapshot,
  publishInitialDraftMatch,
  publishStagedDraftMatch,
  recordDraftMatchResult,
  saveDraftRun,
  saveQuickDraftSession,
} from "../quickDraftPersistence";
import { ACTIVE_QUICK_DRAFT_KEY, DRAFT_RUN_KEY_PREFIX, QUICK_DRAFT_KEY_PREFIX } from "../../constants/storage";
import { EMPTY_DRAFT_POOL_GROUPS, type DraftCardInstance, type DraftPoolGroups } from "../../adapter/draft-adapter";
import {
  createDraftWorkspaceState,
  deliveredGroupsProjection,
  moveWorkspaceInstance,
  rebuildWorkspaceZone,
  resolveWorkspacePickPlacement,
  NO_DECK_ONLY_IDS,
} from "../../components/draft/workspace/workspacePlacement";
import type { DraftBoardPreferences } from "../../components/draft/workspace/workspacePreferences";

const uiState = {
  phase: "deckbuilding" as const,
  mainDeck: ["Spell"],
  landCounts: { Island: 2 },
  poolSortMode: "color" as const,
  poolPanelOpen: true,
};

describe("quick draft persistence coordinator", () => {
  beforeEach(async () => {
    await drainQuickDraftPersistence();
    idb.records.clear();
    idb.resetTransactionCount();
    vi.clearAllMocks();
    localStorage.clear();
    sessionStorage.clear();
  });

  it("recovers the queue after a strict save rejection", async () => {
    idb.set.mockRejectedValueOnce(new Error("write failed"));
    await expect(saveQuickDraftSession("failed", "{}", uiState)).rejects.toThrow("write failed");

    await expect(saveDraftRun("next", {
      format: "single",
      results: [],
      playerDeck: [],
      opponentDeck: [],
      usedBotSeats: [],
    })).resolves.toBeUndefined();
    expect(idb.records.has(`${DRAFT_RUN_KEY_PREFIX}next`)).toBe(true);
  });

  it.each([
    { playerMainPrintings: undefined },
    { playerMainPrintings: [] },
    { playerMainPrintings: [{
      section: "main_deck", name: "Walking Corpse", count: 1,
      printing: { set_code: "ISD", collector_number: "126", finish: { foil: "standard" } },
    }] },
  ] satisfies Array<Pick<DraftRunState, "playerMainPrintings">>)(
    "keeps the accepted player sidecar's presence and rows across a result write (%j)",
    async ({ playerMainPrintings }) => {
      const draftId = "accepted";
      const gameId = "first";
      const meta = { id: draftId, setCode: "ISD", difficulty: 2, phase: "playing" as const, pickCount: 4,
        updatedAt: Date.now(), currentGameId: gameId };
      const run: DraftRunState = {
        format: "run", results: [], playerDeck: ["Walking Corpse"], opponentDeck: ["Forest"],
        usedBotSeats: [1], lastOpponentSeat: 1,
        activeMatch: { draftId, gameId, format: "run", resultCountAtLaunch: 0, botSeat: 1, opponentDeck: ["Forest"] },
        ...(playerMainPrintings === undefined ? {} : { playerMainPrintings }),
      };
      localStorage.setItem(ACTIVE_QUICK_DRAFT_KEY, JSON.stringify(meta));
      await saveDraftRun(draftId, run);
      await recordDraftMatchResult({ draftId, gameId, result: "win", makeMeta: () => meta });
      const saved = await loadDraftRun(draftId);
      expect(saved?.results).toEqual([{ gameId, result: "win" }]);
      expect(Object.hasOwn(saved!, "playerMainPrintings")).toBe(playerMainPrintings !== undefined);
      expect(saved?.playerMainPrintings).toEqual(playerMainPrintings);
    },
  );

  describe("persistDraftDeckRevision", () => {
    const baseRun: DraftRunState = {
      format: "run",
      results: [{ gameId: "g1", result: "win" }],
      playerDeck: ["Original"],
      opponentDeck: ["Opponent"],
      usedBotSeats: [1],
      lastOpponentSeat: 1,
      min_deck_size: 40,
    };
    const revisedDeck = { playerDeck: ["Revised"], companion: null };
    const revision = {
      draftId: "revised",
      sessionJson: "revised-session",
      snapshot: uiState,
      deck: revisedDeck,
      makeMeta: (run: DraftRunState | null) => ({
        id: "revised",
        setCode: "TST",
        difficulty: 2,
        phase: (run ? "playing" : "launching") as "playing" | "launching",
        pickCount: 1,
        updatedAt: Date.now(),
      }),
    };

    it("checks the current run and updates only deck fields in one readwrite transaction", async () => {
      await saveQuickDraftSession("revised", "original-session", uiState);
      // Storage has an extra non-deck field (`booster_pack_pool`) that the captured copy did not mutate.
      const storedRun: DraftRunState = { ...baseRun, booster_pack_pool: ["CubeCard"] };
      await saveDraftRun("revised", storedRun);

      const outcome = await persistDraftDeckRevision({ ...revision, expectedRun: baseRun });
      expect(idb.getTransactionCount()).toBe(1);
      expect(outcome).toEqual({
        status: "saved",
        run: { ...storedRun, playerDeck: ["Revised"], companion: null },
        deckRevision: 1,
      });
      expect(await loadDraftRun("revised")).toEqual({ ...storedRun, playerDeck: ["Revised"], companion: null });
      expect((await loadQuickDraftSession("revised"))?.sessionJson).toBe("revised-session");
      expect(loadActiveQuickDraft()?.phase).toBe("playing");
    });

    it("refuses a stale edit when another tab launched a pending match", async () => {
      await saveQuickDraftSession("revised", "original-session", uiState);
      const otherTabRun: DraftRunState = {
        ...baseRun,
        usedBotSeats: [1, 2],
        lastOpponentSeat: 2,
        activeMatch: {
          draftId: "revised", gameId: "g2", format: "run", resultCountAtLaunch: 1,
          botSeat: 2, opponentDeck: ["Opponent 2"],
        },
      };
      await saveDraftRun("revised", otherTabRun);

      const outcome = await persistDraftDeckRevision({ ...revision, expectedRun: baseRun });
      expect(outcome).toEqual({ status: "conflict", reason: "pending-match", currentRun: otherTabRun });
      expect(await loadDraftRun("revised")).toEqual(otherTabRun);
      expect((await loadQuickDraftSession("revised"))?.sessionJson).toBe("original-session");
    });

    it("refuses a stale edit when another tab recorded a match result or used another opponent", async () => {
      await saveQuickDraftSession("revised", "original-session", uiState);
      const settledInOtherTab: DraftRunState = {
        ...baseRun,
        results: [...baseRun.results, { gameId: "g2", result: "loss" }],
        usedBotSeats: [1, 2],
        lastOpponentSeat: 2,
      };
      await saveDraftRun("revised", settledInOtherTab);

      const outcome = await persistDraftDeckRevision({ ...revision, expectedRun: baseRun });
      expect(outcome).toEqual({ status: "conflict", reason: "stale-run", currentRun: settledInOtherTab });
      expect(await loadDraftRun("revised")).toEqual(settledInOtherTab);
      expect((await loadQuickDraftSession("revised"))?.sessionJson).toBe("original-session");
    });

    it("refuses a pre-match edit when another tab already started the run", async () => {
      await saveQuickDraftSession("revised", "original-session", uiState);
      const startedInOtherTab: DraftRunState = {
        ...baseRun,
        results: [],
        usedBotSeats: [1],
        activeMatch: {
          draftId: "revised", gameId: "g1", format: "run", resultCountAtLaunch: 0,
          botSeat: 1, opponentDeck: ["Opponent"],
        },
      };
      await saveDraftRun("revised", startedInOtherTab);

      const outcome = await persistDraftDeckRevision({ ...revision, expectedRun: null });
      expect(outcome).toEqual({ status: "conflict", reason: "pending-match", currentRun: startedInOtherTab });
      expect(await loadDraftRun("revised")).toEqual(startedInOtherTab);
      expect((await loadQuickDraftSession("revised"))?.sessionJson).toBe("original-session");
    });

    it("drops an abandoned pre-match artifact with no active match or history atomically", async () => {
      await saveDraftRun("revised", { ...baseRun, results: [], usedBotSeats: [], playerDeck: ["Old"] });
      const outcome = await persistDraftDeckRevision({ ...revision, expectedRun: null });
      expect(outcome).toEqual({ status: "saved", run: null, deckRevision: 1 });
      expect(await loadDraftRun("revised")).toBeNull();
      expect((await loadQuickDraftSession("revised"))?.sessionJson).toBe("revised-session");
      expect((await loadQuickDraftSession("revised"))?.deckRevision).toBe(1);
    });

    it("refuses a stale deck revision when another tab already bumped deckRevision", async () => {
      await saveQuickDraftSession("revised", "original-session", uiState);
      await saveDraftRun("revised", baseRun);
      const tabB = await persistDraftDeckRevision({
        ...revision,
        sessionJson: "tab-b-session",
        deck: { playerDeck: ["Tab B Deck"], companion: null },
        expectedRun: baseRun,
        expectedDeckRevision: 0,
      });
      expect(tabB).toMatchObject({ status: "saved", deckRevision: 1 });

      const tabA = await persistDraftDeckRevision({
        ...revision,
        sessionJson: "tab-a-stale-session",
        deck: { playerDeck: ["Tab A Stale"], companion: null },
        expectedRun: baseRun,
        expectedDeckRevision: 0,
      });
      expect(tabA).toEqual({
        status: "conflict",
        reason: "stale-session",
        currentRun: { ...baseRun, playerDeck: ["Tab B Deck"], companion: null },
      });
      expect((await loadQuickDraftSession("revised"))?.sessionJson).toBe("tab-b-session");
      expect((await loadDraftRun("revised"))?.playerDeck).toEqual(["Tab B Deck"]);
    });

    it("guards launching snapshots against a started run or newer deckRevision from another tab", async () => {
      const launchingMeta = {
        id: "revised",
        setCode: "TST",
        difficulty: 2,
        phase: "launching" as const,
        pickCount: 1,
        updatedAt: Date.now(),
      };
      const playingMeta = {
        ...launchingMeta,
        phase: "playing" as const,
        currentGameId: "g1",
      };
      // Tab B saves revision 1 and starts match 1.
      await saveQuickDraftSession("revised", "tab-b-session", { ...uiState, phase: "launching", deckRevision: 1 });
      localStorage.setItem(ACTIVE_QUICK_DRAFT_KEY, JSON.stringify(playingMeta));
      const stagedRun: DraftRunState = {
        ...baseRun,
        results: [],
        playerDeck: ["Tab B Deck"],
        activeMatch: {
          draftId: "revised", gameId: "g1", format: "run", resultCountAtLaunch: 0,
          botSeat: 1, opponentDeck: ["Opponent"],
        },
      };
      await saveDraftRun("revised", stagedRun);

      // Stale Tab A attempts a launching snapshot write: must be rejected atomically without touching IDB or meta.
      await persistQuickDraftSnapshot(
        "revised",
        "tab-a-stale-session",
        { ...uiState, phase: "launching", deckRevision: 0, expectedDeckRevision: 0, rejectIfRunStarted: true },
        launchingMeta,
      );
      expect((await loadQuickDraftSession("revised"))?.sessionJson).toBe("tab-b-session");
      expect(loadActiveQuickDraft()?.phase).toBe("playing");
      expect(loadActiveQuickDraft()?.currentGameId).toBe("g1");

      // Even before match 1 starts (no run yet), a stale expectedDeckRevision must not clobber Tab B's revision.
      idb.records.delete(`${DRAFT_RUN_KEY_PREFIX}revised`);
      localStorage.setItem(ACTIVE_QUICK_DRAFT_KEY, JSON.stringify({ ...launchingMeta, updatedAt: 9999999999999 }));
      await persistQuickDraftSnapshot(
        "revised",
        "tab-a-stale-session",
        { ...uiState, phase: "launching", deckRevision: 0, expectedDeckRevision: 0, rejectIfRunStarted: true },
        { ...launchingMeta, updatedAt: 1111111111111 },
      );
      expect((await loadQuickDraftSession("revised"))?.sessionJson).toBe("tab-b-session");
      expect(loadActiveQuickDraft()?.updatedAt).toBe(9999999999999);
    });
  });

  describe("match publication guards a newer deck revision", () => {
    const draftId = "revised";
    const baseRun: DraftRunState = {
      format: "run",
      results: [],
      playerDeck: ["Original"],
      opponentDeck: ["Opponent"],
      usedBotSeats: [1],
      lastOpponentSeat: 1,
      min_deck_size: 40,
    };
    const payload = {
      player: { main_deck: ["Original"], sideboard: [], commander: [], companion: [] },
      opponent: { main_deck: ["Opponent"], sideboard: [], commander: [], companion: [] },
      ai_decks: [],
    };
    const meta = {
      id: draftId,
      setCode: "TST",
      difficulty: 2,
      phase: "playing" as const,
      pickCount: 1,
      updatedAt: Date.now(),
    };
    const snapshot = (phase: "launching" | "playing", deckRevision: number, expectedDeckRevision?: number) => ({
      phase,
      mainDeck: ["Original"],
      landCounts: {},
      poolSortMode: "color" as const,
      poolPanelOpen: true,
      deckRevision,
      ...(expectedDeckRevision === undefined ? {} : { expectedDeckRevision }),
    });

    it("publishInitialDraftMatch refuses to overwrite a newer saved revision (two-tab Start Match)", async () => {
      // Tab B already committed revision 1; no durable run exists yet.
      await saveQuickDraftSession(draftId, "tab-b-session", { ...uiState, deckRevision: 1 });

      const run = {
        ...baseRun,
        activeMatch: {
          draftId, gameId: "g1", format: "run", resultCountAtLaunch: 0,
          botSeat: 1, opponentDeck: ["Opponent"],
        },
      };
      await expect(
        publishInitialDraftMatch({
          draftId,
          sessionJson: "tab-a-stale-session",
          snapshot: snapshot("launching", 0, 0),
          run,
          gameId: "g1",
          payload,
          meta,
        }),
      ).rejects.toThrow("could not be started");
      // The session and run were never written: Tab B's revision survives.
      expect((await loadQuickDraftSession(draftId))?.sessionJson).toBe("tab-b-session");
      expect((await loadQuickDraftSession(draftId))?.deckRevision).toBe(1);
      expect(await loadDraftRun(draftId)).toBeNull();
      // No payload was published for a rejected launch.
      expect(sessionStorage.getItem("phase:draft-deck:g1")).toBeNull();
    });

    it("publishStagedDraftMatch refuses to overwrite a newer saved revision (two-tab Next Match)", async () => {
      // Tab B already committed revision 1 alongside a durable run.
      await saveQuickDraftSession(draftId, "tab-b-session", { ...uiState, deckRevision: 1 });
      await saveDraftRun(draftId, { ...baseRun });

      const run = {
        ...baseRun,
        activeMatch: {
          draftId, gameId: "g2", format: "run", resultCountAtLaunch: 0,
          botSeat: 1, opponentDeck: ["Opponent"],
        },
      };
      await expect(
        publishStagedDraftMatch({
          draftId,
          sessionJson: "tab-a-stale-session",
          snapshot: snapshot("playing", 0, 0),
          run,
          gameId: "g2",
          payload,
          meta,
        }),
      ).rejects.toThrow("could not be started");
      expect((await loadQuickDraftSession(draftId))?.sessionJson).toBe("tab-b-session");
      expect((await loadDraftRun(draftId))?.playerDeck).toEqual(["Original"]);
      expect(sessionStorage.getItem("phase:draft-deck:g2")).toBeNull();
    });

    it("publishStagedDraftMatch saves the session and run together once the revision matches", async () => {
      await saveQuickDraftSession(draftId, "original-session", { ...uiState, deckRevision: 0 });
      await saveDraftRun(draftId, baseRun);

      const run = {
        ...baseRun,
        activeMatch: {
          draftId, gameId: "g3", format: "run", resultCountAtLaunch: 0,
          botSeat: 1, opponentDeck: ["Opponent"],
        },
      };
      await publishStagedDraftMatch({
        draftId,
        sessionJson: "accepted-session",
        snapshot: snapshot("playing", 0, 0),
        run,
        gameId: "g3",
        payload,
        meta,
      });
      // One atomic transaction wrote session + run + meta.
      expect(idb.getTransactionCount()).toBe(1);
      expect((await loadQuickDraftSession(draftId))?.sessionJson).toBe("accepted-session");
      expect((await loadQuickDraftSession(draftId))?.deckRevision).toBe(0);
      expect((await loadDraftRun(draftId))?.activeMatch?.gameId).toBe("g3");
      expect(sessionStorage.getItem("phase:draft-deck:g3")).toEqual(JSON.stringify(payload));
      expect(loadActiveQuickDraft()?.phase).toBe("playing");
    });
  });

  it("keeps expired records during the synchronous compatibility read", async () => {
    const meta = {
      id: "expired",
      setCode: "TST",
      difficulty: 2,
      phase: "drafting" as const,
      pickCount: 3,
      updatedAt: Date.now() - 25 * 60 * 60 * 1000,
    };
    localStorage.setItem(ACTIVE_QUICK_DRAFT_KEY, JSON.stringify(meta));
    idb.records.set(`${QUICK_DRAFT_KEY_PREFIX}expired`, { session: true });
    idb.records.set(`${DRAFT_RUN_KEY_PREFIX}expired`, { run: true });

    expect(loadActiveQuickDraft()).toBeNull();
    expect(localStorage.getItem(ACTIVE_QUICK_DRAFT_KEY)).toBe(JSON.stringify(meta));
    expect(idb.records.has(`${QUICK_DRAFT_KEY_PREFIX}expired`)).toBe(true);
    expect(idb.records.has(`${DRAFT_RUN_KEY_PREFIX}expired`)).toBe(true);
    expect(idb.del).not.toHaveBeenCalled();

    await expect(inspectActiveQuickDraftLifecycle("inspect")).resolves.toBeNull();
    expect(idb.del.mock.calls.map(([key]) => key)).toEqual([
      `${QUICK_DRAFT_KEY_PREFIX}expired`,
      `${DRAFT_RUN_KEY_PREFIX}expired`,
    ]);
    expect(localStorage.getItem(ACTIVE_QUICK_DRAFT_KEY)).toBeNull();
  });

  it("does not let cleanup delete newer metadata", async () => {
    const expired = {
      id: "expired",
      setCode: "OLD",
      difficulty: 2,
      phase: "drafting" as const,
      pickCount: 0,
      updatedAt: Date.now() - 25 * 60 * 60 * 1000,
    };
    const replacement = { ...expired, id: "new", setCode: "NEW", updatedAt: Date.now() };
    localStorage.setItem(ACTIVE_QUICK_DRAFT_KEY, JSON.stringify(expired));
    idb.del.mockImplementationOnce(async () => {
      localStorage.setItem(ACTIVE_QUICK_DRAFT_KEY, JSON.stringify(replacement));
    });

    await inspectActiveQuickDraftLifecycle("inspect");
    expect(JSON.parse(localStorage.getItem(ACTIVE_QUICK_DRAFT_KEY) ?? "null")).toEqual(replacement);
  });

  it("round_trips_workspace_and_reads_legacy_main_deck_snapshots", async () => {
    const workspace = {
      ...createDraftWorkspaceState(),
      placements: {
        card: { zone: "sideboard" as const, row: 1, column: 2, order: 3 },
      },
      virtualBasics: [{ instanceId: "basic", name: "Island" }],
    };
    await saveQuickDraftSession("workspace", "session", { ...uiState, workspace });
    await expect(loadQuickDraftSession("workspace")).resolves.toMatchObject({
      sessionJson: "session",
      mainDeck: ["Spell"],
      workspace,
    });

    await saveQuickDraftSession("legacy", "legacy-session", uiState);
    await expect(loadQuickDraftSession("legacy")).resolves.toMatchObject({
      sessionJson: "legacy-session",
      mainDeck: ["Spell"],
      workspace: null,
    });
  });

  it("returns a sideboarded card to its sorted deck column after reload", async () => {
    const pool: DraftCardInstance[] = [
      { instance_id: "pacifism", name: "Pacifism", set_code: "M20", collector_number: "32",
        rarity: "common", colors: ["W"], cmc: 2, type_line: "Enchantment — Aura" },
      { instance_id: "satyr", name: "Satyr Enchanter", set_code: "M19", collector_number: "223",
        rarity: "uncommon", colors: ["G", "W"], cmc: 3, type_line: "Creature — Satyr Druid" },
      { instance_id: "manalith", name: "Manalith", set_code: "M19", collector_number: "239",
        rarity: "common", colors: [], cmc: 3, type_line: "Artifact" },
    ];
    const [pacifism, satyr, manalith] = pool;
    const kinds = ["white", "multicolor", "colorless"] as const;
    const poolGroups: DraftPoolGroups = {
      ...EMPTY_DRAFT_POOL_GROUPS,
      color_groups: pool.map((card, index) => ({
        kind: kinds[index], total: 1, cards: [{ card, count: 1, instance_ids: [card.instance_id] }],
      })),
    };
    const preferences: DraftBoardPreferences = { sort: "color", order: "none", columnCount: 2, rows: "one", showHeaders: true };
    const initial = {
      ...createDraftWorkspaceState(),
      placements: Object.fromEntries(pool.map(({ instance_id }, order) => [
        instance_id, { zone: "deck" as const, row: 0, column: 0, order },
      ])),
    };
    const sorted = rebuildWorkspaceZone(
      initial, "deck", pool, poolGroups, preferences, deliveredGroupsProjection("color", poolGroups),
    );
    expect(pool.map(({ instance_id }) => sorted.placements[instance_id].column)).toEqual([0, 1, 1]);

    const workspace = moveWorkspaceInstance(
      sorted, pool, poolGroups, { deck: preferences, sideboard: preferences }, manalith.instance_id,
      { zone: "sideboard", column: 0, beforeInstanceId: null }, NO_DECK_ONLY_IDS,
    );
    expect(workspace.placements[manalith.instance_id].zone).toBe("sideboard");
    expect(resolveWorkspacePickPlacement(manalith, "deck", pool, poolGroups, workspace, preferences).column)
      .toBe(1);
    await saveQuickDraftSession("sorted", "session", { ...uiState, workspace });

    // Reload starts with fresh placement code and the workspace read from storage.
    vi.resetModules();
    const { resolveWorkspacePickPlacement: resolveAfterReload } = await import(
      "../../components/draft/workspace/workspacePlacement"
    );
    const restored = (await loadQuickDraftSession("sorted"))?.workspace;
    expect(restored?.placements[pacifism.instance_id].column).toBe(0);
    expect(restored?.placements[satyr.instance_id].column).toBe(1);
    expect(resolveAfterReload(manalith, "deck", pool, poolGroups, restored!, preferences).column).toBe(1);
  });

  it("uses the canonical workspace validator when loading persisted state", async () => {
    idb.records.set(`${QUICK_DRAFT_KEY_PREFIX}invalid-workspace`, {
      compressedSessionJson: new TextEncoder().encode("session").buffer,
      compressed: false,
      mainDeck: ["Spell"],
      landCounts: {},
      poolSortMode: "color",
      poolPanelOpen: true,
      workspace: {
        schemaVersion: 1,
        placements: { card: { zone: "deck", row: 2, column: 0, order: 0 } },
        virtualBasics: [],
      },
    });

    await expect(loadQuickDraftSession("invalid-workspace")).resolves.toMatchObject({
      sessionJson: "session",
      workspace: null,
    });
  });

  it.each([false, true].flatMap((duplicate) => [false, true].map((bound) => ({ duplicate, bound }))))(
    "retains the selected seat through result removal (duplicate=$duplicate, bound=$bound)", async ({ duplicate, bound }) => {
    const run: DraftRunState = {
      format: "run", playerDeck: ["Player"], opponentDeck: ["Latest Bot"], usedBotSeats: [1, 4],
      ...(bound ? { lastOpponentSeat: 1 } : {}),
      draft_set_codes: ["opaque+token", "CaseToken", "opaque+token"],
      results: duplicate ? [{ gameId: "game", result: "draw" }] : [],
      activeMatch: { draftId: "draft", gameId: "game", format: "run", resultCountAtLaunch: 0,
        botSeat: 1, opponentDeck: ["Latest Bot"] },
    };
    await saveDraftRun("draft", run);
    const makeMeta = () => ({ id: "draft", setCode: "DISPLAY+ONLY", difficulty: 2,
      phase: "playing" as const, pickCount: 1, updatedAt: Date.now() });
    const result = await recordDraftMatchResult({ draftId: "draft", gameId: "game", result: "draw", makeMeta });
    expect(result?.run).toMatchObject({ lastOpponentSeat: 1, draft_set_codes: run.draft_set_codes,
      results: [{ gameId: "game", result: "draw" }], opponentDeck: ["Latest Bot"] });
    expect(result?.run.activeMatch).toBeUndefined();
    await expect(loadDraftRun("draft")).resolves.toEqual(result?.run);
    expect(idb.set).toHaveBeenCalledTimes(2);
    await recordDraftMatchResult({ draftId: "draft", gameId: "game", result: "draw", makeMeta });
    expect(idb.set).toHaveBeenCalledTimes(2);
  });

  it.each(["draft", "deck", "seat", "finish"])("does not infer a legacy seat from a mismatching stage %s", async (mismatch) => {
    const opponentDeck = ["Walking Corpse"];
    const row = { section: "main_deck" as const, name: "Walking Corpse", count: 1,
      printing: { set_code: "ISD", collector_number: "126" } };
    const run: DraftRunState = { format: "run", results: [], playerDeck: ["Player"],
      opponentDeck, usedBotSeats: [1, 4], opponentMainPrintings: [row],
      activeMatch: { draftId: mismatch === "draft" ? "other" : "draft", gameId: "game",
        format: "run", resultCountAtLaunch: 0, botSeat: mismatch === "seat" ? 7 : 4,
        opponentDeck: mismatch === "deck" ? ["Forest"] : opponentDeck,
        opponentMainPrintings: mismatch === "finish"
          ? [{ ...row, printing: { ...row.printing, finish: { foil: "standard" } } }] : [row] } };
    await saveDraftRun("draft", run);
    const result = await recordDraftMatchResult({ draftId: "draft", gameId: "game", result: "draw",
      makeMeta: () => ({ id: "draft", setCode: "TST", difficulty: 2, phase: "playing", pickCount: 0, updatedAt: Date.now() }) });
    expect(result?.run.lastOpponentSeat).toBeUndefined();
    expect(result?.run.results).toHaveLength(1);
  });

  it("repairs metadata and clears a matching stage on duplicate result", async () => {
    idb.records.set(`${DRAFT_RUN_KEY_PREFIX}draft`, {
      format: "single",
      results: [{ gameId: "game", result: "win" }],
      playerDeck: ["Player"],
      opponentDeck: ["Opponent"],
      usedBotSeats: [1],
      activeMatch: {
        draftId: "draft",
        gameId: "game",
        format: "single",
        resultCountAtLaunch: 0,
        botSeat: 1,
        opponentDeck: ["Opponent"],
      },
    });

    const result = await recordDraftMatchResult({
      draftId: "draft",
      gameId: "game",
      result: "win",
      makeMeta: () => ({
        id: "draft", setCode: "TST", difficulty: 2, phase: "complete",
        pickCount: 1, updatedAt: Date.now(),
      }),
    });

    expect(result?.run.activeMatch).toBeUndefined();
    expect(idb.records.get(`${DRAFT_RUN_KEY_PREFIX}draft`)).not.toHaveProperty("activeMatch");
    expect(loadActiveQuickDraft()?.phase).toBe("complete");
  });

  it.each([7, ""])("round_trips_a_declared_local_identity_and_cleans_a_malformed_one (%j)", async (malformed) => {
    const meta = {
      id: "fifo",
      setCode: "TST",
      difficulty: 3,
      phase: "drafting" as const,
      pickCount: 0,
      updatedAt: Date.now(),
    };
    const declared = { ...meta, localFifoSessionId: "local-0123456789abcdef" };
    localStorage.setItem(ACTIVE_QUICK_DRAFT_KEY, JSON.stringify(declared));
    await expect(inspectActiveQuickDraftLifecycle("inspect")).resolves.toEqual(declared);
    expect(localStorage.getItem(ACTIVE_QUICK_DRAFT_KEY)).toBe(JSON.stringify(declared));

    localStorage.setItem(ACTIVE_QUICK_DRAFT_KEY, JSON.stringify({ ...meta, localFifoSessionId: malformed }));
    await expect(inspectActiveQuickDraftLifecycle("inspect")).resolves.toBeNull();
    expect(localStorage.getItem(ACTIVE_QUICK_DRAFT_KEY)).toBeNull();
  });
});

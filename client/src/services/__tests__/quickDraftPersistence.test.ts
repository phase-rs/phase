import { beforeEach, describe, expect, it, vi } from "vitest";

const idb = vi.hoisted(() => {
  const records = new Map<string, unknown>();
  return {
    records,
    del: vi.fn(async (key: string) => { records.delete(key); }),
    get: vi.fn(async (key: string) => records.get(key)),
    set: vi.fn(async (key: string, value: unknown) => { records.set(key, value); }),
    setMany: vi.fn(async (entries: [string, unknown][]) => {
      for (const [key, value] of entries) records.set(key, value);
    }),
  };
});

vi.mock("idb-keyval", () => ({ del: idb.del, get: idb.get, set: idb.set, setMany: idb.setMany }));
vi.mock("../draftPersistence", () => ({ getDraftStore: () => ({}) }));

import {
  drainQuickDraftPersistence,
  inspectActiveQuickDraftLifecycle,
  loadActiveQuickDraft,
  loadDraftRun,
  type DraftRunState,
  loadQuickDraftSession,
  persistDraftDeckRevision,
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
    const run: DraftRunState = {
      format: "run", results: [{ gameId: "g1", result: "win" }], playerDeck: ["Revised"],
      opponentDeck: ["Opponent"], usedBotSeats: [1],
    };
    const revision = {
      draftId: "revised", sessionJson: "revised-session", snapshot: uiState,
      meta: { id: "revised", setCode: "TST", difficulty: 2, phase: "playing" as const, pickCount: 1, updatedAt: Date.now() },
    };

    it("writes the session and its run in one transaction", async () => {
      await persistDraftDeckRevision({ ...revision, run });
      expect(idb.setMany).toHaveBeenCalledOnce();
      expect(await loadDraftRun("revised")).toEqual(run);
      expect((await loadQuickDraftSession("revised"))?.sessionJson).toBe("revised-session");
      expect(loadActiveQuickDraft()?.phase).toBe("playing");
    });

    it("drops a launch that never started, whose deck was replaced", async () => {
      await saveDraftRun("revised", { ...run, results: [], playerDeck: ["Old"] });
      await persistDraftDeckRevision({ ...revision, run: null });
      expect(await loadDraftRun("revised")).toBeNull();
      expect((await loadQuickDraftSession("revised"))?.sessionJson).toBe("revised-session");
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

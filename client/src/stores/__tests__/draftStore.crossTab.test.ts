/**
 * Two tabs on one local draft. Each tab is its own instance of the store and of
 * the persistence service, and nothing between the store's actions and storage
 * is mocked: IndexedDB is `fake-indexeddb`, and local and session storage are
 * jsdom's. Only the draft engine and the deck format gate are stand-ins.
 */
import "fake-indexeddb/auto";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { DraftCardInstance, DraftPlayerView } from "../../adapter/draft-adapter";
import { createDraftWorkspaceState } from "../../components/draft/workspace/workspacePlacement";
import type * as Persistence from "../../services/quickDraftPersistence";
import {
  planWorkspaceSuggestionFake,
  resolveDeckRegistrationFake,
  resolveWorkspacePolicyFake,
} from "../../test/helpers/draftWorkspaceEngineFake";
import type * as DraftStoreModule from "../draftStore";

type TabName = "A" | "B";

/** Each tab's engine session: the deck it accepted last. `active` is the tab whose code runs. */
const engine = vi.hoisted(() => ({
  active: "A" as "A" | "B",
  decks: { A: null, B: null } as Record<"A" | "B", string[] | null>,
  importError: null as Error | null,
}));

const wasm = vi.hoisted(() => ({
  default: vi.fn(async () => undefined),
  load_card_database: vi.fn(() => 0),
  set_draft_pick_enhancements: vi.fn(),
  import_draft_session: vi.fn(),
  export_draft_session: vi.fn(),
  submit_deck: vi.fn(),
  get_bot_deck: vi.fn(),
  booster_pack_pool_for_game: vi.fn(() => null),
  resolve_workspace_policy: vi.fn(),
  plan_workspace_suggestion: vi.fn(),
  resolve_deck_registration: vi.fn(),
}));

const formatGate = vi.hoisted(() => ({ evaluate: vi.fn() }));

vi.mock("@wasm/draft", () => wasm);
vi.mock("../../adapter/wasm-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../adapter/wasm-adapter")>(),
  getSharedAdapter: () => ({ evaluateDeckFormatGate: formatGate.evaluate }),
}));
vi.mock("../../services/llm/catalog", () => ({ loadProviderCatalog: vi.fn(async () => []) }));
vi.mock("../../services/draftDeckAutosave", () => ({ autosaveDraftDeck: vi.fn(async () => undefined) }));

const DECK_A = ["Forest"];
const DECK_B = ["Forest", "Elf"];

function card(instanceId: string, name: string): DraftCardInstance {
  return {
    instance_id: instanceId, name, set_code: "TST", collector_number: instanceId,
    rarity: "common", colors: [], cmc: 1, type_line: "Card",
  };
}

function engineView(deck: string[] | null): DraftPlayerView {
  return {
    status: deck === null ? "Deckbuilding" : "Complete",
    deck_submission_open: true,
    ...(deck === null ? {} : { submitted_main_deck: deck }),
    kind: "Quick",
    launch_capability: "None",
    distribution: "PickAndPass",
    commanders_required: 0,
    pool: [card("forest", "Forest"), card("elf", "Elf")],
    current_pack: [],
    draft_effects: [],
    pool_groups: {
      color_groups: [], type_groups: [], cmc_groups: [], rarity_groups: [],
      type_filter_options: [], color_filter_options: [],
      color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
      workspace_capabilities: { rarity_group_order: null },
      workspace_row_classification: { creature_instance_ids: [], noncreature_instance_ids: [] },
    },
    seats: [1, 2, 3].map((seat_index) => ({
      seat_index, display_name: `Bot ${seat_index}`, is_bot: true,
      connected: true, has_submitted_deck: true, pick_status: "NotDrafting",
      active_pack_count: 0, drafted_card_count: 0, face_up_draft_cards: [],
    })),
    current_pack_number: 3, pick_number: 14, pass_direction: "Left", cards_per_pack: 14,
    required_pick_count: 0, pick_selection_mode: "Direct", pick_steps_per_pack: 14, pack_count: 3,
    min_deck_size: 40, addable_cards: [], timer_remaining_ms: null, standings: [], current_round: 0,
    next_pairing_round: 1, tournament_format: "Swiss", pod_policy: "Casual", pairings: [],
    match_config: { match_type: "Bo1" },
  } as DraftPlayerView;
}

interface Tab {
  name: TabName;
  store: typeof DraftStoreModule.useDraftStore;
  persistence: typeof Persistence;
}

const tabs = {} as Record<TabName, Tab>;
let draftId = "";
let drafts = 0;

/** Runs a tab's action with that tab's engine behind the shared module mock. */
async function inTab<T>(name: TabName, action: (tab: Tab) => Promise<T> | T): Promise<T> {
  engine.active = name;
  return action(tabs[name]);
}

const resume = (name: TabName) => inTab(name, async ({ store }) => {
  expect(await store.getState().resumeDraft()).toEqual({ status: "resumed", draftId });
});

/** Submits `deck` as a tab's player does: first, or through Edit Deck. */
const submit = (name: TabName, deck: string[]) => inTab(name, async ({ store }) => {
  if (store.getState().phase !== "deckbuilding") store.getState().editSubmittedDeck();
  expect(store.getState().phase).toBe("deckbuilding");
  for (const { instance_id: id, name: cardName } of store.getState().view!.pool) {
    store.getState().setWorkspacePlacement(id, {
      zone: deck.includes(cardName) ? "deck" : "sideboard", row: 0, column: 0, order: 0,
    });
  }
  await store.getState().submitDeck();
});

/** Clicks the launch the tab's phase offers; answers the game it opened. */
const launch = (name: TabName) => inTab(name, async ({ store }) => {
  const navigate = vi.fn<(path: string) => void>();
  const { phase, launchMatch, launchNextMatch } = store.getState();
  await (phase === "launching" ? launchMatch : launchNextMatch)(navigate);
  expect(navigate).toHaveBeenCalledOnce();
  return new URL(navigate.mock.calls[0]![0], "https://phase.test").pathname.replace("/game/", "");
});

const settle = (name: TabName, gameId: string) => inTab(name, ({ store }) =>
  store.getState().recordMatchResult(gameId, "win"));

/** What the draft has in storage, read past both tabs' stores. */
async function stored() {
  const { loadDraftRun, loadQuickDraftSession, loadActiveQuickDraft } = tabs.B.persistence;
  const session = await loadQuickDraftSession(draftId);
  return {
    session: session && { deck: JSON.parse(session.sessionJson) as unknown, revision: session.deckRevision },
    run: await loadDraftRun(draftId),
    meta: loadActiveQuickDraft(),
    payloads: Object.fromEntries(Object.entries({ ...sessionStorage })
      .filter(([key]) => key.startsWith("phase:draft-deck:"))),
  };
}

const publishedDeck = (gameId: string): string[] =>
  JSON.parse(sessionStorage.getItem(`phase:draft-deck:${gameId}`)!).player.main_deck;

/** Fails one write as a full storage does. The test setup may install a shim, so the instance is spied on. */
function failNextWrite(storage: Storage): void {
  vi.spyOn(storage, "setItem").mockImplementationOnce(() => { throw new Error("quota"); });
}

/**
 * Clicks launch in tab A and holds it inside opponent selection, after it read
 * the run and before it publishes. `release` lets it finish.
 */
async function holdLaunchDuringOpponentSelection() {
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  const accepted = { compatible: true, reasons: [] as string[] };
  formatGate.evaluate.mockClear();
  formatGate.evaluate.mockImplementationOnce(async () => { await held; return accepted; });
  const launching = launch("A");
  launching.catch(() => undefined);
  await vi.waitFor(() => expect(formatGate.evaluate).toHaveBeenCalled());
  return { finish: () => { engine.active = "A"; release(); return launching; } };
}

describe("two tabs on one local draft", () => {
  beforeAll(async () => {
    for (const name of ["A", "B"] as const) {
      vi.resetModules();
      tabs[name] = {
        name,
        store: (await import("../draftStore")).useDraftStore,
        persistence: await import("../../services/quickDraftPersistence"),
      };
    }
    expect(tabs.A.store).not.toBe(tabs.B.store);
  }, 60_000);

  beforeEach(async () => {
    vi.clearAllMocks();
    localStorage.clear();
    sessionStorage.clear();
    vi.stubGlobal("fetch", vi.fn(async () => new Response("typed database")));
    formatGate.evaluate.mockImplementation(async () => ({ compatible: true, reasons: [] }));
    engine.importError = null;
    engine.decks = { A: null, B: null };
    wasm.resolve_workspace_policy.mockImplementation((json: string) => resolveWorkspacePolicyFake(JSON.parse(json)));
    wasm.plan_workspace_suggestion.mockImplementation((json: string) => planWorkspaceSuggestionFake(JSON.parse(json)));
    wasm.resolve_deck_registration.mockImplementation((json: string) => resolveDeckRegistrationFake(JSON.parse(json)));
    wasm.export_draft_session.mockImplementation(() => JSON.stringify(engine.decks[engine.active]));
    wasm.import_draft_session.mockImplementation((json: string) => {
      if (engine.importError) throw engine.importError;
      engine.decks[engine.active] = JSON.parse(json) as string[] | null;
      return engineView(engine.decks[engine.active]);
    });
    wasm.submit_deck.mockImplementation((mainDeck: string) => {
      engine.decks[engine.active] = JSON.parse(mainDeck) as string[];
      return engineView(engine.decks[engine.active]);
    });
    wasm.get_bot_deck.mockImplementation((seat: number) => ({ main_deck: [`Opponent ${seat}`], lands: {} }));

    draftId = `shared-draft-${++drafts}`;
    tabs.A.store.getState().reset();
    tabs.B.store.getState().reset();
    await tabs.A.persistence.persistQuickDraftSnapshot(draftId, "null", {
      phase: "deckbuilding", mainDeck: [], landCounts: {}, poolSortMode: "color", poolPanelOpen: true,
      workspace: createDraftWorkspaceState(), deckRevision: 0,
    }, {
      id: draftId, setCode: "TST", difficulty: 2, kind: "Quick", phase: "deckbuilding", pickCount: 2,
      updatedAt: Date.now(),
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  /** Both tabs show submitted deck A: at the format picker, or between two matches. */
  async function bothTabs(at: "first" | "next"): Promise<void> {
    await resume("A");
    await submit("A", DECK_A);
    if (at === "next") {
      const gameId = await launch("A");
      await settle("A", gameId);
      sessionStorage.clear();
    }
    await resume("B");
    expect(tabs.A.store.getState().phase).toBe(at === "first" ? "launching" : "playing");
    expect(tabs.B.store.getState().phase).toBe(at === "first" ? "launching" : "playing");
  }

  const launches = [
    { button: "Start Match", at: "first" as const },
    { button: "Next Match", at: "next" as const },
  ];

  describe.each(launches)("$button", ({ at }) => {
    it.each([
      { when: "before the click", during: false },
      { when: "while the opponent is being selected", during: true },
    ])("is refused when another tab saved a deck revision $when, and then plays that revision", async ({ during }) => {
      await bothTabs(at);
      let refused: Promise<unknown>;
      let revised: Awaited<ReturnType<typeof stored>>;
      if (during) {
        const held = await holdLaunchDuringOpponentSelection();
        await submit("B", DECK_B);
        revised = await stored();
        refused = held.finish();
      } else {
        await submit("B", DECK_B);
        revised = await stored();
        refused = launch("A");
      }
      expect(revised.session?.deck).toEqual(DECK_B);
      await expect(refused).rejects.toThrow();

      // The newer deck, run, metadata and payloads are exactly as tab B left them.
      expect(await stored()).toEqual(revised);
      expect(revised.payloads).toEqual({});

      // The refused tab now holds deck B, and its next click plays it.
      expect(tabs.A.store.getState().view?.submitted_main_deck).toEqual(DECK_B);
      const gameId = await launch("A");
      const after = await stored();
      expect(after.session).toEqual(revised.session);
      expect(after.run).toMatchObject({ playerDeck: DECK_B, activeMatch: { gameId } });
      expect(publishedDeck(gameId)).toEqual(DECK_B);
    });

    it("is refused when another tab launched at the same deck revision, and then opens that match", async () => {
      await bothTabs(at);
      const held = await holdLaunchDuringOpponentSelection();
      const theirs = await launch("B");
      const launched = await stored();
      await expect(held.finish()).rejects.toThrow();
      expect(await stored()).toEqual(launched);
      expect(Object.keys(launched.payloads)).toEqual([`phase:draft-deck:${theirs}`]);

      expect(await launch("A")).toBe(theirs);
      expect((await stored()).run).toEqual(launched.run);
    });

    it.each([
      { write: "metadata", storage: () => localStorage },
      { write: "payload", storage: () => sessionStorage },
    ])("reopens the match it staged when the $write write failed after the commit", async ({ storage }) => {
      await bothTabs(at);
      failNextWrite(storage());
      await expect(launch("A")).rejects.toThrow("quota");
      const staged = (await stored()).run!;
      expect(staged.activeMatch).toBeDefined();
      expect(tabs.A.store.getState().phase).toBe(at === "first" ? "launching" : "playing");

      expect(await launch("A")).toBe(staged.activeMatch!.gameId);
      const after = await stored();
      expect(after.run).toEqual(staged);
      expect(after.meta).toMatchObject({ phase: "playing", currentGameId: staged.activeMatch!.gameId });
      expect(publishedDeck(staged.activeMatch!.gameId)).toEqual(DECK_A);
    });
  });

  it("does not republish a staged first match that another tab has settled", async () => {
    await bothTabs("first");
    failNextWrite(localStorage);
    await expect(launch("A")).rejects.toThrow("quota");
    const gameId = (await stored()).run!.activeMatch!.gameId;
    await resume("B");
    await settle("B", gameId);
    const settled = await stored();
    expect(settled.run?.results).toEqual([{ gameId, result: "win" }]);

    await expect(launch("A")).rejects.toThrow();
    expect(await stored()).toEqual(settled);
    expect(tabs.A.store.getState()).toMatchObject({ phase: "playing", runState: settled.run });
    expect(await launch("A")).not.toBe(gameId);
  });

  it("rejects a stale edit and opens the other tab's match, in that match's format, on the next click", async () => {
    await bothTabs("first");
    // Tab A picks Single Match and reopens its deck; tab B starts a Full Run.
    tabs.A.store.getState().setRunFormat("single");
    tabs.A.store.getState().editSubmittedDeck();
    const theirs = await launch("B");
    const launched = await stored();
    expect(launched.run).toMatchObject({ format: "run", activeMatch: { gameId: theirs, format: "run" } });

    await expect(submit("A", DECK_B)).rejects.toThrow();
    expect(await stored()).toEqual(launched);
    expect(tabs.A.store.getState()).toMatchObject({
      phase: "playing", runFormat: "run", view: { submitted_main_deck: DECK_A },
    });

    expect(await launch("A")).toBe(theirs);
    const after = await stored();
    expect(after.run).toEqual(launched.run);
    expect(after.payloads).toEqual(launched.payloads);
  });

  it("does not let a tab still building overwrite the first deck another tab submitted", async () => {
    await resume("A");
    await resume("B");
    await submit("B", DECK_B);
    const submitted = await stored();
    expect(submitted.session).toEqual({ deck: DECK_B, revision: 1 });

    // Neither its autosave nor its own submission replaces the accepted deck.
    const autosave = vi.spyOn(tabs.A.persistence, "persistQuickDraftSnapshot");
    const { setWorkspacePlacement, setPoolSortMode } = tabs.A.store.getState();
    engine.active = "A";
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    setWorkspacePlacement("elf", { zone: "sideboard", row: 0, column: 0, order: 0 });
    setPoolSortMode("cmc");
    vi.runAllTimers();
    vi.useRealTimers();
    // Tab A's own attempt, run to its end: only then can storage show its write.
    await vi.waitFor(() => expect(autosave).toHaveBeenCalledOnce());
    await autosave.mock.results[0]!.value;
    expect(await stored()).toEqual(submitted);

    await expect(submit("A", DECK_A)).rejects.toThrow();
    expect(await stored()).toEqual(submitted);
    expect(tabs.A.store.getState()).toMatchObject({ phase: "launching", view: { submitted_main_deck: DECK_B } });
    expect(publishedDeck(await launch("A"))).toEqual(DECK_B);
  });

  describe("when the session another tab saved cannot be restored", () => {
    /** Ways tab A can fail to read back the session tab B saved. */
    const failures = [
      {
        failure: "the engine refuses it",
        fail: () => { engine.importError = new Error("unreadable session"); },
      },
      {
        failure: "storage cannot read it",
        fail: () => {
          vi.spyOn(tabs.A.persistence, "loadQuickDraftSession").mockRejectedValue(new Error("read failed"));
        },
      },
    ];

    beforeEach(() => {
      vi.spyOn(console, "warn").mockImplementation(() => undefined);
    });

    /** The next click plays deck B on the run tab B left, and leaves tab B's session alone. */
    async function playsTheirDeckOnTheNextClick(theirs: Awaited<ReturnType<typeof stored>>): Promise<void> {
      expect(await stored()).toEqual(theirs);
      const recovered = tabs.A.store.getState();
      const gameId = await launch("A");
      expect(recovered).toMatchObject({ phase: "playing", adapter: null, view: null, runState: theirs.run });
      const after = await stored();
      expect(after.session).toEqual(theirs.session);
      expect(after.run).toMatchObject({ playerDeck: DECK_B, activeMatch: { gameId } });
      expect(publishedDeck(gameId)).toEqual(DECK_B);
    }

    it.each(failures)("Next Match goes on with the run alone when $failure", async ({ fail }) => {
      await bothTabs("next");
      await submit("B", DECK_B);
      const revised = await stored();
      fail();
      await expect(launch("A")).rejects.toThrow();
      await playsTheirDeckOnTheNextClick(revised);
    });

    it.each(failures)("Start Match opens the run the other tab started when $failure", async ({ fail }) => {
      await bothTabs("first");
      await submit("B", DECK_B);
      const theirs = await launch("B");
      const launched = await stored();
      fail();
      await expect(launch("A")).rejects.toThrow();
      await playsTheirDeckOnTheNextClick(launched);
      expect((await stored()).run?.activeMatch?.gameId).toBe(theirs);
    });

    it.each(failures)("a refused deck edit goes on with the run alone when $failure", async ({ fail }) => {
      await bothTabs("next");
      tabs.A.store.getState().editSubmittedDeck();
      await submit("B", DECK_B);
      const revised = await stored();
      fail();
      await expect(submit("A", ["Elf"])).rejects.toThrow();
      await playsTheirDeckOnTheNextClick(revised);
    });
  });

  describe("a run-only resume", () => {
    async function resumeRunOnly(): Promise<void> {
      vi.spyOn(console, "warn").mockImplementation(() => undefined);
      engine.importError = new Error("unreadable session");
      await resume("A");
      engine.importError = null;
      expect(tabs.A.store.getState()).toMatchObject({ adapter: null, view: null, phase: "playing" });
    }

    it("saves the staged game's ID and a fresh timestamp for the landing page", async () => {
      await bothTabs("next");
      await resumeRunOnly();
      const before = await stored();
      expect(before.meta?.currentGameId).toBeUndefined();
      const later = before.meta!.updatedAt + 60_000;
      vi.spyOn(Date, "now").mockReturnValue(later);

      const gameId = await launch("A");
      const after = await stored();
      expect(after.meta).toMatchObject({ id: draftId, phase: "playing", currentGameId: gameId, updatedAt: later });
      expect(after.run?.activeMatch?.gameId).toBe(gameId);
      expect(after.session).toEqual(before.session);
      expect(publishedDeck(gameId)).toEqual(DECK_A);
    });

    it("is refused when another tab revised the deck meanwhile, and then plays the revision", async () => {
      await bothTabs("next");
      await resumeRunOnly();
      const held = await holdLaunchDuringOpponentSelection();
      await submit("B", DECK_B);
      const revised = await stored();
      await expect(held.finish()).rejects.toThrow();
      expect(await stored()).toEqual(revised);
      expect(publishedDeck(await launch("A"))).toEqual(DECK_B);
    });
  });
});

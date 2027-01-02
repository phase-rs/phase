import { beforeEach, describe, expect, it, vi } from "vitest";

const wasm = vi.hoisted(() => ({
  default: vi.fn(async () => undefined),
  get_view: vi.fn(),
  get_view_for_seat: vi.fn(),
  create_multiplayer_draft: vi.fn(),
  submit_pick_for_seat: vi.fn(),
  submit_deck: vi.fn(),
  local_fifo_submit_deck: vi.fn(),
  local_fifo_set_llm_drafting: vi.fn(),
  local_fifo_select: vi.fn(),
  local_fifo_auto_select: vi.fn(),
  local_fifo_view: vi.fn(),
  local_fifo_build_llm_requests: vi.fn(),
  local_fifo_resolve_llm_pick: vi.fn(),
  local_fifo_suggest_deck: vi.fn(),
  local_fifo_suggest_lands: vi.fn(),
  project_pool_listing: vi.fn(),
  card_database_loaded: vi.fn(() => false),
  local_fifo_bot_deck: vi.fn(),
  local_fifo_booster_pack_pool_for_game: vi.fn(),
  submit_deck_for_seat: vi.fn(),
  suggest_lands_for_seat: vi.fn(),
  draft_procedure: vi.fn(),
  draft_lobby_metadata: vi.fn(),
  check_restorable_draft_session: vi.fn(),
  load_card_database: vi.fn(),
  start_sealed_draft: vi.fn(),
  start_quick_draft: vi.fn(),
  start_quick_cube_draft: vi.fn(),
  export_draft_session: vi.fn(),
  import_draft_session: vi.fn(),
  export_local_fifo_session: vi.fn(),
  import_local_fifo_session: vi.fn(),
  export_multiplayer_session: vi.fn(),
  import_multiplayer_session: vi.fn(),
  apply_draft_action_at: vi.fn(),
  advance_draft_clock: vi.fn(),
  freeze_draft_clock: vi.fn(),
  resume_draft_clock: vi.fn(),
  legal_draft_auto_selection: vi.fn(),
}));

vi.mock("@wasm/draft", () => wasm);

import {
  DraftAdapter,
  DraftEngineOperationLease,
  type LocalFifoOwner,
  drainDraftEngineOperations,
  withDraftEngineOperation,
} from "../draft-adapter";

function deferred(): { promise: Promise<void>; resolve: () => void } {
  let resolve!: () => void;
  const promise = new Promise<void>((resolvePromise) => {
    resolve = resolvePromise;
  });
  return { promise, resolve };
}

describe("DraftAdapter engine coordinator", () => {
  beforeEach(async () => {
    await drainDraftEngineOperations();
    vi.clearAllMocks();
  });

  it("loads the card database a rules-text query searches, and searches without it when it cannot", async () => {
    vi.stubGlobal("__CARD_DATA_URL__", "test://card-data");
    const request = (query: string) => ({
      grouping: "type" as const, order: null, filter: { query, types: [], colors: [], rarities: [] },
    });
    const fetchCards = vi.fn(async () => new Response("db"));
    vi.stubGlobal("fetch", fetchCards);
    try {
      const adapter = new DraftAdapter();
      await adapter.projectPoolListing([], request("  "));
      expect(fetchCards).not.toHaveBeenCalled();

      await adapter.projectPoolListing([], request("flying"));
      expect(wasm.load_card_database.mock.invocationCallOrder[0])
        .toBeLessThan(wasm.project_pool_listing.mock.invocationCallOrder[1]);

      fetchCards.mockRejectedValueOnce(new Error("offline"));
      await adapter.projectPoolListing([], request("elf"));
      expect(wasm.load_card_database).toHaveBeenCalledOnce();
      expect(wasm.project_pool_listing).toHaveBeenCalledTimes(3);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("serializes local leases with host-facing public operations", async () => {
    const entered = deferred();
    const release = deferred();
    const order: string[] = [];
    wasm.get_view.mockImplementation(() => {
      order.push("host");
      return { status: "Lobby" };
    });

    const localOperation = withDraftEngineOperation(async () => {
      order.push("local-enter");
      entered.resolve();
      await release.promise;
      order.push("local-exit");
    });
    await entered.promise;

    const hostOperation = new DraftAdapter().getView();
    await Promise.resolve();
    expect(wasm.get_view).not.toHaveBeenCalled();

    release.resolve();
    await Promise.all([localOperation, hostOperation]);

    expect(order).toEqual(["local-enter", "local-exit", "host"]);
    expect(wasm.get_view).toHaveBeenCalledOnce();
  });

  it("continues after a rejected operation", async () => {
    await expect(
      withDraftEngineOperation(() => {
        throw new Error("operation failed");
      }),
    ).rejects.toThrow("operation failed");

    wasm.get_view.mockReturnValue({ status: "Lobby" });
    await expect(new DraftAdapter().getView()).resolves.toEqual({ status: "Lobby" });
    expect(wasm.get_view).toHaveBeenCalledOnce();
  });

  it("keeps the complete Commander operation surface behind one lease", async () => {
    wasm.create_multiplayer_draft.mockReturnValue({ owner: 5, view: { status: "Lobby" } });
    wasm.submit_pick_for_seat.mockReturnValue({ status: "Drafting" });
    wasm.submit_deck.mockReturnValue({ status: "Deckbuilding" });
    wasm.submit_deck_for_seat.mockReturnValue({ status: "Deckbuilding" });
    wasm.suggest_lands_for_seat.mockReturnValue({ Island: 17 });
    wasm.draft_procedure.mockReturnValue({
      commanders_required: 1,
      cube_min_deck_size: 73,
      pick_selection_mode: "Ordered",
    });
    const adapter = new DraftAdapter();

    const now = vi.spyOn(Date, "now").mockReturnValue(1_234);
    await adapter.createMultiplayerDraft(
      { type: "Set", data: { set_pool_json: "{}" } },
      [],
      "CommanderDraft",
      7,
      "DRAFT",
      "Swiss",
      "Competitive",
      // Deliberately NOT the Medium default: a pod's bot difficulty has to
      // travel, and a fixture that passed 2 could not tell a threaded argument
      // from a cell that was already Medium.
      3,
    );
    now.mockRestore();
    await adapter.submitPickForSeat(2, ["first", "second"]);
    await adapter.submitDeck(["Island"], ["Commander"]);
    await adapter.submitDeckForSeat(2, ["Island"], ["Commander"]);
    const lands = await adapter.suggestLandsForSeat(2, ["Island"]);
    const procedure = await adapter.draftProcedure("CommanderDraft", "Swiss");

    expect(wasm.create_multiplayer_draft).toHaveBeenCalledWith(
      JSON.stringify({ type: "Set", data: { set_pool_json: "{}" } }),
      JSON.stringify([]),
      4,
      7,
      "DRAFT",
      "Swiss",
      "Competitive",
      // The last required argument, and exact-args: the engine reads this
      // boundary positionally, so an argument inserted anywhere before the
      // optional ones silently shifts every one after it. This assertion is
      // what makes that a red test rather than a draft created with the wrong
      // kind or seed.
      3,
      undefined,
      JSON.stringify({ now_ms: 1_234 }),
    );
    expect(wasm.draft_procedure).toHaveBeenCalledWith(4, "Swiss");
    expect(wasm.submit_pick_for_seat).toHaveBeenCalledWith(2, '["first","second"]');
    expect(wasm.submit_deck).toHaveBeenCalledWith('["Island"]', '["Commander"]');
    expect(wasm.submit_deck_for_seat).toHaveBeenCalledWith(2, '["Island"]', '["Commander"]');
    expect(wasm.suggest_lands_for_seat).toHaveBeenCalledWith(2, '["Island"]');
    expect(lands).toEqual({ Island: 17 });
    expect(procedure.pick_selection_mode).toBe("Ordered");
    expect(procedure.cube_min_deck_size).toBe(73);
  });

  it("passes an explicit empty commander designation for local limited submissions", async () => {
    wasm.submit_deck.mockReturnValue({ status: "Deckbuilding" });

    await new DraftAdapter().submitDeck(["Island"], []);

    expect(wasm.submit_deck).toHaveBeenCalledWith('["Island"]', "[]");
  });

  it("forwards the same ordered physical and virtual slots in both local runtimes", async () => {
    const deck = ["Walking Corpse", "Swamp"];
    const slots = ["isd-126-foil", null];
    const view = { status: "Complete", submitted_main_deck: deck };
    wasm.submit_deck.mockReturnValue(view);
    wasm.local_fifo_submit_deck.mockReturnValue(view);
    wasm.start_quick_draft.mockReturnValue({ owner: 9, view });

    await withDraftEngineOperation((lease) => {
      const local = lease.initialize("pool", 0, 42, "EngineBots", 1000);
      const fifo = lease.quickSession({ kind: "local-fifo", owner: local.owner });
      const legacy = lease.quickSession({ kind: "legacy" });
      expect(fifo.submitDeck(deck, [], 1100, undefined, slots)).toBe(view);
      expect(legacy.submitDeck(deck, [], 1100, undefined, slots)).toBe(view);
    });
    expect(wasm.local_fifo_submit_deck).toHaveBeenCalledWith(
      9, JSON.stringify(deck), "[]", 1100n, undefined, JSON.stringify(slots),
    );
    expect(wasm.submit_deck).toHaveBeenCalledWith(
      JSON.stringify(deck), "[]", undefined, JSON.stringify(slots),
    );
  });

  it("passes_the_quick_constructors_their_drafting_and_time_last", async () => {
    const view = { status: "Drafting" };
    wasm.start_quick_draft.mockReturnValue({ owner: 9, view });
    wasm.start_quick_cube_draft.mockReturnValue({ owner: 9, view });
    const settings = {
      pod_size: 4,
      pack_count: 2,
      cards_per_pack: 10,
      min_deck_size: 20,
      addable_cards: { policy: "StandardBasics" as const, custom: [] },
    };

    // The drafting is not the `EngineBots` a hard-coded value would send, and
    // the time is nonzero, so the `bigint` it crosses the boundary as is visible.
    const set = await withDraftEngineOperation((lease) =>
      lease.initialize("pool", 3, 11, "LlmSeats", 1_700_000_000_000));
    const cube = await withDraftEngineOperation((lease) =>
      lease.initializeCube("1 Alpha", "Cube", settings, 3, 11, "LlmSeats", 1_700_000_000_000));

    // LAST and exact-args: the engine reads this boundary positionally.
    expect(wasm.start_quick_draft).toHaveBeenCalledOnce();
    expect(wasm.start_quick_draft).toHaveBeenCalledWith("pool", 3, 11, "\"LlmSeats\"", 1_700_000_000_000n);
    expect(wasm.start_quick_cube_draft).toHaveBeenCalledOnce();
    expect(wasm.start_quick_cube_draft).toHaveBeenCalledWith(
      "1 Alpha",
      "Cube",
      JSON.stringify(settings),
      3,
      11,
      "\"LlmSeats\"",
      1_700_000_000_000n,
    );
    expect(set).toEqual({ owner: 9, view });
    expect(cube).toEqual({ owner: 9, view });
  });

  it("enforces engine lease expiration, bound adapter invalidation on replacement, and stateless bypass", async () => {
    let leakedLease!: DraftEngineOperationLease;
    await withDraftEngineOperation((lease) => {
      leakedLease = lease;
    });
    expect(() => leakedLease.getView()).toThrow("Draft engine lease expired");
    expect(() => leakedLease.currentOwner()).toThrow("Draft engine lease expired");

    // Stateless calls work before binding; stateful calls reject until bound
    const onInvalidatedA = vi.fn();
    const boundA = new DraftAdapter({ onInvalidated: onInvalidatedA });
    wasm.draft_procedure.mockReturnValue({ pod_size: 8 });
    const lobbyMeta = {
      source: { type: "Set", data: { layout: { UniformByRound: { codes: ["TST"] } } } },
      pack_count: 3,
      pack_set_codes: ["TST", "TST", "TST"],
      pick_clock: "Timed",
    };
    wasm.draft_lobby_metadata.mockReturnValue(lobbyMeta);
    wasm.check_restorable_draft_session.mockReturnValue({ type: "Admitted" });
    wasm.load_card_database.mockReturnValue(42);
    await expect(boundA.draftProcedure("Premier", "Swiss")).resolves.toEqual({ pod_size: 8 });
    await expect(
      boundA.draftLobbyMetadata(
        { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        "Premier",
        "Competitive",
      ),
    ).resolves.toEqual(lobbyMeta);
    await expect(boundA.checkRestorableSession("{}")).resolves.toEqual({ type: "Admitted" });
    await expect(boundA.loadCardDatabase(new Uint8Array([1]))).resolves.toBe(42);
    await expect(boundA.getViewForSeat(0)).rejects.toThrow("Stale draft engine binding");

    // Lobby bound adapter failing createMultiplayerDraft while an earlier unbound Quick session occupies the engine
    wasm.start_quick_draft.mockReturnValueOnce({ owner: 7, view: { status: "Drafting" } });
    await new DraftAdapter().initialize({ pools: [], sequence: ["DOM"] }, 2, 1, "EngineBots", 100);
    const lobbyOnInvalidated = vi.fn();
    const lobbyBound = new DraftAdapter({ onInvalidated: lobbyOnInvalidated });
    wasm.create_multiplayer_draft.mockImplementationOnce(() => {
      throw new Error("pool rejected before mutation");
    });
    await expect(
      lobbyBound.createMultiplayerDraft(
        { type: "Set", data: { set_pool_json: "{}" } },
        [],
        "Premier",
        1,
        "LOBBY",
        "Swiss",
        "Competitive",
        2,
      ),
    ).rejects.toThrow("pool rejected before mutation");
    expect(lobbyOnInvalidated).not.toHaveBeenCalled();
    expect(lobbyBound.isCurrent()).toBe(true);
    wasm.create_multiplayer_draft.mockReturnValueOnce({ owner: 5, view: { status: "Drafting" } });
    await expect(
      lobbyBound.createMultiplayerDraft(
        { type: "Set", data: { set_pool_json: "{}" } },
        [],
        "Premier",
        2,
        "LOBBY",
        "Swiss",
        "Competitive",
        2,
      ),
    ).resolves.toEqual({ status: "Drafting" });
    expect(lobbyOnInvalidated).not.toHaveBeenCalled();

    // Bound adapter A creates a multiplayer draft and self-replaces without retiring itself
    wasm.create_multiplayer_draft.mockReturnValueOnce({ owner: 6, view: { status: "Drafting" } });
    await boundA.createMultiplayerDraft(
      { type: "Set", data: { set_pool_json: "{}" } },
      [],
      "Premier",
      10,
      "POD-A",
      "Swiss",
      "Competitive",
      2,
    );
    expect(lobbyOnInvalidated).toHaveBeenCalledOnce();
    wasm.get_view_for_seat.mockReturnValue({ status: "Drafting", pick_number: 1 });
    await expect(boundA.getViewForSeat(0)).resolves.toEqual({ status: "Drafting", pick_number: 1 });
    expect(onInvalidatedA).not.toHaveBeenCalled();

    wasm.export_multiplayer_session.mockReturnValue('{"pod":"A-v1"}');
    wasm.import_multiplayer_session.mockReturnValueOnce({ owner: 7, view: { status: "Drafting", pick_number: 2 } });
    await boundA.importSession('{"pod":"A-v2"}', 2);
    expect(onInvalidatedA).not.toHaveBeenCalled();
    expect(boundA.isCurrent()).toBe(true);

    // Failed external replace after mutating singleton restores checkpoint and retires A
    let currentSingleton = '{"pod":"A-v2"}';
    wasm.export_multiplayer_session.mockImplementation(() => currentSingleton);
    wasm.import_multiplayer_session.mockImplementation((json: string) => {
      currentSingleton = json;
      return { owner: 8, view: { status: "Drafting" } };
    });
    wasm.start_sealed_draft.mockImplementationOnce(() => {
      currentSingleton = '{"corrupted":true}';
      throw new Error("sealed failed mid-init");
    });
    await expect(
      new DraftAdapter().initializeSealed({ pools: [], sequence: ["DOM"] }, 2, 99),
    ).rejects.toThrow("sealed failed mid-init");
    expect(wasm.import_multiplayer_session).toHaveBeenCalledWith('{"pod":"A-v2"}', 2);
    expect(currentSingleton).toBe('{"pod":"A-v2"}');
    expect(onInvalidatedA).toHaveBeenCalledOnce();
    await expect(boundA.getViewForSeat(0)).rejects.toThrow("Stale draft engine binding");

    // External unbound Quick replacement invalidates a newly bound adapter
    const onInvalidatedB = vi.fn();
    const boundB = new DraftAdapter({ onInvalidated: onInvalidatedB });
    wasm.create_multiplayer_draft.mockReturnValueOnce({ owner: 9, view: { status: "Drafting" } });
    await boundB.createMultiplayerDraft(
      { type: "Set", data: { set_pool_json: "{}" } },
      [],
      "Premier",
      11,
      "POD-B",
      "Swiss",
      "Competitive",
      2,
    );
    wasm.start_quick_draft.mockReturnValueOnce({ owner: 55, view: { status: "Drafting" } });
    await new DraftAdapter().initialize({ pools: [], sequence: ["DOM"] }, 2, 3, "EngineBots", 200);
    expect(onInvalidatedB).toHaveBeenCalledOnce();
    await expect(boundB.getViewForSeat(0)).rejects.toThrow("Stale draft engine binding");
  });

  it("checkpoints, commits, restores, and blocks engine installations across legacy and local-fifo runtimes", async () => {
    let legacyJson = '{"pod":"legacy-1"}';
    let fifoJson = '{"pod":"fifo-1"}';
    wasm.create_multiplayer_draft.mockImplementation(() => {
      legacyJson = '{"pod":"legacy-1"}';
      return { owner: 3, view: { status: "Drafting" } };
    });
    wasm.export_draft_session.mockImplementation(() => legacyJson);
    wasm.import_draft_session.mockImplementation((json: string) => {
      legacyJson = json;
      return { status: "Drafting" };
    });
    wasm.export_multiplayer_session.mockImplementation(() => legacyJson);
    wasm.import_multiplayer_session.mockImplementation((json: string) => {
      legacyJson = json;
      return { owner: 4, view: { status: "Drafting" } };
    });
    wasm.start_quick_draft.mockImplementation(() => {
      fifoJson = '{"pod":"fifo-1"}';
      return { owner: 12, view: { status: "Drafting" } };
    });
    wasm.export_local_fifo_session.mockImplementation(() => fifoJson);
    wasm.import_local_fifo_session.mockImplementation((json: string) => {
      fifoJson = json;
      return { owner: 24, view: { status: "Drafting" } };
    });

    const onInvalidated = vi.fn();
    const hostAdapter = new DraftAdapter({ onInvalidated });
    await hostAdapter.createMultiplayerDraft(
      { type: "Set", data: { set_pool_json: "{}" } },
      [],
      "Premier",
      1,
      "POD-1",
      "Swiss",
      "Competitive",
      2,
    );

    // No-op restore when installation did not mutate returns prior owner without import
    await withDraftEngineOperation((lease) => {
      const priorOwner = lease.currentOwner();
      const inst = lease.beginInstallation();
      expect(() => lease.beginInstallation()).toThrow("Draft engine installation already entered");
      const restored = inst.restore();
      expect(restored).toBe(priorOwner);
      expect(wasm.import_draft_session).not.toHaveBeenCalled();
      expect(wasm.import_multiplayer_session).not.toHaveBeenCalled();
    });

    // Mutated legacy installation restore imports exact checkpoint and mints a fresh owner
    await withDraftEngineOperation((lease) => {
      const priorOwner = lease.currentOwner();
      const inst = lease.beginInstallation();
      lease.importSession('{"pod":"provisional"}', 2);
      expect(legacyJson).toBe('{"pod":"provisional"}');
      const restoredOwner = inst.restore();
      expect(wasm.import_multiplayer_session).toHaveBeenCalledWith('{"pod":"legacy-1"}', 2);
      expect(restoredOwner).not.toBeNull();
      expect(restoredOwner).not.toBe(priorOwner);
      hostAdapter.rebind(restoredOwner);
    });
    expect(onInvalidated).not.toHaveBeenCalled();

    // Mutated commit retires predecessor and keeps successor owner
    await withDraftEngineOperation((lease) => {
      const inst = lease.beginInstallation();
      const nextAdapter = new DraftAdapter({ onInvalidated: vi.fn() });
      const scoped = DraftAdapter.forLease(lease, nextAdapter);
      void scoped.importSession('{"pod":"legacy-2"}', 2);
      inst.assertReady();
      inst.commit();
      expect(nextAdapter.isCurrent()).toBe(true);
    });
    expect(onInvalidated).toHaveBeenCalledOnce();

    // Lobby-only commit (!mutated) over started session retires predecessor and clears engineSession
    const onInvalidatedLobbyTarget = vi.fn();
    const started = new DraftAdapter({ onInvalidated: onInvalidatedLobbyTarget });
    await started.importSession('{"pod":"legacy-3"}', 2);
    await withDraftEngineOperation((lease) => {
      const inst = lease.beginInstallation();
      inst.commit();
      expect(lease.currentOwner()).toBeNull();
    });
    expect(onInvalidatedLobbyTarget).toHaveBeenCalledOnce();

    // Local-FIFO checkpoint and restore: the restored session answers to the
    // owner its holders were issued, and keeps the drafting it was started with
    await withDraftEngineOperation((lease) => {
      lease.initialize("pool", 3, 7, "EngineBots", 1000);
      const priorFifo = lease.currentOwner();
      const inst = lease.beginInstallation();
      lease.importSession('{"pod":"override-fifo"}', 2);
      const restoredFifo = inst.restore();
      expect(wasm.import_local_fifo_session).toHaveBeenCalledWith('{"pod":"fifo-1"}', 3);
      expect(restoredFifo).not.toBeNull();
      expect(restoredFifo).not.toBe(priorFifo);
      expect(wasm.local_fifo_set_llm_drafting).toHaveBeenCalledExactlyOnceWith(
        24,
        '"EngineBots"',
        expect.any(BigInt),
      );
      lease.localFifoView(12 as LocalFifoOwner);
      expect(wasm.local_fifo_view.mock.calls[0][0]).toBe(24);
    });
  });

  it("latches blocked authority when installation restore throws or block() is invoked", async () => {
    vi.resetModules();
    const fresh = await import("../draft-adapter");
    wasm.create_multiplayer_draft.mockReturnValueOnce({ owner: 3, view: { status: "Drafting" } });
    wasm.export_multiplayer_session.mockReturnValue('{"pod":"before"}');
    wasm.import_draft_session.mockReturnValueOnce({ status: "Drafting" });
    wasm.import_multiplayer_session.mockImplementationOnce(() => {
      throw new Error("wasm restore failed");
    });

    await fresh.withDraftEngineOperation((lease) => {
      lease.createMultiplayerDraft(
        { type: "Set", data: { set_pool_json: "{}" } },
        [],
        "Premier",
        1,
        "POD-BLK",
        "Swiss",
        "Competitive",
        2,
      );
      const inst = lease.beginInstallation();
      lease.importSession('{"pod":"next"}', 2);
      expect(() => inst.restore()).toThrow("wasm restore failed");
    });

    await expect(
      fresh.withDraftEngineOperation((lease) => lease.currentOwner()),
    ).rejects.toThrow("Draft engine authority blocked");
    await expect(new fresh.DraftAdapter().getView()).rejects.toThrow("Draft engine authority blocked");

    // Explicit block() also latches blocked authority
    vi.resetModules();
    const fresh2 = await import("../draft-adapter");
    await fresh2.withDraftEngineOperation((lease) => {
      const inst = lease.beginInstallation();
      inst.block();
    });
    await expect(
      fresh2.withDraftEngineOperation((lease) => lease.currentOwner()),
    ).rejects.toThrow("Draft engine authority blocked");
  });

  it("retires bound adapter and latches blocked authority when failed replace cannot restore checkpoint", async () => {
    vi.resetModules();
    const fresh = await import("../draft-adapter");
    let currentJson = '{"pod":"bound-live"}';
    wasm.create_multiplayer_draft.mockImplementationOnce(() => {
      currentJson = '{"pod":"bound-live"}';
      return { owner: 3, view: { status: "Drafting" } };
    });
    wasm.export_multiplayer_session.mockImplementation(() => currentJson);

    const onInvalidated = vi.fn();
    const bound = new fresh.DraftAdapter({ onInvalidated });
    await bound.createMultiplayerDraft(
      { type: "Set", data: { set_pool_json: "{}" } },
      [],
      "Premier",
      1,
      "POD-FAIL",
      "Swiss",
      "Competitive",
      2,
    );

    wasm.import_multiplayer_session.mockImplementationOnce(() => {
      currentJson = '{"pod":"corrupt"}';
      throw new Error("primary replace error");
    }).mockImplementationOnce(() => {
      throw new Error("checkpoint restore boom");
    });

    await expect(bound.importSession('{"pod":"bad"}', 2)).rejects.toThrow("primary replace error");
    expect(onInvalidated).toHaveBeenCalledOnce();
    expect(bound.isCurrent()).toBe(false);
    await expect(
      fresh.withDraftEngineOperation((lease) => lease.currentOwner()),
    ).rejects.toThrow("Draft engine authority blocked");
  });

  it("forwards optional draftSettings as the 9th argument to create_multiplayer_draft", async () => {
    wasm.create_multiplayer_draft.mockReturnValue({ owner: 3, view: { status: "Drafting" } });
    const adapter = new DraftAdapter();
    const settings = {
      selection_policy: { burns_per_pick: 0, discard_threshold: 0 },
      review_seconds: 0,
    };

    const now = vi.spyOn(Date, "now").mockReturnValue(5_678);
    await adapter.createMultiplayerDraft(
      { type: "Set", data: { set_pool_json: "{}" } },
      [],
      "Premier",
      11,
      "POD-SET",
      "Swiss",
      "Competitive",
      2,
      settings,
    );
    now.mockRestore();

    expect(wasm.create_multiplayer_draft).toHaveBeenCalledWith(
      JSON.stringify({ type: "Set", data: { set_pool_json: "{}" } }),
      "[]",
      1,
      11,
      "POD-SET",
      "Swiss",
      "Competitive",
      2,
      JSON.stringify(settings),
      JSON.stringify({ now_ms: 5_678 }),
    );
  });

  it("passes a typed context after settings and records the issued owner", async () => {
    const NOW = 2_468;
    const OWNER = 41;
    wasm.create_multiplayer_draft.mockReturnValueOnce({ owner: OWNER, view: { status: "Drafting" } });
    wasm.export_multiplayer_session.mockReturnValueOnce('{"pod":"owned"}');
    const adapter = new DraftAdapter();

    const now = vi.spyOn(Date, "now").mockReturnValue(NOW);
    const created = await adapter.createMultiplayerDraft(
      { type: "Set", data: { set_pool_json: "{}" } },
      [],
      "Premier",
      1,
      "POD-CONTEXT",
      "Swiss",
      "Competitive",
      2,
    );
    now.mockRestore();

    const create = wasm.create_multiplayer_draft;
    expect(create).toHaveBeenCalledOnce();
    expect(create.mock.calls[0][9]).toBe(JSON.stringify({ now_ms: NOW }));
    expect(create.mock.calls[0]).toHaveLength(10);
    expect(create.mock.calls[0][8]).toBeUndefined();
    expect(Object.keys(JSON.parse(create.mock.calls[0][9] as string))).toEqual(["now_ms"]);
    expect(created).toEqual({ status: "Drafting" });
    await expect(adapter.exportSession()).resolves.toBe('{"pod":"owned"}');
    expect(wasm.export_multiplayer_session).toHaveBeenCalledWith(OWNER);
  });

  it("exports a multiplayer session under its owner", async () => {
    const OWNER = 43;
    wasm.create_multiplayer_draft.mockReturnValueOnce({ owner: OWNER, view: { status: "Drafting" } });
    wasm.export_multiplayer_session.mockReturnValueOnce('{"pod":"owned"}');
    const adapter = new DraftAdapter();
    await adapter.createMultiplayerDraft(
      { type: "Set", data: { set_pool_json: "{}" } },
      [],
      "Premier",
      1,
      "POD-EXPORT",
      "Swiss",
      "Competitive",
      2,
    );

    const exported = await adapter.exportSession();
    expect(wasm.export_multiplayer_session).toHaveBeenCalledWith(OWNER);
    expect(wasm.export_draft_session).not.toHaveBeenCalled();
    expect(exported).toBe('{"pod":"owned"}');

    // A restored Quick draft has no owner: its export stays the public one.
    wasm.import_draft_session.mockReturnValueOnce({ status: "Deckbuilding" });
    wasm.export_draft_session.mockReturnValueOnce('{"pod":"quick"}');
    await withDraftEngineOperation((lease) => {
      lease.importSession('{"pod":"quick"}', 2);
      expect(lease.quickSession({ kind: "legacy" }).exportSession()).toBe('{"pod":"quick"}');
    });
    expect(wasm.export_draft_session).toHaveBeenCalledOnce();
    expect(wasm.export_multiplayer_session).toHaveBeenCalledOnce();
  });

  it("restores a host session through the owned import", async () => {
    const json = '{"pod":"saved"}';
    wasm.import_multiplayer_session.mockReturnValueOnce({
      owner: 52,
      view: { status: "Drafting", pick_number: 3 },
    });

    const view = await new DraftAdapter().importSession(json, 2);
    expect(wasm.import_multiplayer_session).toHaveBeenCalledWith(json, 2);
    expect(wasm.import_draft_session).not.toHaveBeenCalled();
    expect(view).toEqual({ status: "Drafting", pick_number: 3 });

    // The Quick route's restore keeps the public import.
    wasm.import_draft_session.mockReturnValueOnce({ status: "Drafting" });
    await withDraftEngineOperation((lease) => {
      lease.importSession('{"pod":"quick"}', 2);
    });
    expect(wasm.import_draft_session).toHaveBeenCalledWith('{"pod":"quick"}', 2);
    expect(wasm.import_multiplayer_session).toHaveBeenCalledOnce();
  });

  it("a failed replacement restores a multiplayer checkpoint under a new owner", async () => {
    vi.resetModules();
    const fresh = await import("../draft-adapter");
    let currentJson = '{"pod":"owned-live"}';
    wasm.create_multiplayer_draft.mockImplementationOnce(() => {
      currentJson = '{"pod":"owned-live"}';
      return { owner: 61, view: { status: "Drafting" } };
    });
    wasm.export_multiplayer_session.mockImplementation(() => currentJson);
    wasm.import_multiplayer_session.mockImplementationOnce((json: string) => {
      currentJson = json;
      return { owner: 62, view: { status: "Drafting" } };
    });
    wasm.start_sealed_draft.mockImplementationOnce(() => {
      currentJson = '{"corrupted":true}';
      throw new Error("sealed failed mid-init");
    });

    const bound = new fresh.DraftAdapter({ onInvalidated: vi.fn() });
    await bound.createMultiplayerDraft(
      { type: "Set", data: { set_pool_json: "{}" } },
      [],
      "Premier",
      1,
      "POD-RESTORE",
      "Swiss",
      "Competitive",
      2,
    );
    await expect(
      new fresh.DraftAdapter().initializeSealed({ pools: [], sequence: ["DOM"] }, 2, 99),
    ).rejects.toThrow("sealed failed mid-init");

    expect(wasm.import_multiplayer_session).toHaveBeenCalledTimes(1);
    expect(wasm.import_multiplayer_session).toHaveBeenCalledWith('{"pod":"owned-live"}', 2);
    expect(currentJson).toBe('{"pod":"owned-live"}');
    await fresh.withDraftEngineOperation((lease) => {
      expect(() => lease.currentOwner()).not.toThrow();
      expect(lease.exportSession()).toBe('{"pod":"owned-live"}');
    });
    expect(wasm.export_multiplayer_session).toHaveBeenLastCalledWith(62);
    wasm.export_multiplayer_session.mockReset();
  });

  it("validates explicit-time and seat inputs, forwards BigInt timestamps, and enforces lease/binding", async () => {
    const owner = 7 as Parameters<DraftAdapter["advanceDraftClock"]>[0];
    const sampleAction = {
      type: "Select" as const,
      data: {
        seat: 0,
        prompt_id: { session_id: "local-0123456789abcdef", seat: 0, generation: 1 },
        picked_card_instance_ids: ["card-1"],
        burned_card_instance_ids: [],
        effect_card_instance_ids: [],
      },
    };
    wasm.start_quick_draft.mockReturnValue({ owner, view: { status: "Drafting" } });
    wasm.apply_draft_action_at.mockReturnValue([{ type: "DraftStarted" }]);
    wasm.advance_draft_clock.mockReturnValue([]);
    wasm.freeze_draft_clock.mockReturnValue([{ type: "TransitionedTo", data: { status: "Paused" } }]);
    wasm.resume_draft_clock.mockReturnValue([{ type: "TransitionedTo", data: { status: "Drafting" } }]);
    wasm.legal_draft_auto_selection.mockReturnValue(sampleAction);

    const onInvalidated = vi.fn();
    const adapterA = new DraftAdapter({ onInvalidated });
    const samplePool = { pools: [{ code: "TST" }], sequence: ["TST"] };
    await adapterA.initialize(samplePool, 2, 42, "EngineBots", 1_000);

    await expect(adapterA.applyDraftActionAt(owner, sampleAction, 1_500)).resolves.toEqual([
      { type: "DraftStarted" },
    ]);
    await expect(adapterA.advanceDraftClock(owner, 2_000)).resolves.toEqual([]);
    await expect(adapterA.freezeDraftClock(owner, "PausedByHost", 2_100)).resolves.toEqual([
      { type: "TransitionedTo", data: { status: "Paused" } },
    ]);
    await expect(adapterA.resumeDraftClock(owner, 2_500)).resolves.toEqual([
      { type: "TransitionedTo", data: { status: "Drafting" } },
    ]);
    await expect(adapterA.legalDraftAutoSelection(owner, 0, 2_600)).resolves.toEqual(sampleAction);

    expect(wasm.apply_draft_action_at).toHaveBeenCalledWith(owner, JSON.stringify(sampleAction), 1_500n);
    expect(wasm.advance_draft_clock).toHaveBeenCalledWith(owner, 2_000n);
    expect(wasm.freeze_draft_clock).toHaveBeenCalledWith(owner, '"PausedByHost"', 2_100n);
    expect(wasm.resume_draft_clock).toHaveBeenCalledWith(owner, 2_500n);
    expect(wasm.legal_draft_auto_selection).toHaveBeenCalledWith(owner, 0, 2_600n);

    // Invalid timestamps and seats refuse before crossing WASM.
    wasm.advance_draft_clock.mockClear();
    wasm.legal_draft_auto_selection.mockClear();
    for (const badTime of [Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY, -1, 0.5, Number.MAX_SAFE_INTEGER + 1]) {
      await expect(adapterA.advanceDraftClock(owner, badTime)).rejects.toThrow("Invalid draft time");
      await expect(adapterA.legalDraftAutoSelection(owner, 0, badTime)).rejects.toThrow("Invalid draft time");
    }
    for (const badSeat of [-1, 0.5, 256, Number.NaN]) {
      await expect(adapterA.legalDraftAutoSelection(owner, badSeat, 2_700)).rejects.toThrow("Invalid draft seat");
    }
    expect(wasm.advance_draft_clock).not.toHaveBeenCalled();
    expect(wasm.legal_draft_auto_selection).not.toHaveBeenCalled();

    // Expired lease throws synchronously before calling WASM.
    let expiredLease!: DraftEngineOperationLease;
    await withDraftEngineOperation((lease) => {
      expiredLease = lease;
    });
    expect(() => expiredLease.applyDraftActionAt(owner, sampleAction, 3_000)).toThrow("Draft engine lease expired");
    expect(() => expiredLease.advanceDraftClock(owner, 3_000)).toThrow("Draft engine lease expired");
    expect(() => expiredLease.freezeDraftClock(owner, "PausedByHost", 3_000)).toThrow("Draft engine lease expired");
    expect(() => expiredLease.resumeDraftClock(owner, 3_000)).toThrow("Draft engine lease expired");
    expect(() => expiredLease.legalDraftAutoSelection(owner, 0, 3_000)).toThrow("Draft engine lease expired");

    // Competing adapter replacement behind a held barrier retires adapterA.
    const entered = deferred();
    const release = deferred();
    const holder = withDraftEngineOperation(async () => {
      entered.resolve();
      await release.promise;
    });
    await entered.promise;

    const adapterB = new DraftAdapter();
    const replaceB = adapterB.initialize(samplePool, 2, 43, "EngineBots", 4_000);
    const staleCall = adapterA.advanceDraftClock(owner, 4_100);
    release.resolve();
    await holder;
    await replaceB;
    await expect(staleCall).rejects.toThrow(/stale|replaced/i);
    expect(onInvalidated).toHaveBeenCalledOnce();
    expect(wasm.advance_draft_clock).not.toHaveBeenCalled();
  });
});

type DraftAdapterModule = typeof import("../draft-adapter");

async function loadAdapter(): Promise<DraftAdapterModule> {
  vi.resetModules();
  return import("../draft-adapter");
}

const localView = { status: "Drafting" };
const holderOwner = 12 as LocalFifoOwner;
const prompt = { session_id: "local-0123456789abcdef", seat: 0, generation: 1 };

function mockLocalEngine(): void {
  for (const fn of Object.values(wasm)) {
    if (fn !== wasm.default) fn.mockReset();
  }
  wasm.start_quick_draft.mockReturnValue({ owner: 12, view: localView });
  wasm.start_quick_cube_draft.mockReturnValue({ owner: 12, view: localView });
  wasm.export_local_fifo_session.mockReturnValue('{"pod":"fifo"}');
  wasm.import_local_fifo_session.mockReturnValue({ owner: 24, view: localView });
  wasm.import_draft_session.mockReturnValue(localView);
  wasm.local_fifo_set_llm_drafting.mockReturnValue(localView);
  wasm.create_multiplayer_draft.mockReturnValue({ owner: 30, view: { status: "Lobby" } });
  wasm.export_draft_session.mockReturnValue('{"pod":"legacy"}');
  wasm.export_multiplayer_session.mockReturnValue('{"pod":"multiplayer"}');
  wasm.import_multiplayer_session.mockReturnValue({ owner: 31, view: localView });
}

// Enter an installation that replaces the session, then roll it back.
function rollBack(lease: DraftEngineOperationLease) {
  const installation = lease.beginInstallation();
  lease.importSession('{"pod":"other"}', 2);
  return installation.restore();
}

const startLocal = (lease: DraftEngineOperationLease, drafting: "EngineBots" | "LlmSeats" = "EngineBots") =>
  lease.initialize("pool", 3, 7, drafting, 1000);

describe("installation handle authority", () => {
  beforeEach(() => {
    mockLocalEngine();
  });

  it("refuses_block_through_an_expired_installation_handle", async () => {
    const fresh = await loadAdapter();
    const handle = await fresh.withDraftEngineOperation((lease) => lease.beginInstallation());

    expect(() => handle.block()).toThrow("Draft engine lease expired");

    await fresh.withDraftEngineOperation((lease) => {
      startLocal(lease);
      expect(lease.currentOwner()).not.toBeNull();
    });
    expect(wasm.start_quick_draft).toHaveBeenCalledOnce();
  });

  it("refuses_an_expired_handles_block_inside_a_newer_operations_installation", async () => {
    const fresh = await loadAdapter();
    const older = await fresh.withDraftEngineOperation((lease) => lease.beginInstallation());

    await fresh.withDraftEngineOperation((lease) => {
      const newer = lease.beginInstallation();
      expect(() => older.block()).toThrow("Draft engine lease expired");
      expect(() => newer.assertReady()).not.toThrow();
      expect(newer.restore()).toBeNull();
      expect(() => lease.currentOwner()).not.toThrow();
    });
  });

  it.each(["restore", "commit"] as const)(
    "refuses_block_through_a_handle_a_later_installation_superseded_after_%s",
    async (settle) => {
      const fresh = await loadAdapter();
      await fresh.withDraftEngineOperation((lease) => {
        const earlier = lease.beginInstallation();
        earlier[settle]();
        const later = lease.beginInstallation();

        expect(() => earlier.block()).toThrow("Draft engine installation superseded");
        expect(() => later.assertReady()).not.toThrow();
        expect(() => lease.currentOwner()).not.toThrow();
      });
      await expect(fresh.withDraftEngineOperation((lease) => lease.currentOwner())).resolves.toBeNull();
    },
  );

  it("latches_blocked_when_block_follows_restore_in_the_active_lease", async () => {
    const fresh = await loadAdapter();
    await fresh.withDraftEngineOperation((lease) => {
      startLocal(lease);
      const installation = lease.beginInstallation();
      lease.importSession('{"pod":"other"}', 2);
      installation.restore();
      installation.block();
    });

    await expect(
      fresh.withDraftEngineOperation((lease) => lease.currentOwner()),
    ).rejects.toThrow("Draft engine authority blocked");
  });
});

describe("local runtime restoration", () => {
  beforeEach(() => {
    mockLocalEngine();
  });

  it("restores_a_local_checkpoint_under_the_owner_its_holders_hold", async () => {
    const fresh = await loadAdapter();
    await fresh.withDraftEngineOperation((lease) => {
      startLocal(lease, "LlmSeats");
      rollBack(lease);

      expect(wasm.import_local_fifo_session).toHaveBeenCalledWith('{"pod":"fifo"}', 3);
      expect(wasm.local_fifo_set_llm_drafting).toHaveBeenCalledExactlyOnceWith(
        24,
        '"LlmSeats"',
        expect.any(BigInt),
      );
      lease.localFifoView(holderOwner);
      expect(wasm.local_fifo_view.mock.calls[0][0]).toBe(24);
    });
  });

  const submitDeck = (lease: DraftEngineOperationLease) =>
    lease.localFifoSubmitDeck(holderOwner, ["Island"], [], 5);
  const ownerMethods: Array<[string, keyof typeof wasm, (lease: DraftEngineOperationLease) => unknown]> = [
    ["localFifoSelect", "local_fifo_select", (lease) =>
      lease.localFifoSelect(holderOwner, {
        prompt_id: prompt,
        picked_card_instance_ids: [],
        burned_card_instance_ids: [],
        effect_card_instance_ids: [],
      }, 5)],
    ["localFifoAutoSelect", "local_fifo_auto_select", (lease) => lease.localFifoAutoSelect(holderOwner, prompt, 5)],
    ["localFifoView", "local_fifo_view", (lease) => lease.localFifoView(holderOwner)],
    ["localFifoSetLlmDrafting", "local_fifo_set_llm_drafting", (lease) =>
      lease.localFifoSetLlmDrafting(holderOwner, "LlmSeats", 5)],
    ["localFifoBuildLlmRequests", "local_fifo_build_llm_requests", (lease) =>
      lease.localFifoBuildLlmRequests(holderOwner, "{}", {})],
    ["localFifoResolveLlmPick", "local_fifo_resolve_llm_pick", (lease) =>
      lease.localFifoResolveLlmPick(holderOwner, { promptId: prompt, reply: null }, 5)],
    ["localFifoSubmitDeck", "local_fifo_submit_deck", submitDeck],
    ["localFifoSubmitDeck with a companion", "local_fifo_submit_deck", (lease) =>
      lease.localFifoSubmitDeck(holderOwner, ["Island"], [], 5, "Lutri")],
    ["localFifoSubmitDeck with a copy selection", "local_fifo_submit_deck", (lease) =>
      lease.localFifoSubmitDeck(holderOwner, ["Island"], [], 5, null, ["Island"])],
    ["localFifoSuggestDeck", "local_fifo_suggest_deck", (lease) => lease.localFifoSuggestDeck(holderOwner)],
    ["localFifoSuggestLands", "local_fifo_suggest_lands", (lease) =>
      lease.localFifoSuggestLands(holderOwner, ["Island"])],
    ["localFifoBotDeck", "local_fifo_bot_deck", (lease) => lease.localFifoBotDeck(holderOwner, 1)],
    ["localFifoBoosterPackPoolForGame", "local_fifo_booster_pack_pool_for_game", (lease) =>
      lease.localFifoBoosterPackPoolForGame(holderOwner)],
    ["exportLocalFifoSession", "export_local_fifo_session", (lease) => lease.exportLocalFifoSession(holderOwner)],
    ["applyDraftActionAt", "apply_draft_action_at", (lease) =>
      lease.applyDraftActionAt(holderOwner, { type: "AdvanceClock" }, 5)],
    ["advanceDraftClock", "advance_draft_clock", (lease) => lease.advanceDraftClock(holderOwner, 5)],
    ["freezeDraftClock", "freeze_draft_clock", (lease) => lease.freezeDraftClock(holderOwner, "PausedByHost", 5)],
    ["resumeDraftClock", "resume_draft_clock", (lease) => lease.resumeDraftClock(holderOwner, 5)],
    ["legalDraftAutoSelection", "legal_draft_auto_selection", (lease) =>
      lease.legalDraftAutoSelection(holderOwner, 0, 5)],
  ];

  it.each(ownerMethods)(
    "routes_every_local_fifo_export_through_the_restored_owner: %s",
    async (_method, exportName, call) => {
      const fresh = await loadAdapter();
      await fresh.withDraftEngineOperation((lease) => {
        startLocal(lease);
        rollBack(lease);
        wasm[exportName].mockClear();

        call(lease);

        expect(wasm[exportName]).toHaveBeenCalledOnce();
        expect(wasm[exportName].mock.calls[0][0]).toBe(24);
      });
    },
  );

  it("redeclares_the_drafting_the_engine_was_last_told_after_a_restore", async () => {
    type Setup = (lease: DraftEngineOperationLease) => void;
    const rows: Array<[string, Setup, string]> = [
      ["start", (lease) => startLocal(lease, "LlmSeats"), '"LlmSeats"'],
      ["cube start", (lease) => {
        lease.initializeCube("1 Alpha", "Cube", {
          pod_size: 4,
          pack_count: 2,
          cards_per_pack: 10,
          min_deck_size: 20,
          addable_cards: { policy: "StandardBasics", custom: [] },
        }, 3, 7, "LlmSeats", 1000);
      }, '"LlmSeats"'],
      ["import", (lease) => {
        wasm.import_local_fifo_session.mockReturnValueOnce({ owner: 12, view: localView });
        lease.importLocalFifoSession('{"pod":"saved"}', 3);
      }, '"EngineBots"'],
      ["later declaration", (lease) => {
        startLocal(lease, "EngineBots");
        lease.localFifoSetLlmDrafting(holderOwner, "LlmSeats", 5);
      }, '"LlmSeats"'],
      ["declaration the engine refused", (lease) => {
        startLocal(lease, "LlmSeats");
        wasm.local_fifo_set_llm_drafting.mockImplementationOnce(() => {
          throw new Error("declaration failed");
        });
        expect(() => lease.localFifoSetLlmDrafting(holderOwner, "EngineBots", 5)).toThrow("declaration failed");
      }, '"LlmSeats"'],
    ];

    for (const [, setup, expected] of rows) {
      const fresh = await loadAdapter();
      await fresh.withDraftEngineOperation((lease) => {
        setup(lease);
        wasm.import_local_fifo_session.mockClear();
        wasm.local_fifo_set_llm_drafting.mockClear();

        rollBack(lease);

        expect(wasm.import_local_fifo_session).toHaveBeenCalledOnce();
        expect(wasm.local_fifo_set_llm_drafting).toHaveBeenCalledExactlyOnceWith(
          24,
          expected,
          expect.any(BigInt),
        );
      });
    }
  });

  it("keeps_a_replaced_or_committed_session_refused_and_follows_repeated_restores", async () => {
    const replaced = await loadAdapter();
    await replaced.withDraftEngineOperation((lease) => {
      startLocal(lease);
      rollBack(lease);
      wasm.start_quick_draft.mockReturnValueOnce({ owner: 30, view: localView });
      startLocal(lease);

      lease.localFifoView(holderOwner);
      lease.localFifoView(30 as LocalFifoOwner);

      expect(wasm.local_fifo_view.mock.calls.map((call) => call[0])).toEqual([12, 30]);
    });

    wasm.local_fifo_view.mockClear();
    const committed = await loadAdapter();
    await committed.withDraftEngineOperation((lease) => {
      startLocal(lease);
      const installation = lease.beginInstallation();
      lease.importSession('{"pod":"other"}', 2);
      installation.commit();

      lease.localFifoView(holderOwner);

      expect(wasm.local_fifo_view.mock.calls[0][0]).toBe(12);
    });

    wasm.local_fifo_view.mockClear();
    wasm.import_local_fifo_session.mockReset();
    wasm.import_local_fifo_session
      .mockReturnValueOnce({ owner: 24, view: localView })
      .mockReturnValueOnce({ owner: 36, view: localView });
    const repeated = await loadAdapter();
    await repeated.withDraftEngineOperation((lease) => {
      startLocal(lease);
      rollBack(lease);
      rollBack(lease);

      expect(wasm.import_local_fifo_session).toHaveBeenCalledTimes(2);
      expect(wasm.export_local_fifo_session).toHaveBeenLastCalledWith(24);
      lease.localFifoView(holderOwner);
      expect(wasm.local_fifo_view.mock.calls[0][0]).toBe(36);
    });
  });

  it("redeclares_nothing_for_a_legacy_or_unmutated_restore", async () => {
    const legacy = await loadAdapter();
    await legacy.withDraftEngineOperation((lease) => {
      lease.importSession('{"pod":"legacy"}', 2);
      const installation = lease.beginInstallation();
      lease.importSession('{"pod":"other"}', 2);
      wasm.import_draft_session.mockClear();

      installation.restore();

      expect(wasm.import_draft_session).toHaveBeenCalledWith('{"pod":"legacy"}', 2);
      expect(wasm.local_fifo_set_llm_drafting).not.toHaveBeenCalled();
    });

    const multiplayer = await loadAdapter();
    await multiplayer.withDraftEngineOperation((lease) => {
      lease.createMultiplayerDraft(
        { type: "Set", data: { set_pool_json: "{}" } },
        [],
        "Premier",
        1,
        "POD-MULTI",
        "Swiss",
        "Competitive",
        2,
      );
      const installation = lease.beginInstallation();
      lease.importSession('{"pod":"other"}', 2);

      installation.restore();

      expect(wasm.import_multiplayer_session).toHaveBeenCalledWith('{"pod":"multiplayer"}', 2);
      expect(wasm.local_fifo_set_llm_drafting).not.toHaveBeenCalled();
    });

    const unmutated = await loadAdapter();
    await unmutated.withDraftEngineOperation((lease) => {
      startLocal(lease);
      const prior = lease.currentOwner();
      const installation = lease.beginInstallation();

      expect(installation.restore()).toBe(prior);

      expect(wasm.import_local_fifo_session).not.toHaveBeenCalled();
      expect(wasm.local_fifo_set_llm_drafting).not.toHaveBeenCalled();
    });
  });

  it("latches_blocked_when_the_drafting_cannot_be_redeclared_on_restore", async () => {
    const fresh = await loadAdapter();
    await fresh.withDraftEngineOperation((lease) => {
      startLocal(lease);
      const installation = lease.beginInstallation();
      lease.importSession('{"pod":"other"}', 2);
      wasm.local_fifo_set_llm_drafting.mockImplementationOnce(() => {
        throw new Error("redeclare failed");
      });

      expect(() => installation.restore()).toThrow("redeclare failed");

      expect(wasm.import_local_fifo_session).toHaveBeenCalledOnce();
      expect(() => lease.localFifoView(holderOwner)).toThrow("Draft engine authority blocked");
      expect(wasm.local_fifo_view).not.toHaveBeenCalled();
    });

    await expect(
      fresh.withDraftEngineOperation((lease) => lease.currentOwner()),
    ).rejects.toThrow("Draft engine authority blocked");
  });

  it("restores_a_local_checkpoint_when_a_bound_adapters_replace_fails", async () => {
    const fresh = await loadAdapter();
    let exported = '{"pod":"fifo"}';
    wasm.export_local_fifo_session.mockImplementation(() => exported);
    const onInvalidated = vi.fn();
    const bound = new fresh.DraftAdapter({ onInvalidated });
    await bound.initialize({ pools: [{ code: "TST" }], sequence: ["TST"] }, 3, 7, "LlmSeats", 1000);
    wasm.import_multiplayer_session.mockImplementationOnce(() => {
      exported = '{"pod":"half-replaced"}';
      throw new Error("replace failed");
    });

    await expect(bound.importSession('{"pod":"other"}', 2)).rejects.toThrow("replace failed");

    expect(onInvalidated).toHaveBeenCalledOnce();
    expect(wasm.local_fifo_set_llm_drafting).toHaveBeenCalledExactlyOnceWith(
      24,
      '"LlmSeats"',
      expect.any(BigInt),
    );
    await fresh.withDraftEngineOperation((lease) => {
      lease.localFifoView(holderOwner);
      expect(wasm.local_fifo_view.mock.calls[0][0]).toBe(24);
    });
  });
});

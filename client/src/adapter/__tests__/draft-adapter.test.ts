import { beforeEach, describe, expect, it, vi } from "vitest";

const wasm = vi.hoisted(() => ({
  default: vi.fn(async () => undefined),
  get_view: vi.fn(),
  get_view_for_seat: vi.fn(),
  create_multiplayer_draft: vi.fn(),
  submit_pick_for_seat: vi.fn(),
  submit_deck: vi.fn(),
  local_fifo_submit_deck: vi.fn(),
  submit_deck_for_seat: vi.fn(),
  suggest_lands_for_seat: vi.fn(),
  draft_procedure: vi.fn(),
  check_restorable_draft_session: vi.fn(),
  load_card_database: vi.fn(),
  start_sealed_draft: vi.fn(),
  start_quick_draft: vi.fn(),
  start_quick_cube_draft: vi.fn(),
  export_draft_session: vi.fn(),
  import_draft_session: vi.fn(),
  export_local_fifo_session: vi.fn(),
  import_local_fifo_session: vi.fn(),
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
    wasm.create_multiplayer_draft.mockReturnValue({ status: "Lobby" });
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
      // LAST, and exact-args: the engine reads this boundary positionally, so
      // an argument inserted anywhere but the end silently shifts every one
      // after it. This assertion is what makes that a red test rather than a
      // draft created with the wrong kind or seed.
      3,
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
    wasm.check_restorable_draft_session.mockReturnValue({ type: "Admitted" });
    wasm.load_card_database.mockReturnValue(42);
    await expect(boundA.draftProcedure("Premier", "Swiss")).resolves.toEqual({ pod_size: 8 });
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
    wasm.create_multiplayer_draft.mockReturnValueOnce({ status: "Drafting" });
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
    wasm.create_multiplayer_draft.mockReturnValueOnce({ status: "Drafting" });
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

    wasm.export_draft_session.mockReturnValue('{"pod":"A-v1"}');
    wasm.import_draft_session.mockReturnValueOnce({ status: "Drafting", pick_number: 2 });
    await boundA.importSession('{"pod":"A-v2"}', 2);
    expect(onInvalidatedA).not.toHaveBeenCalled();
    expect(boundA.isCurrent()).toBe(true);

    // Failed external replace after mutating singleton restores checkpoint and retires A
    let currentSingleton = '{"pod":"A-v2"}';
    wasm.export_draft_session.mockImplementation(() => currentSingleton);
    wasm.import_draft_session.mockImplementation((json: string) => {
      currentSingleton = json;
      return { status: "Drafting" };
    });
    wasm.start_sealed_draft.mockImplementationOnce(() => {
      currentSingleton = '{"corrupted":true}';
      throw new Error("sealed failed mid-init");
    });
    await expect(
      new DraftAdapter().initializeSealed({ pools: [], sequence: ["DOM"] }, 2, 99),
    ).rejects.toThrow("sealed failed mid-init");
    expect(wasm.import_draft_session).toHaveBeenCalledWith('{"pod":"A-v2"}', 2);
    expect(currentSingleton).toBe('{"pod":"A-v2"}');
    expect(onInvalidatedA).toHaveBeenCalledOnce();
    await expect(boundA.getViewForSeat(0)).rejects.toThrow("Stale draft engine binding");

    // External unbound Quick replacement invalidates a newly bound adapter
    const onInvalidatedB = vi.fn();
    const boundB = new DraftAdapter({ onInvalidated: onInvalidatedB });
    wasm.create_multiplayer_draft.mockReturnValueOnce({ status: "Drafting" });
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
      return { status: "Drafting" };
    });
    wasm.export_draft_session.mockImplementation(() => legacyJson);
    wasm.import_draft_session.mockImplementation((json: string) => {
      legacyJson = json;
      return { status: "Drafting" };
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
    });

    // Mutated legacy installation restore imports exact checkpoint and mints a fresh owner
    await withDraftEngineOperation((lease) => {
      const priorOwner = lease.currentOwner();
      const inst = lease.beginInstallation();
      lease.importSession('{"pod":"provisional"}', 2);
      expect(legacyJson).toBe('{"pod":"provisional"}');
      const restoredOwner = inst.restore();
      expect(wasm.import_draft_session).toHaveBeenCalledWith('{"pod":"legacy-1"}', 2);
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

    // Local-FIFO checkpoint and restore
    await withDraftEngineOperation((lease) => {
      lease.initialize("pool", 3, 7, "EngineBots", 1000);
      const priorFifo = lease.currentOwner();
      const inst = lease.beginInstallation();
      lease.importSession('{"pod":"override-fifo"}', 2);
      const restoredFifo = inst.restore();
      expect(wasm.import_local_fifo_session).toHaveBeenCalledWith('{"pod":"fifo-1"}', 3);
      expect(restoredFifo).not.toBeNull();
      expect(restoredFifo).not.toBe(priorFifo);
    });
  });

  it("latches blocked authority when installation restore throws or block() is invoked", async () => {
    vi.resetModules();
    const fresh = await import("../draft-adapter");
    wasm.create_multiplayer_draft.mockReturnValueOnce({ status: "Drafting" });
    wasm.export_draft_session.mockReturnValue('{"pod":"before"}');
    wasm.import_draft_session
      .mockReturnValueOnce({ status: "Drafting" })
      .mockImplementationOnce(() => {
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
      return { status: "Drafting" };
    });
    wasm.export_draft_session.mockImplementation(() => currentJson);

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

    wasm.import_draft_session.mockImplementationOnce(() => {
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
    wasm.create_multiplayer_draft.mockReturnValue({ status: "Drafting" });
    const adapter = new DraftAdapter();
    const settings = {
      selection_policy: { burns_per_pick: 0, discard_threshold: 0 },
      review_seconds: 0,
    };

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
    );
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

import { beforeEach, describe, expect, it, vi } from "vitest";

const wasm = vi.hoisted(() => ({
  default: vi.fn(async () => undefined),
  get_view: vi.fn(),
  create_multiplayer_draft: vi.fn(),
  submit_pick_for_seat: vi.fn(),
  submit_deck: vi.fn(),
  local_fifo_submit_deck: vi.fn(),
  submit_deck_for_seat: vi.fn(),
  suggest_lands_for_seat: vi.fn(),
  draft_procedure: vi.fn(),
  start_quick_draft: vi.fn(),
  start_quick_cube_draft: vi.fn(),
}));

vi.mock("@wasm/draft", () => wasm);

import {
  DraftAdapter,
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
});

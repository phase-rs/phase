import { afterEach, describe, expect, it, vi } from "vitest";

const {
  clearDraftHostSession,
  clearOwnedDraftHostSession,
  releaseDraftHostSession,
  saveDraftHostSession,
  saveOwnedDraftHostSession,
} = vi.hoisted(() => ({
  clearDraftHostSession: vi.fn(async () => {}),
  clearOwnedDraftHostSession: vi.fn(async () => {}),
  releaseDraftHostSession: vi.fn(() => true),
  saveDraftHostSession: vi.fn<(id: string, session: unknown) => Promise<void>>(async () => {}),
  saveOwnedDraftHostSession: vi.fn(async () => {}),
}));

vi.mock("../draft-adapter", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../draft-adapter")>();
  return {
    ...actual,
    DraftAdapter: vi.fn().mockImplementation(function () {
      return {};
    }),
  };
});

vi.mock("../../services/draftPersistence", () => ({
  clearDraftHostSession,
  clearOwnedDraftHostSession,
  releaseDraftHostSession,
  saveDraftHostSession,
  saveOwnedDraftHostSession,
}));

import { P2PDraftHost } from "../p2p-draft-host";
import type { DraftPlayerView } from "../draft-adapter";
import {
  DRAFT_PROTOCOL_VERSION, DraftPauseReason, decodeDraftWireMessage, encodeDraftWireMessage,
  type DraftMatchBinding, type DraftP2PMessage,
} from "../../network/draftProtocol";
import type { DraftPeerSession } from "../../network/draftPeerSession";
import { FakeDraftDataConnection } from "../../network/__tests__/fakeDraftDataConnection";
import type { PersistedDraftHostSession } from "../../services/draftPersistence";

type PersistenceHost = {
  adapter: { exportSession: () => Promise<string> };
  draftStarted: boolean;
  persistQueue: Promise<void>;
  persistSessionStrict: () => Promise<void>;
};

type AdmissionHost = PersistenceHost & {
  procedure: { packs_per_player: number; min_deck_size: number };
  handleNewGuest: (session: unknown, displayName: string) => Promise<void>;
  handleReconnect: (session: unknown, draftToken: string) => Promise<void>;
  guestSessions: Map<number, unknown>;
  seatTokens: Map<number, string>;
};

type BackupHost = {
  draftCode: string;
  uploadBackupSnapshot: (snapshot: unknown) => Promise<void>;
};

function recoveredHost(hostDisplayName: string): P2PDraftHost {
  return new P2PDraftHost(
    { id: hostDisplayName } as never,
    () => () => {},
    { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } } as never,
    "Premier",
    8,
    hostDisplayName,
    "Swiss",
    "Casual",
    undefined,
    "shared-recovery",
    "ABCDE",
  );
}

function ephemeralHost(hostDisplayName: string): P2PDraftHost {
  return new P2PDraftHost(
    { id: hostDisplayName } as never,
    () => () => {},
    { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } } as never,
    "Premier",
    8,
    hostDisplayName,
    "Swiss",
    "Casual",
  );
}

/** A guest's deck command as the wire delivers it. */
function deckCommand(submissionId: string): DraftP2PMessage {
  return { type: "draft_submit_deck", submissionId, mainDeck: ["Island"], commanders: [] };
}

describe("P2PDraftHost persistence disposal", () => {
  afterEach(() => {
    vi.clearAllMocks();
  });

  it("redacts canonical Chaos DraftSource assignments before public backup upload", async () => {
    const originalFetch = globalThis.fetch;
    const fetchMock = vi.fn<typeof fetch>(async () => new Response("", { status: 200 }));
    globalThis.fetch = fetchMock;

    try {
      const host = new P2PDraftHost(
        { id: "host-peer" } as never,
        () => () => {},
        { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } } as never,
        "Premier",
        8,
        "Host",
        "Swiss",
        "Casual",
        undefined,
        undefined,
        undefined,
        "https://phase.example",
      );
      const privateHost = host as unknown as BackupHost;
      privateHost.draftCode = "ABC123";
      const snapshot = {
        draftSessionJson: JSON.stringify({
          config: {
            source: {
              type: "Set",
              data: {
                candidate_codes: ["TST", "ALT"],
                assignments: [["TST", "ALT"], ["ALT", "TST"]],
              },
            },
          },
        }),
      };

      await privateHost.uploadBackupSnapshot(snapshot);

      const [, requestInit] = fetchMock.mock.calls[0]!;
      const request = JSON.parse(requestInit?.body as string);
      const publicSnapshot = JSON.parse(request.snapshot_json);
      const publicSession = JSON.parse(publicSnapshot.draftSessionJson);
      expect(publicSession.config.source).toEqual({
        type: "Set",
        data: { candidate_codes: ["TST", "ALT"] },
      });
      expect(JSON.parse(snapshot.draftSessionJson).config.source.data.assignments).toEqual([
        ["TST", "ALT"],
        ["ALT", "TST"],
      ]);
    } finally {
      globalThis.fetch = originalFetch;
    }
  });

  it("uploads a canonical Cube DraftSource unchanged", async () => {
    const originalFetch = globalThis.fetch;
    const fetchMock = vi.fn<typeof fetch>(async () => new Response("", { status: 200 }));
    globalThis.fetch = fetchMock;

    try {
      const host = new P2PDraftHost(
        { id: "host-peer" } as never,
        () => () => {},
        { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } } as never,
        "Premier",
        8,
        "Host",
        "Swiss",
        "Casual",
        undefined,
        undefined,
        undefined,
        "https://phase.example",
      );
      const privateHost = host as unknown as BackupHost;
      privateHost.draftCode = "ABC123";
      const snapshot = {
        draftSessionJson: JSON.stringify({
          config: {
            source: {
              type: "Cube",
              data: { id: "my-cube", name: "My Cube" },
            },
          },
        }),
      };

      await privateHost.uploadBackupSnapshot(snapshot);

      const [, requestInit] = fetchMock.mock.calls[0]!;
      const request = JSON.parse(requestInit?.body as string);
      const publicSnapshot = JSON.parse(request.snapshot_json);
      const publicSession = JSON.parse(publicSnapshot.draftSessionJson);
      expect(publicSession.config.source).toEqual({
        type: "Cube",
        data: { id: "my-cube", name: "My Cube" },
      });
    } finally {
      globalThis.fetch = originalFetch;
    }
  });

  it.each([
    [
      "malformed serialized session",
      "malformed-draft-session-sentinel",
      "malformed-draft-session-sentinel",
    ],
    [
      "serialized array session",
      JSON.stringify(["serialized-array-session-sentinel"]),
      "serialized-array-session-sentinel",
    ],
  ])("drops a %s from the public backup without changing IndexedDB", async (
    _shape,
    draftSessionJson,
    sentinel,
  ) => {
    const originalFetch = globalThis.fetch;
    const fetchMock = vi.fn<typeof fetch>(async () => new Response("", { status: 200 }));
    globalThis.fetch = fetchMock;

    try {
      const host = new P2PDraftHost(
        { id: "host-peer" } as never,
        () => () => {},
        { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } } as never,
        "Premier",
        8,
        "Host",
        "Swiss",
        "Casual",
        undefined,
        undefined,
        undefined,
        "https://phase.example",
      );
      const privateHost = host as unknown as BackupHost;
      privateHost.draftCode = "ABC123";
      const snapshot = { draftSessionJson, publicNote: "retain this outer field" };

      await privateHost.uploadBackupSnapshot(snapshot);

      const [, requestInit] = fetchMock.mock.calls[0]!;
      const request = JSON.parse(requestInit?.body as string);
      const publicSnapshot = JSON.parse(request.snapshot_json);
      expect(publicSnapshot.draftSessionJson).toBeUndefined();
      expect(JSON.stringify(publicSnapshot)).not.toContain(sentinel);
      expect(publicSnapshot.publicNote).toBe("retain this outer field");
      expect(snapshot.draftSessionJson).toBe(draftSessionJson);
      expect(snapshot.draftSessionJson).toContain(sentinel);
    } finally {
      globalThis.fetch = originalFetch;
    }
  });

  it.each([
    ["array", ["direct-array-private-cube-sentinel"]],
    ["number", 73],
    ["boolean", true],
  ])("drops a direct inline %s session from the public backup without changing IndexedDB", async (
    _shape,
    draftSessionJson,
  ) => {
    const originalFetch = globalThis.fetch;
    const fetchMock = vi.fn<typeof fetch>(async () => new Response("", { status: 200 }));
    globalThis.fetch = fetchMock;

    try {
      const host = new P2PDraftHost(
        { id: "host-peer" } as never,
        () => () => {},
        { type: "Cube", data: { cube_list_text: "Secret cube" } } as never,
        "Premier",
        8,
        "Host",
        "Swiss",
        "Casual",
        undefined,
        undefined,
        undefined,
        "https://phase.example",
      );
      const privateHost = host as unknown as BackupHost;
      privateHost.draftCode = "ABC123";
      const snapshot = { draftSessionJson, publicNote: "retain this outer field" };

      await privateHost.uploadBackupSnapshot(snapshot);

      expect(fetchMock).toHaveBeenCalledTimes(1);
      const [, requestInit] = fetchMock.mock.calls[0]!;
      const request = JSON.parse(requestInit?.body as string);
      const publicSnapshot = JSON.parse(request.snapshot_json);
      expect(publicSnapshot.draftSessionJson).toBeUndefined();
      expect(JSON.stringify(publicSnapshot)).not.toContain("direct-array-private-cube-sentinel");
      expect(publicSnapshot.publicNote).toBe("retain this outer field");
      expect(snapshot.draftSessionJson).toBe(draftSessionJson);
    } finally {
      globalThis.fetch = originalFetch;
    }
  });

  // A shared-stack (Winston) draft's live state. `main_stack` is the draw
  // order every pile is dealt from, so publishing it solves the only decision
  // that format contains. This is the TypeScript half of the same
  // deny-by-enumeration redaction `server-core`'s `p2p_backup_guard` performs
  // in Rust; both halves are load-bearing because the host uploads this
  // projection itself, and only the Rust half had a regression test.
  const winstonSharedStack = {
    main_stack: [{ instance_id: "secret-draw-order" }],
    piles: [[], [], []],
    starting_seat: 0,
    active_seat: 0,
    cursor: 0,
    inspected: [0, 0, 0],
    decisions: 0,
  };

  // EVERY SEAT'S DRAFTED CARDS and the booster a seat is mid-pick on. Private in
  // every draft kind, and under a shared stack the format's central secret.
  const winstonPools = [["Seat 0 secret card"], ["Seat 1 secret card"]];
  const winstonCurrentPack = ["Mid-pick secret card"];
  // The boosters a seat has not opened yet — private in EVERY draft kind, which
  // is why this row is not Winston-specific.
  const winstonPacksBySeat = [["Unopened secret booster"]];
  // The seed IS the draw order — stripping the stack while shipping this hands
  // back everything stripping the stack protected.
  const winstonRngSeed = 987654321;

  it.each([
    ["serialized", JSON.stringify({
      booster_pack_pool: ["Nested cube"],
      shared_stack: winstonSharedStack,
      pools: winstonPools,
      current_pack: winstonCurrentPack,
      packs_by_seat: winstonPacksBySeat,
      config: { rng_seed: winstonRngSeed },
    })],
    ["object", {
      booster_pack_pool: ["Nested cube"],
      shared_stack: winstonSharedStack,
      pools: winstonPools,
      current_pack: winstonCurrentPack,
      packs_by_seat: winstonPacksBySeat,
      config: { rng_seed: winstonRngSeed },
    }],
    ["null", null],
  ])("strips every cube source alias, the shared stack, and every seat's pool from a %s public backup without changing IndexedDB", async (_shape, draftSessionJson) => {
    const originalFetch = globalThis.fetch;
    const fetchMock = vi.fn<typeof fetch>(async () => new Response("", { status: 200 }));
    globalThis.fetch = fetchMock;

    try {
      const host = new P2PDraftHost(
        { id: "host-peer" } as never,
        () => () => {},
        { type: "Cube", data: { cube_list_text: "Secret cube" } } as never,
        "Premier",
        8,
        "Host",
        "Swiss",
        "Casual",
        undefined,
        undefined,
        undefined,
        "https://phase.example",
      );
      const privateHost = host as unknown as BackupHost;
      privateHost.draftCode = "ABC123";
      const snapshot = {
        draftSessionJson,
        booster_pack_pool: ["Top level cube"],
        poolInput: { type: "Cube", data: { cube_list_text: "Secret cube", cube_name: "Cube" } },
        matchLaunches: [{
          matchId: "match",
          seat: 0,
          launch: { deckPayload: { booster_pack_pool: ["Launch cube"] } },
        }],
        intergameCommands: [{
          launchPayload: { deckPayload: { booster_pack_pool: ["Intergame cube"] } },
        }],
      };

      await privateHost.uploadBackupSnapshot(snapshot);

      const [, requestInit] = fetchMock.mock.calls[0]!;
      const request = JSON.parse(requestInit?.body as string);
      const publicSnapshot = JSON.parse(request.snapshot_json);
      expect(publicSnapshot.booster_pack_pool).toBeUndefined();
      expect(publicSnapshot.poolInput.data.cube_list_text).toBeUndefined();
      // The whole launch deck payload is removed (decks are another seat's private
      // contents), which also removes the booster pool it carried.
      expect(publicSnapshot.matchLaunches[0].launch.deckPayload).toBeUndefined();
      expect(publicSnapshot.intergameCommands[0].launchPayload.deckPayload).toBeUndefined();
      // The nested draft-session legs. `booster_pack_pool` is the REACH-GUARD
      // for `shared_stack`: it proves the nested redactor demonstrably ran on
      // this fixture, so an absent `shared_stack` is a redaction and not a
      // field the fixture never carried. The IndexedDB half of each pair is
      // what proves the authority copy is untouched and still resumable.
      if (typeof snapshot.draftSessionJson === "string") {
        expect(JSON.parse(publicSnapshot.draftSessionJson).booster_pack_pool).toBeUndefined();
        expect(JSON.parse(publicSnapshot.draftSessionJson).shared_stack).toBeUndefined();
        expect(JSON.parse(publicSnapshot.draftSessionJson).pools).toBeUndefined();
        expect(JSON.parse(publicSnapshot.draftSessionJson).current_pack).toBeUndefined();
        expect(JSON.parse(publicSnapshot.draftSessionJson).packs_by_seat).toBeUndefined();
        expect(JSON.parse(publicSnapshot.draftSessionJson).config.rng_seed).toBe(0);
        expect(JSON.parse(snapshot.draftSessionJson).booster_pack_pool).toEqual(["Nested cube"]);
        expect(JSON.parse(snapshot.draftSessionJson).shared_stack).toEqual(winstonSharedStack);
        expect(JSON.parse(snapshot.draftSessionJson).pools).toEqual(winstonPools);
        expect(JSON.parse(snapshot.draftSessionJson).current_pack).toEqual(winstonCurrentPack);
        expect(JSON.parse(snapshot.draftSessionJson).packs_by_seat).toEqual(winstonPacksBySeat);
        expect(JSON.parse(snapshot.draftSessionJson).config.rng_seed).toBe(winstonRngSeed);
      } else if (snapshot.draftSessionJson && typeof snapshot.draftSessionJson === "object") {
        expect(publicSnapshot.draftSessionJson.booster_pack_pool).toBeUndefined();
        expect(publicSnapshot.draftSessionJson.shared_stack).toBeUndefined();
        expect(publicSnapshot.draftSessionJson.pools).toBeUndefined();
        expect(publicSnapshot.draftSessionJson.current_pack).toBeUndefined();
        expect(publicSnapshot.draftSessionJson.packs_by_seat).toBeUndefined();
        expect(publicSnapshot.draftSessionJson.config.rng_seed).toBe(0);
        const retained = snapshot.draftSessionJson as {
          booster_pack_pool: string[];
          shared_stack: typeof winstonSharedStack;
          pools: string[][];
          current_pack: string[];
          packs_by_seat: string[][];
          config: { rng_seed: number };
        };
        expect(retained.booster_pack_pool).toEqual(["Nested cube"]);
        expect(retained.shared_stack).toEqual(winstonSharedStack);
        expect(retained.pools).toEqual(winstonPools);
        expect(retained.current_pack).toEqual(winstonCurrentPack);
        expect(retained.packs_by_seat).toEqual(winstonPacksBySeat);
        expect(retained.config.rng_seed).toBe(winstonRngSeed);
      } else {
        expect(publicSnapshot.draftSessionJson).toBeNull();
      }
      // Whole-projection sentinel: the draw order must not survive ANYWHERE in
      // the uploaded payload, including a field this test does not enumerate.
      expect(JSON.stringify(publicSnapshot)).not.toContain("secret-draw-order");
      expect(snapshot.booster_pack_pool).toEqual(["Top level cube"]);
      expect(snapshot.poolInput.data.cube_list_text).toBe("Secret cube");
      expect(snapshot.matchLaunches[0].launch.deckPayload.booster_pack_pool).toEqual(["Launch cube"]);
      expect(snapshot.intergameCommands[0].launchPayload.deckPayload.booster_pack_pool).toEqual(["Intergame cube"]);
    } finally {
      globalThis.fetch = originalFetch;
    }
  });

  it("fences a disposed recovery's queued save before a newer recovery can persist", async () => {
    const stale = recoveredHost("Stale host");
    const stalePrivate = stale as unknown as PersistenceHost;
    stalePrivate.draftStarted = true;
    let resolveStaleExport!: (session: string) => void;
    stalePrivate.adapter.exportSession = vi.fn(() => new Promise<string>((resolve) => {
      resolveStaleExport = resolve;
    }));
    void stalePrivate.persistSessionStrict().catch(() => {});
    await Promise.resolve();
    expect(stalePrivate.adapter.exportSession).toHaveBeenCalledOnce();

    // Route cancellation disposes the stale recovery while its queued snapshot
    // is still loading. The fence must be set before this promise can continue.
    const disposeStale = stale.dispose();

    const current = recoveredHost("Current host");
    const currentPrivate = current as unknown as PersistenceHost;
    currentPrivate.draftStarted = false;
    void currentPrivate.persistSessionStrict().catch(() => {});
    await currentPrivate.persistQueue;

    expect(saveDraftHostSession).toHaveBeenCalledTimes(1);
    expect(saveDraftHostSession).toHaveBeenLastCalledWith(
      "shared-recovery",
      expect.objectContaining({ hostDisplayName: "Current host" }),
    );

    resolveStaleExport("{\"status\":\"Drafting\"}");
    await disposeStale;

    expect(saveDraftHostSession).toHaveBeenCalledTimes(1);
    await current.dispose();
  });

  it("finishes draft termination after a guest notification send fails", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as PersistenceHost & {
      hostPeer: { destroy: ReturnType<typeof vi.fn> };
      hostConnectionUnsub: ReturnType<typeof vi.fn>;
      guestSessions: Map<number, unknown>;
      persistenceClosed: boolean;
    };
    const failure = new Error("guest transport closed");
    const failedSession = { send: vi.fn(async () => { throw failure; }), close: vi.fn() };
    const liveSession = { send: vi.fn(async () => {}), close: vi.fn() };
    privateHost.guestSessions.set(1, failedSession);
    privateHost.guestSessions.set(2, liveSession);
    privateHost.hostPeer.destroy = vi.fn();
    const hostConnectionUnsub = vi.fn();
    privateHost.hostConnectionUnsub = hostConnectionUnsub;
    void privateHost.persistSessionStrict().catch(() => {});
    await privateHost.persistQueue;
    expect(saveDraftHostSession).toHaveBeenCalledWith("shared-recovery", expect.any(Object));

    const dispose = vi.spyOn(host, "dispose");
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      const termination = host.terminateDraft();
      expect(privateHost.persistenceClosed).toBe(true);
      await expect(termination).resolves.toBeUndefined();

      const notification = { type: "draft_host_left", reason: "Host left the draft" };
      expect(failedSession.send).toHaveBeenCalledWith(notification);
      expect(liveSession.send).toHaveBeenCalledWith(notification);
      expect(warn).toHaveBeenCalledWith("[P2PDraftHost] termination notification failed:", failure);
      expect(clearDraftHostSession).toHaveBeenCalledExactlyOnceWith("shared-recovery");
      expect(liveSession.send).toHaveBeenCalledBefore(clearDraftHostSession);
      expect(clearDraftHostSession).toHaveBeenCalledBefore(dispose);
      expect(dispose).toHaveBeenCalledOnce();
      expect(hostConnectionUnsub).toHaveBeenCalledOnce();
      expect(privateHost.hostConnectionUnsub).toBeNull();
      expect(failedSession.close).toHaveBeenCalledOnce();
      expect(liveSession.close).toHaveBeenCalledOnce();
      expect(privateHost.guestSessions.size).toBe(0);
      expect(privateHost.hostPeer.destroy).toHaveBeenCalledOnce();
      expect(liveSession.close).toHaveBeenCalledBefore(privateHost.hostPeer.destroy);
    } finally {
      warn.mockRestore();
      dispose.mockRestore();
      await host.dispose();
    }
  });

  it.each(["fresh", "duplicate"] as const)(
    "retains a %s settlement receipt after acknowledgement send failure and accepts an exact retry once",
    async (attempt) => {
      const host = recoveredHost("Host");
      const privateHost = host as unknown as {
        adapter: {
          reportMatchResult: ReturnType<typeof vi.fn>;
          getViewForSeat: ReturnType<typeof vi.fn>;
          exportSession: ReturnType<typeof vi.fn>;
        };
        draftStarted: boolean;
        guestSessions: Map<number, unknown>;
        matchBindings: Map<string, DraftMatchBinding>;
        settlementReceipts: Map<string, { receiptId: string; revision: number }>;
        settlementOutbox: Map<string, unknown>;
        handleGuestMessage: (seat: number, message: DraftP2PMessage) => Promise<void>;
      };
      const binding: DraftMatchBinding = {
        podId: "draft-1", matchId: "match-12", round: 1,
        sessionKey: "session-1", lease: "lease-1", nonce: "nonce-1", revision: 0,
        matchAuthoritySeat: 1,
      };
      const view = {
        status: "MatchInProgress",
        current_round: 1,
        pairings: [{ match_id: binding.matchId, round: 1, seat_a: 1, seat_b: 2 }],
      };
      privateHost.draftStarted = true;
      privateHost.adapter.reportMatchResult = vi.fn(async () => view);
      privateHost.adapter.getViewForSeat = vi.fn(async () => view);
      privateHost.adapter.exportSession = vi.fn(async () => JSON.stringify(view));
      privateHost.matchBindings.set(binding.matchId, binding);
      const sendAck = vi.fn<(message: DraftP2PMessage) => Promise<void>>(async () => {});
      privateHost.guestSessions.set(1, {
        send: async (message: DraftP2PMessage) => {
          if (message.type === "draft_match_settlement_ack") await sendAck(message);
        },
        close: vi.fn(),
      });
      const settlement: DraftP2PMessage = {
        type: "draft_match_settlement",
        settlement: { binding, receiptId: "receipt-1", winnerSeat: 1 },
      };
      const acknowledgement = {
        type: "draft_match_settlement_ack", matchId: binding.matchId, receiptId: "receipt-1", revision: 0,
      };
      const failure = new Error("acknowledgement transport closed");
      const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
      try {
        if (attempt === "duplicate") {
          await privateHost.handleGuestMessage(1, settlement);
          expect(sendAck).toHaveBeenCalledExactlyOnceWith(acknowledgement);
          sendAck.mockClear();
        }
        sendAck.mockRejectedValueOnce(failure);

        await privateHost.handleGuestMessage(1, settlement);

        await vi.waitFor(() => expect(warn).toHaveBeenCalledWith(
          "[P2PDraftHost] settlement acknowledgement failed:", failure,
        ));
        expect(sendAck).toHaveBeenCalledExactlyOnceWith(acknowledgement);
        expect(privateHost.settlementReceipts.get(binding.matchId)).toEqual({ receiptId: "receipt-1", revision: 0 });
        expect(privateHost.settlementOutbox.size).toBe(0);
        expect(saveDraftHostSession).toHaveBeenLastCalledWith("shared-recovery", expect.objectContaining({
          settlementReceipts: [{ matchId: binding.matchId, receiptId: "receipt-1", revision: 0 }],
          settlementOutbox: [],
        }));
        expect(saveDraftHostSession).toHaveBeenCalledBefore(sendAck);

        await privateHost.handleGuestMessage(1, settlement);

        expect(sendAck).toHaveBeenCalledTimes(2);
        expect(sendAck).toHaveBeenLastCalledWith(acknowledgement);
        expect(privateHost.adapter.reportMatchResult).toHaveBeenCalledExactlyOnceWith(binding.matchId, 1);
        expect(warn).toHaveBeenCalledOnce();
      } finally {
        warn.mockRestore();
        await host.dispose();
      }
    },
  );

  it("releases pause and reconnect state when a disconnected seat becomes a bot or is kicked", async () => {
    const host = ephemeralHost("Host");
    const privateHost = host as unknown as {
      adapter: { replaceSeatWithBot: ReturnType<typeof vi.fn>; getViewForSeat: ReturnType<typeof vi.fn> };
      disconnectedSeats: Map<number, { disconnectedAt: number; timer: ReturnType<typeof setTimeout> | null }>;
      expiredDisconnectedSeats: Set<number>;
      seatTokens: Map<number, string>;
      seatNames: Map<number, string>;
      paused: boolean;
      replaceSeatWithBot: (seat: number) => Promise<void>;
      kickPlayerDurably: (seat: number, reason: string) => Promise<void>;
    };
    privateHost.adapter.replaceSeatWithBot = vi.fn(async () => ({}));
    privateHost.adapter.getViewForSeat = vi.fn(async () => ({ status: "Lobby" }));
    privateHost.disconnectedSeats.set(1, { disconnectedAt: Date.now(), timer: setTimeout(() => {}, 60_000) });
    privateHost.expiredDisconnectedSeats.add(1);
    privateHost.seatTokens.set(1, "guest-token");
    privateHost.seatNames.set(1, "Guest");
    privateHost.paused = true;

    await privateHost.replaceSeatWithBot(1);

    expect(privateHost.disconnectedSeats.has(1)).toBe(false);
    expect(privateHost.expiredDisconnectedSeats.has(1)).toBe(false);
    expect(privateHost.seatTokens.has(1)).toBe(false);
    expect(privateHost.seatNames.has(1)).toBe(false);
    expect(privateHost.paused).toBe(false);

    privateHost.disconnectedSeats.set(2, { disconnectedAt: Date.now(), timer: null });
    privateHost.paused = true;
    await privateHost.kickPlayerDurably(2, "Kicked");
    expect(privateHost.paused).toBe(false);
    await host.dispose();
  });

  it("refuses to start a lobby while a retained guest is reconnecting", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as {
      adapter: { createMultiplayerDraft: ReturnType<typeof vi.fn> };
      disconnectedSeats: Map<number, { deadlineAt: number; timer: ReturnType<typeof setTimeout> | null }>;
      draftStarted: boolean;
    };
    privateHost.adapter.createMultiplayerDraft = vi.fn(async () => {});
    privateHost.disconnectedSeats.set(1, { deadlineAt: Date.now() + 60_000, timer: null });

    await expect(host.startDraft()).rejects.toThrow("Cannot start draft while a player is reconnecting");

    expect(privateHost.adapter.createMultiplayerDraft).not.toHaveBeenCalled();
    expect(privateHost.draftStarted).toBe(false);
    await host.dispose();
  });

  it("persists a deck receipt before ack and treats its exact retry as idempotent", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as {
      adapter: {
        submitDeckForSeat: ReturnType<typeof vi.fn>;
        getViewForSeat: ReturnType<typeof vi.fn>;
        exportSession: ReturnType<typeof vi.fn>;
      };
      draftStarted: boolean;
      guestSessions: Map<number, { send: ReturnType<typeof vi.fn> }>;
      handleGuestMessage: (seat: number, message: DraftP2PMessage) => Promise<void>;
    };
    const view = {
      status: "Deckbuilding",
      // Required from v30 on: the protocol is compared for EXACT equality at the
      // handshake, so a frame without it is malformed rather than old.
      distribution: "PickAndPass",
      seats: [{ has_submitted_deck: false, is_bot: false }],
    };
    privateHost.draftStarted = true;
    privateHost.adapter.submitDeckForSeat = vi.fn(async () => view);
    privateHost.adapter.getViewForSeat = vi.fn(async () => view);
    privateHost.adapter.exportSession = vi.fn(async () => "{\"status\":\"Deckbuilding\"}");
    const session = { send: vi.fn(async () => {}) };
    privateHost.guestSessions.set(1, session);

    await privateHost.handleGuestMessage(1, deckCommand("submission-1"));
    expect(saveDraftHostSession).toHaveBeenCalledWith("shared-recovery", expect.objectContaining({
      deckSubmissionReceipts: [{
        seat: 1, submissionId: "submission-1", payloadFingerprint: expect.any(String), acceptedRevision: 1,
      }],
    }));
    expect(saveDraftHostSession).toHaveBeenCalledBefore(session.send);
    expect(session.send).toHaveBeenCalledWith(expect.objectContaining({
      type: "draft_deck_submit_ack",
      submissionId: "submission-1",
      acceptedRevision: 1,
    }));

    session.send.mockClear();
    await privateHost.handleGuestMessage(1, deckCommand("submission-1"));
    expect(privateHost.adapter.submitDeckForSeat).toHaveBeenCalledOnce();
    expect(session.send).toHaveBeenCalledWith(expect.objectContaining({
      type: "draft_deck_submit_ack",
      submissionId: "submission-1",
      acceptedRevision: 1,
    }));
  });

  it("reuses the host deck receipt after a failed immutable snapshot", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as {
      adapter: {
        submitDeckForSeat: ReturnType<typeof vi.fn>;
        getViewForSeat: ReturnType<typeof vi.fn>;
        exportSession: ReturnType<typeof vi.fn>;
      };
      draftStarted: boolean;
    };
    const view = {
      status: "Deckbuilding",
      // Required from v30 on: the protocol is compared for EXACT equality at the
      // handshake, so a frame without it is malformed rather than old.
      distribution: "PickAndPass",
      seats: [{ has_submitted_deck: false, is_bot: false }],
    };
    privateHost.draftStarted = true;
    privateHost.adapter.submitDeckForSeat = vi.fn(async () => view);
    privateHost.adapter.getViewForSeat = vi.fn(async () => view);
    privateHost.adapter.exportSession = vi.fn(async () => "{\"status\":\"Deckbuilding\"}");
    saveDraftHostSession
      .mockRejectedValueOnce(new Error("IDB unavailable"))
      .mockResolvedValue(undefined);

    await expect(host.submitHostDeck(["Island"], [])).rejects.toThrow("IDB unavailable");
    await host.submitHostDeck(["Island"], []);

    // Retrying invokes the durable receipt path and flushes its captured
    // snapshot; it does not invoke the deck reducer twice.
    expect(privateHost.adapter.submitDeckForSeat).toHaveBeenCalledOnce();
  });

  it("serializes concurrent host deck submits into one reducer command", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as {
      adapter: {
        submitDeckForSeat: ReturnType<typeof vi.fn>;
        getViewForSeat: ReturnType<typeof vi.fn>;
        exportSession: ReturnType<typeof vi.fn>;
      };
      draftStarted: boolean;
    };
    const view = { status: "Deckbuilding", seats: [{ has_submitted_deck: false, is_bot: false }] };
    privateHost.draftStarted = true;
    privateHost.adapter.submitDeckForSeat = vi.fn(async () => view);
    privateHost.adapter.getViewForSeat = vi.fn(async () => view);
    privateHost.adapter.exportSession = vi.fn(async () => "{\"status\":\"Deckbuilding\"}");

    await Promise.all([host.submitHostDeck(["Island"], []), host.submitHostDeck(["Island"], [])]);

    expect(privateHost.adapter.submitDeckForSeat).toHaveBeenCalledOnce();
    expect(saveDraftHostSession).toHaveBeenCalledWith("shared-recovery", expect.objectContaining({
      deckSubmissionReceipts: [expect.objectContaining({ seat: 0 })],
    }));
  });

  it("rejects a host deck before draft start without invoking the reducer", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as {
      adapter: { submitDeckForSeat: ReturnType<typeof vi.fn> };
    };
    privateHost.adapter.submitDeckForSeat = vi.fn();

    await expect(host.submitHostDeck(["Island"], [])).rejects.toThrow("Draft not started");

    expect(privateHost.adapter.submitDeckForSeat).not.toHaveBeenCalled();
  });

  it("retains a guest deck command after a failed save and replays it once after host recovery", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as {
      adapter: {
        submitDeckForSeat: ReturnType<typeof vi.fn>;
        getViewForSeat: ReturnType<typeof vi.fn>;
        exportSession: ReturnType<typeof vi.fn>;
      };
      draftStarted: boolean;
      guestSessions: Map<number, { send: ReturnType<typeof vi.fn> }>;
      generatePairingsInner: ReturnType<typeof vi.fn>;
      handleGuestMessage: (seat: number, message: DraftP2PMessage) => Promise<void>;
    };
    const view = { status: "Pairing", seats: [{ has_submitted_deck: true, is_bot: false }] };
    privateHost.draftStarted = true;
    privateHost.adapter.submitDeckForSeat = vi.fn(async () => view);
    privateHost.adapter.getViewForSeat = vi.fn(async () => view);
    privateHost.adapter.exportSession = vi.fn(async () => "{\"status\":\"Deckbuilding\"}");
    privateHost.generatePairingsInner = vi.fn(async () => {});
    const session = { send: vi.fn(async () => {}) };
    privateHost.guestSessions.set(1, session);
    saveDraftHostSession.mockRejectedValueOnce(new Error("IDB unavailable"));

    await expect(privateHost.handleGuestMessage(1, deckCommand("submission-1")))
      .rejects.toThrow("IDB unavailable");
    expect(session.send).toHaveBeenCalledWith(expect.objectContaining({
      type: "draft_error", submissionId: "submission-1", submissionDisposition: "Retryable",
    }));

    await privateHost.handleGuestMessage(1, deckCommand("submission-1"));
    expect(privateHost.generatePairingsInner).toHaveBeenCalledOnce();
    const recoveredSnapshot = saveDraftHostSession.mock.calls[
      saveDraftHostSession.mock.calls.length - 1
    ]?.[1] as Record<string, unknown>;
    const recovered = recoveredHost("Host");
    await recovered.restoreFromPersisted({ ...recoveredSnapshot, draftSessionJson: null } as never);
    const recoveredPrivate = recovered as unknown as {
      adapter: {
        submitDeckForSeat: ReturnType<typeof vi.fn>;
        getViewForSeat: ReturnType<typeof vi.fn>;
        exportSession: ReturnType<typeof vi.fn>;
      };
      draftStarted: boolean;
      guestSessions: Map<number, { send: ReturnType<typeof vi.fn> }>;
      generatePairingsInner: ReturnType<typeof vi.fn>;
      handleGuestMessage: (seat: number, message: DraftP2PMessage) => Promise<void>;
    };
    recoveredPrivate.adapter.submitDeckForSeat = vi.fn(async () => view);
    recoveredPrivate.adapter.getViewForSeat = vi.fn(async () => ({ ...view, status: "MatchInProgress" }));
    recoveredPrivate.adapter.exportSession = vi.fn(async () => "{\"status\":\"Deckbuilding\"}");
    recoveredPrivate.generatePairingsInner = vi.fn(async () => {});
    const recoveredSession = { send: vi.fn(async () => {}) };
    recoveredPrivate.guestSessions.set(1, recoveredSession);
    await recoveredPrivate.handleGuestMessage(1, deckCommand("submission-1"));

    // Reach: the recovered host answered the retried command from its receipt.
    expect(recoveredSession.send).toHaveBeenCalledWith(expect.objectContaining({
      type: "draft_deck_submit_ack", submissionId: "submission-1",
    }));
    expect(privateHost.adapter.submitDeckForSeat).toHaveBeenCalledOnce();
    expect(recoveredPrivate.adapter.submitDeckForSeat).not.toHaveBeenCalled();
    expect(recoveredPrivate.generatePairingsInner).not.toHaveBeenCalled();
  });

  it("runs a connection's deck commands one at a time and settles each on its own command", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as {
      adapter: {
        submitDeckForSeat: ReturnType<typeof vi.fn>;
        getViewForSeat: ReturnType<typeof vi.fn>;
        exportSession: ReturnType<typeof vi.fn>;
      };
      draftStarted: boolean;
      guestSessions: Map<number, { send: ReturnType<typeof vi.fn> }>;
      handleGuestSessionMessage: (seat: number, message: DraftP2PMessage, session: unknown) => void;
      mutationQueue: Promise<void>;
    };
    const view = { status: "Deckbuilding", seats: [{ has_submitted_deck: false, is_bot: false }] };
    let releaseFirst!: () => void;
    const firstReduced = new Promise<void>((resolve) => { releaseFirst = resolve; });
    privateHost.draftStarted = true;
    privateHost.adapter.submitDeckForSeat = vi.fn()
      .mockImplementationOnce(async () => { await firstReduced; return view; })
      .mockImplementation(async () => view);
    privateHost.adapter.getViewForSeat = vi.fn(async () => view);
    privateHost.adapter.exportSession = vi.fn(async () => "{\"status\":\"Deckbuilding\"}");
    const session = { send: vi.fn(async (_message: DraftP2PMessage) => {}) };
    privateHost.guestSessions.set(1, session);
    saveDraftHostSession.mockRejectedValueOnce(new Error("IDB unavailable"));
    const reported = vi.spyOn(console, "error").mockImplementation(() => {});

    privateHost.handleGuestSessionMessage(1, deckCommand("submission-1"), session);
    privateHost.handleGuestSessionMessage(1, deckCommand("submission-2"), session);
    await vi.waitFor(() => expect(privateHost.adapter.submitDeckForSeat).toHaveBeenCalledOnce());
    // The second command waits behind the first, which is still in its reducer.
    await Promise.resolve();
    expect(privateHost.adapter.submitDeckForSeat).toHaveBeenCalledOnce();

    releaseFirst();
    await vi.waitFor(() => expect(privateHost.adapter.submitDeckForSeat).toHaveBeenCalledTimes(2));
    await privateHost.mutationQueue;

    const outcomes = session.send.mock.calls.flatMap(([message]): { type: string; submissionId?: string; disposition?: string }[] => {
      switch (message.type) {
        case "draft_error":
          return [{ type: message.type, submissionId: message.submissionId, disposition: message.submissionDisposition }];
        case "draft_deck_submit_ack":
          return [{ type: message.type, submissionId: message.submissionId }];
        default:
          return [];
      }
    });
    expect(outcomes).toEqual([
      { type: "draft_error", submissionId: "submission-1", disposition: "Retryable" },
      { type: "draft_deck_submit_ack", submissionId: "submission-2" },
    ]);
    // Reach: the first command failed inside the queue's detached mutation.
    expect(reported).toHaveBeenCalledWith(
      "[P2PDraftHost] guest message failed:",
      expect.objectContaining({ message: "IDB unavailable" }),
    );
    reported.mockRestore();
  });

  it("generates pairings once for an ordinarily durable final deck submission", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as {
      adapter: {
        submitDeckForSeat: ReturnType<typeof vi.fn>;
        getViewForSeat: ReturnType<typeof vi.fn>;
        exportSession: ReturnType<typeof vi.fn>;
      };
      draftStarted: boolean;
      generatePairingsInner: ReturnType<typeof vi.fn>;
    };
    const view = { status: "Pairing", seats: [{ has_submitted_deck: true, is_bot: false }] };
    privateHost.draftStarted = true;
    privateHost.adapter.submitDeckForSeat = vi.fn(async () => view);
    privateHost.adapter.getViewForSeat = vi.fn(async () => view);
    privateHost.adapter.exportSession = vi.fn(async () => "{\"status\":\"Pairing\"}");
    privateHost.generatePairingsInner = vi.fn(async () => {});

    await host.submitHostDeck(["Island"], []);

    expect(privateHost.adapter.submitDeckForSeat).toHaveBeenCalledOnce();
    expect(privateHost.generatePairingsInner).toHaveBeenCalledOnce();
  });

  it("keeps round advancement invisible until its first durable snapshot commits", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as {
      adapter: { advanceRound: ReturnType<typeof vi.fn>; exportSession: ReturnType<typeof vi.fn> };
      draftStarted: boolean;
      generatePairingsInner: ReturnType<typeof vi.fn>;
    };
    privateHost.draftStarted = true;
    privateHost.adapter.advanceRound = vi.fn(async () => {});
    privateHost.adapter.exportSession = vi.fn(async () => "{\"status\":\"Pairing\"}");
    privateHost.generatePairingsInner = vi.fn(async () => {});
    const events = vi.fn();
    host.onEvent(events);
    let releaseSave!: () => void;
    saveDraftHostSession.mockImplementationOnce(() => new Promise<void>((resolve) => {
      releaseSave = resolve;
    }));

    const advance = host.advanceRound();
    await vi.waitFor(() => expect(saveDraftHostSession).toHaveBeenCalledOnce());
    expect(events).not.toHaveBeenCalledWith({ type: "roundAdvanced" });
    expect(privateHost.generatePairingsInner).not.toHaveBeenCalled();

    releaseSave();
    await advance;
    expect(events).toHaveBeenCalledWith({ type: "roundAdvanced" });
    expect(privateHost.generatePairingsInner).toHaveBeenCalledOnce();
  });

  it("persists recovered grace expiry once and never rearms an expired seat", async () => {
    vi.useFakeTimers();
    try {
      const host = recoveredHost("Host");
      const privateHost = host as unknown as {
        adapter: { setSeatConnected: ReturnType<typeof vi.fn>; exportSession: ReturnType<typeof vi.fn> };
        draftStarted: boolean;
        seatTokens: Map<number, string>;
        armRecoveredGuestGrace: (deadlines: Record<number, number>) => boolean;
        expiredDisconnectedSeats: Set<number>;
        disconnectedSeats: Map<number, unknown>;
      };
      privateHost.draftStarted = true;
      privateHost.seatTokens.set(1, "guest-token");
      privateHost.adapter.setSeatConnected = vi.fn(async () => {});
      privateHost.adapter.exportSession = vi.fn(async () => "{\"status\":\"Drafting\"}");
      privateHost.armRecoveredGuestGrace({ 1: Date.now() + 5 * 60_000 });

      await vi.advanceTimersByTimeAsync(5 * 60_000);
      expect(privateHost.expiredDisconnectedSeats.has(1)).toBe(true);
      const expiredSnapshot = saveDraftHostSession.mock.calls[
        saveDraftHostSession.mock.calls.length - 1
      ]?.[1] as Record<string, unknown>;
      expect(expiredSnapshot).toMatchObject({ expiredDisconnectedSeats: [1] });

      const recovered = recoveredHost("Host");
      await recovered.restoreFromPersisted({
        ...expiredSnapshot,
        draftSessionJson: null,
      } as never);
      const recoveredPrivate = recovered as unknown as {
        expiredDisconnectedSeats: Set<number>;
        disconnectedSeats: Map<number, unknown>;
        handleReconnect: (session: unknown, token: string) => Promise<void>;
      };
      expect(recoveredPrivate.expiredDisconnectedSeats.has(1)).toBe(true);
      expect(recoveredPrivate.disconnectedSeats.has(1)).toBe(false);
      const reconnectSession = {
        send: vi.fn(async () => {}),
        close: vi.fn(),
      };
      await recoveredPrivate.handleReconnect(reconnectSession, "guest-token");
      expect(reconnectSession.send).toHaveBeenCalledWith(expect.objectContaining({
        type: "draft_reconnect_rejected",
        kind: "NoReconnectWindow",
      }));
      const savesBeforeAdvance = saveDraftHostSession.mock.calls.length;
      await vi.advanceTimersByTimeAsync(5 * 60_000);
      expect(saveDraftHostSession).toHaveBeenCalledTimes(savesBeforeAdvance);
    } finally {
      vi.useRealTimers();
    }
  });

  it("durably revokes a lobby seat before acknowledging its explicit leave", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as {
      guestSessions: Map<number, unknown>;
      seatTokens: Map<number, string>;
      seatNames: Map<number, string>;
      handleGuestMessage: (seat: number, message: unknown, session: unknown) => Promise<void>;
    };
    const session = { onDisconnect: vi.fn(() => vi.fn()), send: vi.fn(async () => {}), close: vi.fn() };
    privateHost.guestSessions.set(1, session);
    privateHost.seatTokens.set(1, "leave-token");
    privateHost.seatNames.set(1, "Guest");

    await privateHost.handleGuestMessage(1, {
      type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
    }, session);

    expect(saveDraftHostSession).toHaveBeenCalledBefore(session.send);
    expect(session.send).toHaveBeenCalledWith({
      type: "draft_leave_ack", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
    });
    expect(privateHost.seatTokens.has(1)).toBe(false);
    expect(privateHost.seatNames.has(1)).toBe(false);
  });

  it.each(["lobby", "started draft"] as const)(
    "publishes a durable %s leave when the departing connection closes before its acknowledgement",
    async (phase) => {
      vi.useFakeTimers();
      let acceptConnection!: Parameters<ConstructorParameters<typeof P2PDraftHost>[1]>[0];
      const host = new P2PDraftHost(
        { id: "host" } as never,
        (handler) => { acceptConnection = handler; return () => {}; },
        { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } } as never,
        "Premier", 3, "Host", "Swiss", "Competitive", undefined, "shared-recovery", "ABCDE",
      );
      const privateHost = host as unknown as {
        adapter: {
          draftProcedure: ReturnType<typeof vi.fn>;
          createMultiplayerDraft: ReturnType<typeof vi.fn>;
          setSeatConnected: ReturnType<typeof vi.fn>;
          getViewForSeat: ReturnType<typeof vi.fn>;
          exportSession: ReturnType<typeof vi.fn>;
        };
        guestSessions: Map<number, DraftPeerSession>;
        mutationQueue: Promise<void>;
        persistQueue: Promise<void>;
        timerContext: string | null;
        timerInterval: ReturnType<typeof setInterval> | null;
        frozenTimer: { context: string; remainingMs: number } | null;
        paused: boolean;
      };
      let draftView: DraftPlayerView;
      privateHost.adapter.draftProcedure = vi.fn(async () => ({
        packs_per_player: 3, min_deck_size: 40, launch_capability: "None", commanders_required: 0,
        pick_selection_mode: "Direct", match_config: { match_type: "Bo1" },
        // `buildLobbyView` copies this straight from the procedure, and every
        // participant frame carries it from v30 on.
        distribution: "PickAndPass",
      }));
      privateHost.adapter.createMultiplayerDraft = vi.fn(async () => {});
      privateHost.adapter.setSeatConnected = vi.fn(async () => {});
      privateHost.adapter.getViewForSeat = vi.fn(async () => draftView);
      privateHost.adapter.exportSession = vi.fn(async () => JSON.stringify(draftView));
      const departing = new FakeDraftDataConnection();
      const remaining = new FakeDraftDataConnection();
      const events = vi.fn();
      host.onEvent(events);
      const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
      const error = vi.spyOn(console, "error").mockImplementation(() => {});
      let finishSave: (() => void) | undefined;
      try {
        await host.initialize();
        await privateHost.persistQueue;
        for (const [connection, displayName] of [[departing, "Alice"], [remaining, "Bea"]] as const) {
          acceptConnection(connection as never);
          await connection.receiveRaw(await encodeDraftWireMessage({
            type: "draft_join", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, displayName,
          }));
          await privateHost.mutationQueue;
        }
        const welcome = (await Promise.all(departing.sentRaw.map(decodeDraftWireMessage)))
          .find((message) => message.type === "draft_welcome");
        if (!welcome || welcome.type !== "draft_welcome") throw new Error("Guest was not admitted");
        expect(welcome.seatIndex).toBe(1);
        expect(welcome.draftCode).toMatch(/^[A-Z0-9]{6}$/);
        expect(events).toHaveBeenCalledWith({ type: "seatJoined", seatIndex: 2, displayName: "Bea" });
        const session = privateHost.guestSessions.get(1);
        if (!session) throw new Error("Admitted guest has no session");
        const close = vi.spyOn(session, "close");

        if (phase === "started draft") {
          draftView = { ...await host.getHostView(), status: "Drafting" };
          await host.startDraft(false);
          expect(privateHost.adapter.createMultiplayerDraft).toHaveBeenCalledOnce();
          expect(privateHost.adapter.createMultiplayerDraft.mock.calls[0][4]).toBe(welcome.draftCode);
          expect(privateHost.timerContext).toBe("pick");
          expect(privateHost.timerInterval).not.toBeNull();
          expect(privateHost.paused).toBe(false);
        }
        await vi.waitFor(async () => {
          const messages = await Promise.all(remaining.sentRaw.map(decodeDraftWireMessage));
          expect(messages).toContainEqual(expect.objectContaining(phase === "lobby"
            ? { type: "draft_lobby_update", joined: 3 }
            : { type: "draft_state_update", view: draftView }));
        });
        remaining.sentRaw.length = 0;
        events.mockClear();

        let snapshot: unknown;
        let saving!: () => void;
        const saveStarted = new Promise<void>((resolve) => { saving = resolve; });
        const saveGate = new Promise<void>((resolve) => { finishSave = resolve; });
        const committed = vi.fn();
        saveDraftHostSession.mockImplementationOnce(async (_id, saved) => {
          snapshot = saved;
          saving();
          await saveGate;
          committed();
        });
        await departing.receiveRaw(await encodeDraftWireMessage({
          type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: welcome.draftToken,
        }));
        await saveStarted;
        expect(privateHost.guestSessions.has(1)).toBe(false);
        expect(snapshot).toEqual(expect.objectContaining({
          seatTokens: { 2: expect.any(String) },
          kickedTokens: phase === "lobby" ? [] : [welcome.draftToken],
          expiredDisconnectedSeats: phase === "lobby" ? [] : [1],
        }));
        expect(committed).not.toHaveBeenCalled();
        expect(close).not.toHaveBeenCalled();
        departing.simulateClose();
        expect(departing.open).toBe(false);
        if (!finishSave) throw new Error("Persistence gate was not initialized");
        finishSave();
        await privateHost.mutationQueue;

        expect(committed).toHaveBeenCalledOnce();
        expect(close).toHaveBeenCalledExactlyOnceWith("Participant left draft");
        expect(warn).toHaveBeenCalledWith(
          "[P2PDraftHost] leave acknowledgement failed:", new Error("Draft connection is not open"),
        );
        expect(committed).toHaveBeenCalledBefore(close);
        expect(events).toHaveBeenCalledWith({ type: "seatDisconnected", seatIndex: 1 });
        expect(error).not.toHaveBeenCalled();
        await vi.waitFor(async () => {
          const messages = await Promise.all(remaining.sentRaw.map(decodeDraftWireMessage));
          if (phase === "lobby") {
            expect(messages).toContainEqual(expect.objectContaining({ type: "draft_lobby_update", joined: 2 }));
            expect(events).toHaveBeenCalledWith({ type: "lobbyUpdate", seats: expect.any(Array), joined: 2, total: 3 });
            expect((await host.getHostView()).seats[1]?.display_name).not.toBe("Alice");
          } else {
            expect(messages).toContainEqual({ type: "draft_state_update", view: draftView });
            expect(messages).toContainEqual({ type: "draft_paused", reason: DraftPauseReason.PlayerDisconnected });
            expect(events).toHaveBeenCalledWith({ type: "draftPaused", reason: DraftPauseReason.PlayerDisconnected });
            expect(privateHost.adapter.setSeatConnected).toHaveBeenCalledExactlyOnceWith(1, false);
            expect(privateHost.paused).toBe(true);
            expect(privateHost.timerInterval).toBeNull();
            expect(privateHost.timerContext).toBeNull();
            expect(privateHost.frozenTimer).toEqual(expect.objectContaining({ context: "pick", remainingMs: expect.any(Number) }));
            expect(privateHost.frozenTimer!.remainingMs).toBeGreaterThan(0);
          }
        });
      } finally {
        finishSave?.();
        await host.dispose();
        warn.mockRestore();
        error.mockRestore();
        vi.useRealTimers();
      }
    },
  );

  it.each([
    { lobby: "saved-code", draftCode: "ABC123" },
    { lobby: "legacy empty-code", draftCode: "" },
  ])("keeps one public pod code across $lobby lobby recovery, reconnect, and start", async ({ draftCode }) => {
    const snapshot: PersistedDraftHostSession = {
      persistenceId: "shared-recovery",
      roomCode: "ABCDE",
      kind: "Premier",
      podSize: 2,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Casual",
      seatTokens: { 1: "guest-token" },
      seatNames: { 0: "Host", 1: "Alice" },
      kickedTokens: [],
      reconnectDeadlines: { 1: Date.now() + 60_000 },
      draftStarted: false,
      draftCode,
      draftSessionJson: null,
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
    };
    let acceptConnection!: Parameters<ConstructorParameters<typeof P2PDraftHost>[1]>[0];
    const host = new P2PDraftHost(
      { id: "host" } as never,
      (handler) => { acceptConnection = handler; return () => {}; },
      snapshot.poolInput,
      snapshot.kind, snapshot.podSize, snapshot.hostDisplayName,
      snapshot.tournamentFormat, snapshot.podPolicy, undefined, snapshot.persistenceId, snapshot.roomCode,
    );
    const { adapter } = host as unknown as {
      adapter: {
        draftProcedure: ReturnType<typeof vi.fn>;
        createMultiplayerDraft: ReturnType<typeof vi.fn>;
        getViewForSeat: ReturnType<typeof vi.fn>;
        exportSession: ReturnType<typeof vi.fn>;
      };
    };
    const queues = host as unknown as { persistQueue: Promise<void>; mutationQueue: Promise<void> };
    adapter.draftProcedure = vi.fn(async () => ({
      packs_per_player: 3, min_deck_size: 40, launch_capability: "None", commanders_required: 0,
      pick_selection_mode: "Direct", match_config: { match_type: "Bo1" }, distribution: "PickAndPass",
    }));
    adapter.createMultiplayerDraft = vi.fn(async () => {});

    try {
      await host.restoreFromPersisted(snapshot);
      await host.initialize();
      await queues.persistQueue;
      const savedLobby = saveDraftHostSession.mock.lastCall?.[1] as PersistedDraftHostSession | undefined;
      expect(savedLobby?.draftCode).toEqual(draftCode || expect.stringMatching(/^[A-Z0-9]{6}$/));
      const recoveredCode = savedLobby!.draftCode;

      const guest = new FakeDraftDataConnection();
      acceptConnection(guest as never);
      await guest.receiveRaw(await encodeDraftWireMessage({
        type: "draft_reconnect", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: snapshot.seatTokens[1]!,
      }));
      await queues.mutationQueue;
      const messages = await Promise.all(guest.sentRaw.map(decodeDraftWireMessage));
      expect(messages).toContainEqual(expect.objectContaining({
        type: "draft_reconnect_ack", seatIndex: 1, draftCode: recoveredCode,
      }));

      const draftView: DraftPlayerView = { ...await host.getHostView(), status: "Drafting" };
      adapter.getViewForSeat = vi.fn(async () => draftView);
      adapter.exportSession = vi.fn(async () => JSON.stringify(draftView));
      await host.startDraft(false);
      expect(adapter.createMultiplayerDraft).toHaveBeenCalledOnce();
      expect(adapter.createMultiplayerDraft.mock.calls[0]?.[4]).toBe(recoveredCode);
      expect(saveDraftHostSession).toHaveBeenLastCalledWith(snapshot.persistenceId, expect.objectContaining({
        draftStarted: true, draftCode: recoveredCode,
      }));
    } finally {
      await host.dispose();
    }
  });

  it("restores a leave's live recovery state when its durability fence fails", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as {
      adapter: { setSeatConnected: ReturnType<typeof vi.fn>; exportSession: ReturnType<typeof vi.fn> };
      draftStarted: boolean;
      guestSessions: Map<number, unknown>;
      seatTokens: Map<number, string>;
      seatNames: Map<number, string>;
      perSeatWorkspaceSnapshots: Map<number, unknown>;
      expiredDisconnectedSeats: Set<number>;
      handleGuestMessage: (seat: number, message: unknown, session: unknown) => Promise<void>;
    };
    const session = { onDisconnect: vi.fn(() => vi.fn()), send: vi.fn(async () => {}), close: vi.fn() };
    const workspace = { schemaVersion: 1, placements: {}, virtualBasics: [] };
    privateHost.draftStarted = true;
    privateHost.adapter.setSeatConnected = vi.fn(async () => {});
    privateHost.adapter.exportSession = vi.fn(async () => "{\"status\":\"Drafting\"}");
    privateHost.guestSessions.set(1, session);
    privateHost.seatTokens.set(1, "leave-token");
    privateHost.seatNames.set(1, "Guest");
    privateHost.perSeatWorkspaceSnapshots.set(1, workspace);
    saveDraftHostSession.mockRejectedValueOnce(new Error("IDB unavailable"));

    await expect(privateHost.handleGuestMessage(1, {
      type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
    }, session)).rejects.toThrow("IDB unavailable");

    expect(privateHost.guestSessions.get(1)).toBe(session);
    expect(privateHost.seatTokens.get(1)).toBe("leave-token");
    expect(privateHost.seatNames.get(1)).toBe("Guest");
    expect(privateHost.perSeatWorkspaceSnapshots.get(1)).toBe(workspace);
    expect(privateHost.expiredDisconnectedSeats.has(1)).toBe(false);
    expect(privateHost.adapter.setSeatConnected).toHaveBeenNthCalledWith(1, 1, false);
    expect(privateHost.adapter.setSeatConnected).toHaveBeenNthCalledWith(2, 1, true);
    expect(session.send).not.toHaveBeenCalled();
    expect(session.close).not.toHaveBeenCalled();
  });

  it("opens reconnect grace when the guest closes during a failed leave save", async () => {
    vi.useFakeTimers();
    try {
      const host = recoveredHost("Host");
      const privateHost = host as unknown as {
        adapter: { setSeatConnected: ReturnType<typeof vi.fn>; exportSession: ReturnType<typeof vi.fn> };
        draftStarted: boolean;
        paused: boolean;
        guestSessions: Map<number, unknown>;
        seatTokens: Map<number, string>;
        seatNames: Map<number, string>;
        perSeatWorkspaceSnapshots: Map<number, unknown>;
        disconnectedSeats: Map<number, { deadlineAt: number }>;
        reconnectDeadlines: Map<number, number>;
        handleGuestMessage: (seat: number, message: unknown, session: unknown) => Promise<void>;
      };
      let disconnect!: () => void;
      const session = {
        onDisconnect: vi.fn((handler: () => void) => {
          disconnect = handler;
          return vi.fn();
        }),
        send: vi.fn(async () => {}),
        close: vi.fn(),
      };
      const workspace = { schemaVersion: 1, placements: {}, virtualBasics: [] };
      privateHost.draftStarted = true;
      privateHost.adapter.setSeatConnected = vi.fn(async () => {});
      privateHost.adapter.exportSession = vi.fn(async () => "{\"status\":\"Drafting\"}");
      privateHost.guestSessions.set(1, session);
      privateHost.seatTokens.set(1, "leave-token");
      privateHost.seatNames.set(1, "Guest");
      privateHost.perSeatWorkspaceSnapshots.set(1, workspace);
      saveDraftHostSession.mockImplementationOnce(() => {
        disconnect();
        return Promise.reject(new Error("IDB unavailable"));
      });

      await expect(privateHost.handleGuestMessage(1, {
        type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
      }, session)).rejects.toThrow("IDB unavailable");

      const deadlineAt = privateHost.disconnectedSeats.get(1)?.deadlineAt;
      expect(deadlineAt).toBe(Date.now() + 60_000);
      expect(privateHost.reconnectDeadlines.get(1)).toBe(deadlineAt);
      expect(privateHost.guestSessions.has(1)).toBe(false);
      expect(privateHost.seatTokens.get(1)).toBe("leave-token");
      expect(privateHost.seatNames.get(1)).toBe("Guest");
      expect(privateHost.perSeatWorkspaceSnapshots.get(1)).toBe(workspace);
      expect(privateHost.adapter.setSeatConnected).toHaveBeenNthCalledWith(1, 1, false);
      expect(privateHost.adapter.setSeatConnected).toHaveBeenNthCalledWith(2, 1, false);
      expect(privateHost.paused).toBe(true);
      expect(session.send).not.toHaveBeenCalled();
    } finally {
      vi.clearAllTimers();
      vi.useRealTimers();
    }
  });

  it("pauses a started draft when leave recovery's follow-up save also fails", async () => {
    vi.useFakeTimers();
    try {
      const host = recoveredHost("Host");
      const privateHost = host as unknown as {
        adapter: { setSeatConnected: ReturnType<typeof vi.fn>; exportSession: ReturnType<typeof vi.fn> };
        draftStarted: boolean;
        paused: boolean;
        guestSessions: Map<number, unknown>;
        seatTokens: Map<number, string>;
        seatNames: Map<number, string>;
        perSeatWorkspaceSnapshots: Map<number, unknown>;
        disconnectedSeats: Map<number, { deadlineAt: number }>;
        handleGuestMessage: (seat: number, message: unknown, session: unknown) => Promise<void>;
      };
      let disconnect!: () => void;
      const session = {
        onDisconnect: vi.fn((handler: () => void) => {
          disconnect = handler;
          return vi.fn();
        }),
        send: vi.fn(async () => {}),
        close: vi.fn(),
      };
      privateHost.draftStarted = true;
      privateHost.adapter.setSeatConnected = vi.fn(async () => {});
      privateHost.adapter.exportSession = vi.fn(async () => "{\"status\":\"Drafting\"}");
      privateHost.guestSessions.set(1, session);
      privateHost.seatTokens.set(1, "leave-token");
      privateHost.seatNames.set(1, "Guest");
      privateHost.perSeatWorkspaceSnapshots.set(1, { schemaVersion: 1, placements: {}, virtualBasics: [] });
      saveDraftHostSession
        .mockImplementationOnce(() => {
          disconnect();
          return Promise.reject(new Error("IDB unavailable"));
        })
        .mockRejectedValueOnce(new Error("IDB still unavailable"));

      await expect(privateHost.handleGuestMessage(1, {
        type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
      }, session)).rejects.toThrow("IDB unavailable");

      expect(privateHost.adapter.setSeatConnected).toHaveBeenNthCalledWith(1, 1, false);
      expect(privateHost.adapter.setSeatConnected).toHaveBeenNthCalledWith(2, 1, false);
      expect(privateHost.paused).toBe(true);
      expect(privateHost.disconnectedSeats.has(1)).toBe(true);
      expect(privateHost.guestSessions.has(1)).toBe(false);
      expect(session.send).not.toHaveBeenCalled();
      expect(session.close).not.toHaveBeenCalled();
    } finally {
      vi.clearAllTimers();
      vi.useRealTimers();
    }
  });

  it("retains an existing reconnect deadline when a failed leave session closes", async () => {
    vi.useFakeTimers();
    try {
      const host = recoveredHost("Host");
      const privateHost = host as unknown as {
        guestSessions: Map<number, unknown>;
        seatTokens: Map<number, string>;
        seatNames: Map<number, string>;
        disconnectedSeats: Map<number, { deadlineAt: number }>;
        reconnectDeadlines: Map<number, number>;
        handleGuestMessage: (seat: number, message: unknown, session: unknown) => Promise<void>;
      };
      let disconnect!: () => void;
      const session = {
        onDisconnect: vi.fn((handler: () => void) => {
          disconnect = handler;
          return vi.fn();
        }),
        send: vi.fn(async () => {}),
        close: vi.fn(),
      };
      const existingDeadline = Date.now() + 15_000;
      privateHost.guestSessions.set(1, session);
      privateHost.seatTokens.set(1, "leave-token");
      privateHost.seatNames.set(1, "Guest");
      privateHost.reconnectDeadlines.set(1, existingDeadline);
      saveDraftHostSession.mockImplementationOnce(() => {
        disconnect();
        return Promise.reject(new Error("IDB unavailable"));
      });

      await expect(privateHost.handleGuestMessage(1, {
        type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
      }, session)).rejects.toThrow("IDB unavailable");

      expect(privateHost.disconnectedSeats.get(1)?.deadlineAt).toBe(existingDeadline);
      expect(privateHost.reconnectDeadlines.get(1)).toBe(existingDeadline);
      expect(privateHost.guestSessions.has(1)).toBe(false);
    } finally {
      vi.clearAllTimers();
      vi.useRealTimers();
    }
  });

  it("does not replay a rolled-back leave snapshot on the next save", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as {
      adapter: { setSeatConnected: ReturnType<typeof vi.fn>; exportSession: ReturnType<typeof vi.fn> };
      draftStarted: boolean;
      guestSessions: Map<number, unknown>;
      seatTokens: Map<number, string>;
      seatNames: Map<number, string>;
      expiredDisconnectedSeats: Set<number>;
      persistQueue: Promise<void>;
      persistSessionStrict: () => Promise<void>;
      handleGuestMessage: (seat: number, message: unknown, session: unknown) => Promise<void>;
    };
    const session = { onDisconnect: vi.fn(() => vi.fn()), send: vi.fn(async () => {}), close: vi.fn() };
    privateHost.draftStarted = true;
    privateHost.adapter.setSeatConnected = vi.fn(async () => {});
    privateHost.adapter.exportSession = vi.fn(async () => "{\"status\":\"Drafting\"}");
    privateHost.guestSessions.set(1, session);
    privateHost.seatTokens.set(1, "leave-token");
    privateHost.seatNames.set(1, "Guest");
    saveDraftHostSession.mockRejectedValueOnce(new Error("IDB unavailable"));

    await expect(privateHost.handleGuestMessage(1, {
      type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
    }, session)).rejects.toThrow("IDB unavailable");

    expect(saveDraftHostSession).toHaveBeenCalledWith("shared-recovery", expect.objectContaining({
      seatTokens: {},
      kickedTokens: ["leave-token"],
      expiredDisconnectedSeats: [1],
    }));

    void privateHost.persistSessionStrict().catch(() => {});
    await privateHost.persistQueue;

    // The failed leave was compensated, so the next durable snapshot must be
    // the recovered pre-leave state, not a retry of the revoked capability.
    expect(saveDraftHostSession).toHaveBeenCalledTimes(2);
    expect(saveDraftHostSession).toHaveBeenLastCalledWith("shared-recovery", expect.objectContaining({
      seatTokens: { 1: "leave-token" },
      seatNames: expect.objectContaining({ 1: "Guest" }),
      kickedTokens: [],
      expiredDisconnectedSeats: [],
    }));
  });

  it("compensates an engine disconnect rejection without revoking recovery", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as {
      adapter: { setSeatConnected: ReturnType<typeof vi.fn> };
      draftStarted: boolean;
      guestSessions: Map<number, unknown>;
      seatTokens: Map<number, string>;
      seatNames: Map<number, string>;
      expiredDisconnectedSeats: Set<number>;
      handleGuestMessage: (seat: number, message: unknown, session: unknown) => Promise<void>;
    };
    const session = { onDisconnect: vi.fn(() => vi.fn()), send: vi.fn(async () => {}), close: vi.fn() };
    privateHost.draftStarted = true;
    privateHost.adapter.setSeatConnected = vi.fn()
      .mockRejectedValueOnce(new Error("disconnect rejected"))
      .mockResolvedValueOnce(undefined);
    privateHost.guestSessions.set(1, session);
    privateHost.seatTokens.set(1, "leave-token");
    privateHost.seatNames.set(1, "Guest");

    await expect(privateHost.handleGuestMessage(1, {
      type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
    }, session)).rejects.toThrow("disconnect rejected");

    expect(privateHost.adapter.setSeatConnected).toHaveBeenNthCalledWith(1, 1, false);
    expect(privateHost.adapter.setSeatConnected).toHaveBeenNthCalledWith(2, 1, true);
    expect(privateHost.guestSessions.get(1)).toBe(session);
    expect(privateHost.seatTokens.get(1)).toBe("leave-token");
    expect(privateHost.seatNames.get(1)).toBe("Guest");
    expect(privateHost.expiredDisconnectedSeats.has(1)).toBe(false);
  });

  it("retains recovery state and reports a rejected engine rollback", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as {
      adapter: { setSeatConnected: ReturnType<typeof vi.fn>; exportSession: ReturnType<typeof vi.fn> };
      draftStarted: boolean;
      guestSessions: Map<number, unknown>;
      seatTokens: Map<number, string>;
      seatNames: Map<number, string>;
      expiredDisconnectedSeats: Set<number>;
      handleGuestMessage: (seat: number, message: unknown, session: unknown) => Promise<void>;
    };
    const session = { onDisconnect: vi.fn(() => vi.fn()), send: vi.fn(async () => {}), close: vi.fn() };
    const events = vi.fn();
    host.onEvent(events);
    privateHost.draftStarted = true;
    privateHost.adapter.setSeatConnected = vi.fn()
      .mockResolvedValueOnce(undefined)
      .mockRejectedValueOnce(new Error("reconnect rejected"));
    privateHost.adapter.exportSession = vi.fn(async () => "{\"status\":\"Drafting\"}");
    privateHost.guestSessions.set(1, session);
    privateHost.seatTokens.set(1, "leave-token");
    privateHost.seatNames.set(1, "Guest");
    saveDraftHostSession.mockRejectedValueOnce(new Error("IDB unavailable"));

    await expect(privateHost.handleGuestMessage(1, {
      type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
    }, session)).rejects.toThrow("IDB unavailable");

    expect(privateHost.adapter.setSeatConnected).toHaveBeenNthCalledWith(1, 1, false);
    expect(privateHost.adapter.setSeatConnected).toHaveBeenNthCalledWith(2, 1, true);
    expect(privateHost.guestSessions.get(1)).toBe(session);
    expect(privateHost.seatTokens.get(1)).toBe("leave-token");
    expect(privateHost.seatNames.get(1)).toBe("Guest");
    expect(privateHost.expiredDisconnectedSeats.has(1)).toBe(false);
    expect(events).toHaveBeenCalledWith({
      type: "error",
      message: "leave rollback connectivity failed: reconnect rejected",
    });
  });

  it("does not extend a reconnect deadline across repeated reconnect drops", async () => {
    vi.useFakeTimers();
    try {
      const host = recoveredHost("Host");
      const privateHost = host as unknown as {
        adapter: {
          setSeatConnected: ReturnType<typeof vi.fn>;
          exportSession: ReturnType<typeof vi.fn>;
          getViewForSeat: ReturnType<typeof vi.fn>;
        };
        draftStarted: boolean;
        guestSessions: Map<number, unknown>;
        seatTokens: Map<number, string>;
        disconnectedSeats: Map<number, { deadlineAt: number }>;
        mutationQueue: Promise<void>;
        handleGuestDisconnect: (seat: number) => void;
        handleReconnect: (session: unknown, token: string) => Promise<void>;
      };
      const view = { status: "Drafting", pool: [], seats: [] };
      privateHost.draftStarted = true;
      privateHost.adapter.setSeatConnected = vi.fn(async () => {});
      privateHost.adapter.exportSession = vi.fn(async () => "{\"status\":\"Drafting\"}");
      privateHost.adapter.getViewForSeat = vi.fn(async () => view);
      privateHost.seatTokens.set(1, "guest-token");
      privateHost.guestSessions.set(1, { send: vi.fn(async () => {}), close: vi.fn() });

      privateHost.handleGuestDisconnect(1);
      await privateHost.mutationQueue;
      const deadlineAt = privateHost.disconnectedSeats.get(1)?.deadlineAt;
      expect(deadlineAt).toBeDefined();

      const firstReconnect = { onMessage: vi.fn(), send: vi.fn(async () => {}), close: vi.fn() };
      await privateHost.handleReconnect(firstReconnect, "guest-token");
      await vi.advanceTimersByTimeAsync(5_000);
      privateHost.handleGuestDisconnect(1);
      expect(privateHost.disconnectedSeats.get(1)?.deadlineAt).toBe(deadlineAt);
      await privateHost.mutationQueue;

      const secondReconnect = { onMessage: vi.fn(), send: vi.fn(async () => {}), close: vi.fn() };
      await privateHost.handleReconnect(secondReconnect, "guest-token");
      await vi.advanceTimersByTimeAsync(5_000);
      privateHost.handleGuestDisconnect(1);
      expect(privateHost.disconnectedSeats.get(1)?.deadlineAt).toBe(deadlineAt);
      await host.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it("makes a stale prior session inert after the seat reconnects", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as {
      guestSessions: Map<number, unknown>;
      seatTokens: Map<number, string>;
      handleGuestMessage: (seat: number, message: unknown, session: unknown) => Promise<void>;
    };
    const current = { send: vi.fn(async () => {}), close: vi.fn() };
    const stale = { send: vi.fn(async () => {}), close: vi.fn() };
    privateHost.guestSessions.set(1, current);
    privateHost.seatTokens.set(1, "leave-token");

    await privateHost.handleGuestMessage(1, {
      type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
    }, stale);

    expect(privateHost.seatTokens.get(1)).toBe("leave-token");
    expect(current.send).not.toHaveBeenCalled();
  });

  it("turns a post-start leave into a terminal paused human seat without a bot", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as {
      adapter: {
        setSeatConnected: ReturnType<typeof vi.fn>;
        exportSession: ReturnType<typeof vi.fn>;
        getViewForSeat: ReturnType<typeof vi.fn>;
      };
      draftStarted: boolean;
      guestSessions: Map<number, unknown>;
      seatTokens: Map<number, string>;
      seatNames: Map<number, string>;
      expiredDisconnectedSeats: Set<number>;
      paused: boolean;
      handleGuestMessage: (seat: number, message: unknown, session: unknown) => Promise<void>;
      isBotSeat: (seat: number) => boolean;
    };
    const session = { onDisconnect: vi.fn(() => vi.fn()), send: vi.fn(async () => {}), close: vi.fn() };
    privateHost.draftStarted = true;
    privateHost.adapter.setSeatConnected = vi.fn(async () => {});
    privateHost.adapter.exportSession = vi.fn(async () => "{\"status\":\"Drafting\"}");
    privateHost.adapter.getViewForSeat = vi.fn(async () => ({ status: "Drafting", seats: [] }));
    privateHost.guestSessions.set(1, session);
    privateHost.seatTokens.set(1, "leave-token");
    privateHost.seatNames.set(1, "Guest");

    await privateHost.handleGuestMessage(1, {
      type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
    }, session);

    expect(privateHost.adapter.setSeatConnected).toHaveBeenCalledWith(1, false);
    expect(privateHost.expiredDisconnectedSeats.has(1)).toBe(true);
    expect(privateHost.seatTokens.has(1)).toBe(false);
    expect(privateHost.seatNames.get(1)).toBe("Guest");
    expect(privateHost.isBotSeat(1)).toBe(false);
    expect(privateHost.paused).toBe(true);
  });

  it("commits a joining guest's token before welcome and preserves it for recovery", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as AdmissionHost;
    privateHost.procedure = { packs_per_player: 3, min_deck_size: 40 };
    let initialSnapshot: Record<string, unknown> | undefined;
    let snapshot: Record<string, unknown> | undefined;
    let finishSave!: () => void;
    saveDraftHostSession
      .mockImplementationOnce((_id, value) => {
        initialSnapshot = value as Record<string, unknown>;
        return Promise.resolve();
      })
      .mockImplementationOnce((_id, value) => {
        snapshot = value as Record<string, unknown>;
        return new Promise<void>((resolve) => { finishSave = resolve; });
      });
    // `initialize()` queues this lobby save before accepting connections.
    // It must remain a pre-admission snapshot even if the join reaches the
    // queue before its earlier write gets CPU time.
    void privateHost.persistSessionStrict().catch(() => {});
    const session = {
      onMessage: vi.fn(),
      onDisconnect: vi.fn(() => vi.fn()),
      send: vi.fn(async () => {}),
      close: vi.fn(),
    };

    const admission = privateHost.handleNewGuest(session, "Alice");
    await vi.waitFor(() => expect(saveDraftHostSession).toHaveBeenCalledTimes(2));

    expect(initialSnapshot).toMatchObject({
      seatTokens: {},
      seatNames: { 0: "Host" },
    });

    // A reload while the strict admission write is pending sees neither an
    // acknowledged guest nor a live guest transport. The capability cannot
    // escape this fence.
    expect(session.send).not.toHaveBeenCalled();
    expect(privateHost.guestSessions.size).toBe(0);

    finishSave();
    await admission;

    const token = privateHost.seatTokens.get(1);
    expect(token).toBeDefined();
    expect(snapshot).toMatchObject({
      seatTokens: { 1: token },
      seatNames: { 1: "Alice" },
    });
    expect(session.send).toHaveBeenCalledWith(expect.objectContaining({
      type: "draft_welcome",
      draftToken: token,
    }));

    const recovered = recoveredHost("Host");
    await recovered.restoreFromPersisted(snapshot as never);
    const recoveredPrivate = recovered as unknown as AdmissionHost;
    recoveredPrivate.procedure = { packs_per_player: 3, min_deck_size: 40 };
    const reconnectSession = {
      onMessage: vi.fn(),
      send: vi.fn(async () => {}),
      close: vi.fn(),
    };
    await recoveredPrivate.handleReconnect(reconnectSession, token!);
    await Promise.resolve();
    expect(reconnectSession.send).toHaveBeenCalledWith(expect.objectContaining({
      type: "draft_reconnect_ack",
      seatIndex: 1,
    }));
  });

  it("does not attach or acknowledge a guest when admission persistence fails", async () => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
    saveDraftHostSession.mockRejectedValueOnce(new Error("IDB unavailable"));
    const host = recoveredHost("Host");
    const privateHost = host as unknown as AdmissionHost;
    privateHost.procedure = { packs_per_player: 3, min_deck_size: 40 };
    const session = {
      onMessage: vi.fn(),
      onDisconnect: vi.fn(() => vi.fn()),
      send: vi.fn(async () => {}),
      close: vi.fn(),
    };

    await privateHost.handleNewGuest(session, "Alice");

    expect(privateHost.seatTokens.has(1)).toBe(false);
    expect(privateHost.guestSessions.size).toBe(0);
    expect(session.onMessage).not.toHaveBeenCalled();
    expect(session.send).not.toHaveBeenCalled();
    expect(session.close).toHaveBeenCalledWith("Guest admission persistence failed");
  });

  it("rejects a pre-start deck submission with its command identity", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as {
      guestSessions: Map<number, { send: ReturnType<typeof vi.fn> }>;
      handleGuestMessage: (seat: number, message: unknown) => Promise<void>;
    };
    const session = { send: vi.fn(async () => {}) };
    privateHost.guestSessions.set(1, session);

    await privateHost.handleGuestMessage(1, {
      type: "draft_submit_deck", submissionId: "submission-1", mainDeck: ["Island"],
    });

    expect(session.send).toHaveBeenCalledWith({
      type: "draft_error",
      reason: "Draft not started",
      submissionId: "submission-1",
      submissionDisposition: "Rejected",
    });
  });

  it("rolls back a first-contact disconnect that happens during durable admission", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as AdmissionHost;
    privateHost.procedure = { packs_per_player: 3, min_deck_size: 40 };
    let finishAdmissionWrite!: () => void;
    let rollbackSnapshot: Record<string, unknown> | undefined;
    saveDraftHostSession
      .mockImplementationOnce(() => new Promise<void>((resolve) => { finishAdmissionWrite = resolve; }))
      .mockImplementationOnce((_id, snapshot) => {
        rollbackSnapshot = snapshot as Record<string, unknown>;
        return Promise.resolve();
      });
    let disconnect!: () => void;
    const session = {
      onMessage: vi.fn(),
      onDisconnect: vi.fn((handler: () => void) => {
        disconnect = handler;
        return vi.fn();
      }),
      send: vi.fn(async () => {}),
      close: vi.fn(),
    };

    const admission = privateHost.handleNewGuest(session, "Alice");
    await vi.waitFor(() => expect(saveDraftHostSession).toHaveBeenCalledOnce());
    disconnect();
    finishAdmissionWrite();
    await admission;

    expect(privateHost.seatTokens.has(1)).toBe(false);
    expect(privateHost.guestSessions.size).toBe(0);
    expect(session.onMessage).not.toHaveBeenCalled();
    expect(session.send).not.toHaveBeenCalled();
    expect(rollbackSnapshot).toMatchObject({ seatTokens: {}, seatNames: { 0: "Host" } });
  });

  it("does not let a queued admission persist a failed predecessor's token", async () => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
    let secondSnapshot: Record<string, unknown> | undefined;
    saveDraftHostSession
      .mockRejectedValueOnce(new Error("first write failed"))
      .mockImplementationOnce((_id, snapshot) => {
        secondSnapshot = snapshot as Record<string, unknown>;
        return Promise.resolve();
      });
    const host = recoveredHost("Host");
    const privateHost = host as unknown as AdmissionHost;
    privateHost.procedure = { packs_per_player: 3, min_deck_size: 40 };
    const firstSession = {
      onMessage: vi.fn(),
      onDisconnect: vi.fn(() => vi.fn()),
      send: vi.fn(async () => {}),
      close: vi.fn(),
    };
    const secondSession = {
      onMessage: vi.fn(),
      onDisconnect: vi.fn(() => vi.fn()),
      send: vi.fn(async () => {}),
      close: vi.fn(),
    };

    await Promise.all([
      privateHost.handleNewGuest(firstSession, "Alice"),
      privateHost.handleNewGuest(secondSession, "Bea"),
    ]);

    expect(firstSession.send).not.toHaveBeenCalled();
    expect(secondSession.send).toHaveBeenCalledWith(expect.objectContaining({ type: "draft_welcome" }));
    expect(secondSnapshot).toMatchObject({
      seatNames: { 0: "Host", 1: "Bea" },
    });
    expect(Object.keys(secondSnapshot!.seatTokens as Record<string, string>)).toEqual(["1"]);
  });

  it("does not admit a queued guest that disconnects before its transaction begins", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as AdmissionHost;
    privateHost.procedure = { packs_per_player: 3, min_deck_size: 40 };
    const events = vi.fn();
    host.onEvent(events);
    let finishFirstAdmission!: () => void;
    let snapshot: Record<string, unknown> | undefined;
    saveDraftHostSession.mockImplementationOnce((_id, value) => {
      snapshot = value as Record<string, unknown>;
      return new Promise<void>((resolve) => { finishFirstAdmission = resolve; });
    });
    const firstSession = {
      onMessage: vi.fn(),
      onDisconnect: vi.fn(() => vi.fn()),
      send: vi.fn(async () => {}),
      close: vi.fn(),
    };
    let disconnectSecond!: () => void;
    const secondSession = {
      onMessage: vi.fn(),
      onDisconnect: vi.fn((handler: () => void) => {
        disconnectSecond = handler;
        return vi.fn();
      }),
      send: vi.fn(async () => {}),
      close: vi.fn(),
    };

    const first = privateHost.handleNewGuest(firstSession, "Alice");
    const second = privateHost.handleNewGuest(secondSession, "Bea");
    await vi.waitFor(() => expect(saveDraftHostSession).toHaveBeenCalledOnce());
    disconnectSecond();
    finishFirstAdmission();
    await Promise.all([first, second]);

    expect(snapshot).toMatchObject({
      seatNames: { 0: "Host", 1: "Alice" },
    });
    expect(privateHost.seatTokens.size).toBe(1);
    expect(secondSession.onMessage).not.toHaveBeenCalled();
    expect(secondSession.send).not.toHaveBeenCalled();
    expect(events).toHaveBeenCalledTimes(2);
    expect(events).toHaveBeenNthCalledWith(1, { type: "seatJoined", seatIndex: 1, displayName: "Alice" });
    expect(events).toHaveBeenNthCalledWith(2, expect.objectContaining({ type: "lobbyUpdate" }));
  });

  it("rolls back a close injected during guest-session registration", async () => {
    const host = recoveredHost("Host");
    const privateHost = host as unknown as AdmissionHost;
    privateHost.procedure = { packs_per_player: 3, min_deck_size: 40 };
    let rollbackSnapshot: Record<string, unknown> | undefined;
    saveDraftHostSession
      .mockResolvedValueOnce()
      .mockImplementationOnce((_id, snapshot) => {
        rollbackSnapshot = snapshot as Record<string, unknown>;
        return Promise.resolve();
      });
    let disconnect!: () => void;
    const session = {
      onMessage: vi.fn(),
      onDisconnect: vi.fn((handler: () => void) => {
        disconnect = handler;
        return vi.fn();
      }),
      send: vi.fn(async () => {}),
      close: vi.fn(),
    };
    const originalSet = privateHost.guestSessions.set.bind(privateHost.guestSessions);
    vi.spyOn(privateHost.guestSessions, "set").mockImplementation((seat, guestSession) => {
      const result = originalSet(seat, guestSession);
      disconnect();
      return result;
    });

    await privateHost.handleNewGuest(session, "Alice");

    expect(privateHost.seatTokens.size).toBe(0);
    expect(privateHost.guestSessions.size).toBe(0);
    expect(session.onMessage).not.toHaveBeenCalled();
    expect(session.send).not.toHaveBeenCalled();
    expect(rollbackSnapshot).toMatchObject({ seatTokens: {}, seatNames: { 0: "Host" } });
  });

  it("awaits the first durable write before resolving initialize or subscribing guests", async () => {
    const onGuestConnected = vi.fn(() => vi.fn());
    const host = new P2PDraftHost(
      { id: "host-init" } as never,
      onGuestConnected,
      { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } } as never,
      "Premier",
      8,
      "Host",
      "Swiss",
      "Casual",
      undefined,
      "shared-recovery",
      "ABCDE",
    );
    const adapter = (host as unknown as { adapter: Record<string, unknown> }).adapter;
    adapter.draftProcedure = vi.fn(async () => ({
      packs_per_player: 3,
      cards_per_pick: 1,
      distribution: "PickAndPass",
      min_deck_size: 40,
      match_config: { match_type: "Bo1" },
    }));

    let saveEntered!: () => void;
    const entered = new Promise<void>((resolve) => { saveEntered = resolve; });
    let releaseSave!: () => void;
    saveDraftHostSession.mockImplementationOnce(
      () => new Promise<void>((resolve) => {
        saveEntered();
        releaseSave = resolve;
      }),
    );

    let initialized = false;
    const init = host.initialize().then(() => { initialized = true; });
    await entered;
    await Promise.resolve();
    expect(initialized).toBe(false);
    expect(onGuestConnected).not.toHaveBeenCalled();

    releaseSave();
    await init;
    expect(initialized).toBe(true);
    expect(onGuestConnected).toHaveBeenCalledOnce();
    await host.dispose();

    const ephemeralOnGuestConnected = vi.fn(() => vi.fn());
    const ephemeral = new P2PDraftHost(
      { id: "ephemeral-init" } as never,
      ephemeralOnGuestConnected,
      { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } } as never,
      "Premier",
      8,
      "Host",
      "Swiss",
      "Casual",
    );
    (ephemeral as unknown as { adapter: Record<string, unknown> }).adapter.draftProcedure = vi.fn(async () => ({
      packs_per_player: 3,
      cards_per_pick: 1,
      distribution: "PickAndPass",
      min_deck_size: 40,
      match_config: { match_type: "Bo1" },
    }));
    saveDraftHostSession.mockClear();
    await ephemeral.initialize();
    expect(saveDraftHostSession).not.toHaveBeenCalled();
    expect(ephemeralOnGuestConnected).toHaveBeenCalledOnce();
    await ephemeral.dispose();
  });

  it("rejects initialize when the first durable write fails without subscribing guests", async () => {
    const onGuestConnected = vi.fn(() => vi.fn());
    const host = new P2PDraftHost(
      { id: "host-init-fail" } as never,
      onGuestConnected,
      { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } } as never,
      "Premier",
      8,
      "Host",
      "Swiss",
      "Casual",
      undefined,
      "shared-recovery",
      "ABCDE",
    );
    (host as unknown as { adapter: Record<string, unknown> }).adapter.draftProcedure = vi.fn(async () => ({
      packs_per_player: 3,
      cards_per_pick: 1,
      distribution: "PickAndPass",
      min_deck_size: 40,
      match_config: { match_type: "Bo1" },
    }));
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      saveDraftHostSession.mockRejectedValueOnce(new Error("idb write failed"));
      await expect(host.initialize()).rejects.toThrow("idb write failed");
      expect(onGuestConnected).not.toHaveBeenCalled();
      await host.dispose();
    } finally {
      warn.mockRestore();
    }
  });

  it("fences initialize when closed before, during procedure lookup, or during a held first write", async () => {
    const makeInitHost = () => {
      const onGuestConnected = vi.fn(() => vi.fn());
      const host = new P2PDraftHost(
        { id: "host-closed-init" } as never,
        onGuestConnected,
        { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } } as never,
        "Premier",
        8,
        "Host",
        "Swiss",
        "Casual",
        undefined,
        "shared-recovery",
        "ABCDE",
      );
      const adapter = (host as unknown as { adapter: Record<string, unknown> }).adapter;
      adapter.draftProcedure = vi.fn(async () => ({
        packs_per_player: 3,
        cards_per_pick: 1,
        distribution: "PickAndPass",
        min_deck_size: 40,
        match_config: { match_type: "Bo1" },
      }));
      return { host, onGuestConnected, adapter };
    };

    // Closed before initialize()
    const before = makeInitHost();
    await before.host.dispose();
    await expect(before.host.initialize()).rejects.toThrow("Draft host is closed");
    expect(before.onGuestConnected).not.toHaveBeenCalled();

    // Closed during ensureProcedure()
    const duringProcedure = makeInitHost();
    let releaseProcedure!: () => void;
    let procedureEntered!: () => void;
    const procGate = new Promise<void>((resolve) => { procedureEntered = resolve; });
    duringProcedure.adapter.draftProcedure = vi.fn(
      () => new Promise((resolve) => {
        procedureEntered();
        releaseProcedure = () => resolve({
          packs_per_player: 3,
          cards_per_pick: 1,
          distribution: "PickAndPass",
          min_deck_size: 40,
          match_config: { match_type: "Bo1" },
        });
      }),
    );
    const procInit = duringProcedure.host.initialize();
    await procGate;
    await duringProcedure.host.dispose();
    releaseProcedure();
    await expect(procInit).rejects.toThrow("Draft host is closed");
    expect(duringProcedure.onGuestConnected).not.toHaveBeenCalled();

    // Closed during held first write when write resolves
    const duringResolve = makeInitHost();
    let saveEntered!: () => void;
    const entered = new Promise<void>((resolve) => { saveEntered = resolve; });
    let releaseSave!: () => void;
    saveDraftHostSession.mockImplementationOnce(
      () => new Promise<void>((resolve) => {
        saveEntered();
        releaseSave = resolve;
      }),
    );
    const resolveInit = duringResolve.host.initialize();
    await entered;
    let disposalSettled = false;
    const disposal = duringResolve.host.dispose().then(() => { disposalSettled = true; });
    await Promise.resolve();
    expect(disposalSettled).toBe(false);
    releaseSave();
    await expect(resolveInit).rejects.toThrow("Draft host is closed");
    await disposal;
    expect(disposalSettled).toBe(true);
    expect(duringResolve.onGuestConnected).not.toHaveBeenCalled();

    // Closed during held first write when write rejects
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      const duringReject = makeInitHost();
      let rejectEntered!: () => void;
      const enteredReject = new Promise<void>((resolve) => { rejectEntered = resolve; });
      let rejectSave!: (error: Error) => void;
      saveDraftHostSession.mockImplementationOnce(
        () => new Promise<void>((_resolve, reject) => {
          rejectEntered();
          rejectSave = reject;
        }),
      );
      const rejectInit = duringReject.host.initialize();
      await enteredReject;
      let rejectDisposalSettled = false;
      const rejectDisposal = duringReject.host.dispose().then(() => { rejectDisposalSettled = true; });
      await Promise.resolve();
      expect(rejectDisposalSettled).toBe(false);
      rejectSave(new Error("idb disk full"));
      await expect(rejectInit).rejects.toThrow("idb disk full");
      await expect(rejectDisposal).resolves.toBeUndefined();
      expect(duringReject.onGuestConnected).not.toHaveBeenCalled();
    } finally {
      warn.mockRestore();
    }
  });

  it("fences authoritative mutations at both entry and queued continuation once disposed", async () => {
    // Entry guard after dispose
    const closedHost = recoveredHost("Closed");
    const closedAdapter = (closedHost as unknown as { adapter: Record<string, unknown> }).adapter;
    const closedCreate = vi.fn(async () => {});
    closedAdapter.draftProcedure = vi.fn(async () => ({
      packs_per_player: 3,
      cards_per_pick: 1,
      distribution: "PickAndPass",
      min_deck_size: 40,
      match_config: { match_type: "Bo1" },
    }));
    closedAdapter.createMultiplayerDraft = closedCreate;
    closedAdapter.getViewForSeat = vi.fn(async () => ({
      status: "Drafting",
      pick_number: 1,
      seats: [
        { seat_index: 0, is_bot: false, display_name: "Closed", picks: [] },
        { seat_index: 1, is_bot: true, display_name: "Bot 1", picks: [] },
      ],
      current_pack: [],
      pairings: [],
      current_round: 1,
    }));
    closedAdapter.exportSession = vi.fn(async () => '{"status":"Drafting"}');
    await closedHost.dispose();
    await expect(closedHost.startDraft()).rejects.toThrow("Draft host is closed");
    expect(closedCreate).not.toHaveBeenCalled();

    // Queued continuation guard behind an in-flight mutation
    const host = recoveredHost("Queued");
    const adapter = (host as unknown as { adapter: Record<string, unknown> }).adapter;
    let firstEntered!: () => void;
    const entered = new Promise<void>((resolve) => { firstEntered = resolve; });
    let releaseFirst!: () => void;
    const draftingView = {
      status: "Drafting",
      pick_number: 1,
      seats: [
        { seat_index: 0, is_bot: false, display_name: "Queued", picks: [] },
        { seat_index: 1, is_bot: true, display_name: "Bot 1", picks: [] },
      ],
      current_pack: [],
      pairings: [],
      current_round: 1,
    } as unknown as DraftPlayerView;
    adapter.draftProcedure = vi.fn(async () => ({
      packs_per_player: 3,
      cards_per_pick: 1,
      distribution: "PickAndPass",
      min_deck_size: 40,
      match_config: { match_type: "Bo1" },
    }));
    adapter.createMultiplayerDraft = vi.fn(
      () => new Promise<void>((resolve) => {
        firstEntered();
        releaseFirst = resolve;
      }),
    );
    adapter.getViewForSeat = vi.fn(async () => draftingView);
    adapter.exportSession = vi.fn(async () => '{"status":"Drafting"}');
    const submitPickForSeat = vi.fn(async () => draftingView);
    adapter.submitPickForSeat = submitPickForSeat;

    const firstMutation = host.startDraft();
    await entered;
    expect((host as unknown as { pendingMutations: number }).pendingMutations).toBe(1);

    const queuedSecond = host.submitHostPick(["card-1"]);
    const disposal = host.dispose();
    releaseFirst();

    await firstMutation;
    await expect(queuedSecond).rejects.toThrow("Draft host is closed");
    expect(submitPickForSeat).not.toHaveBeenCalled();
    await disposal;
  });

  it("memoizes concurrent dispose and terminateDraft drains and allows terminateDraft retry on rejection", async () => {
    // Concurrent dispose() returns exact same promise
    const disposeHost = recoveredHost("DisposeMemo");
    let saveEntered!: () => void;
    const enteredSave = new Promise<void>((resolve) => { saveEntered = resolve; });
    let releaseSave!: () => void;
    saveDraftHostSession.mockImplementationOnce(
      () => new Promise<void>((resolve) => {
        saveEntered();
        releaseSave = resolve;
      }),
    );
    void (disposeHost as unknown as PersistenceHost).persistSessionStrict().catch(() => {});
    await enteredSave;

    const d1 = disposeHost.dispose();
    const d2 = disposeHost.dispose();
    expect(d1).toBe(d2);
    let dSettled = false;
    const trackedD = d1.then(() => { dSettled = true; });
    await Promise.resolve();
    expect(dSettled).toBe(false);
    releaseSave();
    await Promise.all([trackedD, d2]);
    expect(dSettled).toBe(true);

    // Concurrent terminateDraft() returns exact same promise and clears once
    const termHost = recoveredHost("TerminateMemo");
    (termHost as unknown as { hostPeer: { destroy: ReturnType<typeof vi.fn> } }).hostPeer.destroy = vi.fn();
    let clearEntered!: () => void;
    const enteredClear = new Promise<void>((resolve) => { clearEntered = resolve; });
    let releaseClear!: () => void;
    clearDraftHostSession.mockImplementationOnce(
      () => new Promise<void>((resolve) => {
        clearEntered();
        releaseClear = resolve;
      }),
    );
    const t1 = termHost.terminateDraft();
    const t2 = termHost.terminateDraft();
    expect(t1).toBe(t2);
    await enteredClear;
    releaseClear();
    await Promise.all([t1, t2]);
    expect(clearDraftHostSession).toHaveBeenCalledTimes(1);

    // Rejecting terminateDraft() resets terminalSettlement so a later call retries cleanly
    clearDraftHostSession.mockClear();
    const retryHost = recoveredHost("TerminateRetry");
    (retryHost as unknown as { hostPeer: { destroy: ReturnType<typeof vi.fn> } }).hostPeer.destroy = vi.fn();
    let failClearEntered!: () => void;
    const enteredFailClear = new Promise<void>((resolve) => { failClearEntered = resolve; });
    let rejectClear!: (error: Error) => void;
    clearDraftHostSession
      .mockImplementationOnce(
        () => new Promise<void>((_resolve, reject) => {
          failClearEntered();
          rejectClear = reject;
        }),
      )
      .mockResolvedValueOnce(undefined);

    const r1 = retryHost.terminateDraft();
    const r2 = retryHost.terminateDraft();
    expect(r1).toBe(r2);
    await enteredFailClear;
    rejectClear(new Error("clear blocked"));
    await expect(r1).rejects.toThrow("clear blocked");
    await expect(r2).rejects.toThrow("clear blocked");

    const r3 = retryHost.terminateDraft();
    expect(r3).not.toBe(r1);
    await expect(r3).resolves.toBeUndefined();
    expect(clearDraftHostSession).toHaveBeenCalledTimes(2);
  });

  it("prevents a quiesced or disposed predecessor's running action and pause-resume continuation from arming timers, prevents land-suggestion reservation leaks during quiesce, and closes buffered connections", async () => {
    vi.useFakeTimers();
    try {
      const makeDeferred = <T = void>() => {
        let resolve!: (value: T) => void;
        let reject!: (error: unknown) => void;
        const promise = new Promise<T>((res, rej) => {
          resolve = res;
          reject = rej;
        });
        return { promise, resolve, reject };
      };

      const draftingView = (pickNumber = 1) => ({
        status: "Drafting",
        kind: "Premier",
        pick_number: pickNumber,
        current_pack_number: 1,
        pack_count: 3,
        cards_per_pack: 15,
        pick_steps_per_pack: 15,
        pass_direction: "Left",
        current_pack: [{ instance_id: "c1", name: "Island" }],
        pool: [],
        pool_groups: {
          color_groups: [],
          type_groups: [],
          cmc_groups: [],
          rarity_groups: [],
          type_filter_options: [],
          color_filter_options: [],
          color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
          workspace_capabilities: { rarity_group_order: null },
          workspace_row_classification: { creature_instance_ids: [], noncreature_instance_ids: [] },
        },
        seats: [
          { seat_index: 0, display_name: "Host", is_bot: false, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
          { seat_index: 1, display_name: "Guest", is_bot: false, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
        ],
        pairings: [],
        standings: [],
        current_round: 0,
        next_pairing_round: 1,
        tournament_format: "Swiss",
        pod_policy: "Competitive",
        match_config: { match_type: "Bo1" },
      }) as unknown as DraftPlayerView;

      type TimerTestHost = {
        adapter: {
          createMultiplayerDraft: ReturnType<typeof vi.fn>;
          getViewForSeat: ReturnType<typeof vi.fn>;
          exportSession: ReturnType<typeof vi.fn>;
          draftProcedure: ReturnType<typeof vi.fn>;
          submitPickForSeat: ReturnType<typeof vi.fn>;
          setSeatConnected: ReturnType<typeof vi.fn>;
          suggestLandsForSeat: ReturnType<typeof vi.fn>;
        };
        draftStarted: boolean;
        paused: boolean;
        manualPause: boolean;
        timerInterval: ReturnType<typeof setInterval> | null;
        timerGeneration: number;
        autoPickAllPending: ReturnType<typeof vi.fn>;
        autoSubmitSideboards: ReturnType<typeof vi.fn>;
        autoChoosePlayDraw: ReturnType<typeof vi.fn>;
        expireReconnectGrace: ReturnType<typeof vi.fn>;
        startPickTimer: (pickNumber?: number, durationOverride?: number) => void;
        onPickTimerTick: (generation?: number) => void;
        startSideboardTimer: (matchId: string, durationOverride?: number) => void;
        startPlayDrawTimer: (matchId: string, durationOverride?: number) => void;
        reconcileEffectivePause: () => void;
        handleGuestSessionMessage: (seat: number, msg: DraftP2PMessage, session: DraftPeerSession) => void;
        handleGuestDisconnect: (seat: number) => void;
        handleNewConnection: (conn: { close: () => void }) => void;
        guestSessions: Map<number, DraftPeerSession>;
        seatTokens: Map<number, string>;
        seatNames: Map<number, string>;
        perSeatWorkspaceSnapshots: Map<number, unknown>;
        disconnectedSeats: Map<number, { deadlineAt: number; timer: ReturnType<typeof setTimeout> | null }>;
        guestLandSuggestionReservations: Map<number, unknown>;
      };

      const makeCompetitiveHost = () => {
        const host = new P2PDraftHost(
          { id: "host-peer", destroy: vi.fn() } as never,
          () => () => {},
          { type: "Set", data: { set_pool_json: "{}" } },
          "Premier",
          2,
          "Host",
          "Swiss",
          "Competitive",
          5_000,
          "timer-fence-pod",
          "ABCDE",
        );
        const priv = host as unknown as TimerTestHost;
        priv.adapter = {
          createMultiplayerDraft: vi.fn(async () => draftingView(1)),
          getViewForSeat: vi.fn(async () => draftingView(1)),
          exportSession: vi.fn(async () => "{\"status\":\"Drafting\"}"),
          draftProcedure: vi.fn(async () => ({
            pod_size: 2,
            human_seats: 2,
            min_pod_size: 2,
            max_pod_size: 8,
            allowed_pod_sizes: [2, 4, 8],
            packs_per_player: 3,
            cards_per_pick: 1,
            pick_selection_mode: "Direct",
            distribution: "PickAndPass",
            allowed_set_layouts: ["UniformByRound"],
            min_deck_size: 40,
            cube_min_deck_size: 40,
            commanders_required: 0,
            post_draft_play: "TournamentPairings",
            launch_capability: "None",
            match_config: { match_type: "Bo1" },
          })),
          submitPickForSeat: vi.fn(async () => draftingView(2)),
          setSeatConnected: vi.fn(async () => draftingView(1)),
          suggestLandsForSeat: vi.fn(async () => ({ Island: 17 })),
        };
        return { host, priv };
      };

      // Positive control: live Competitive host arms pick timer and fires autoPickAllPending at expiry
      {
        const { host, priv } = makeCompetitiveHost();
        const autoPickCalls = vi.fn(async () => {});
        priv.autoPickAllPending = autoPickCalls;
        priv.startPickTimer(1, 2_000);
        expect(priv.timerInterval).not.toBeNull();
        await vi.advanceTimersByTimeAsync(2_000);
        expect(autoPickCalls).toHaveBeenCalledOnce();
        await host.dispose();
      }

      // (a) In-flight startDraft completing during quiesceInstallation drains and leaves zero live interval
      {
        const { host, priv } = makeCompetitiveHost();
        const autoPickCalls = vi.fn(async () => {});
        priv.autoPickAllPending = autoPickCalls;
        const gate = makeDeferred<DraftPlayerView>();
        priv.adapter.createMultiplayerDraft.mockImplementationOnce(() => gate.promise);

        const starting = host.startDraft();
        await Promise.resolve();
        const quiescing = host.quiesceInstallation();
        let quiesceSettled = false;
        void quiescing.then(() => { quiesceSettled = true; });
        await Promise.resolve();
        expect(quiesceSettled).toBe(false);

        gate.resolve(draftingView(1));
        await Promise.all([starting, quiescing]);
        expect(quiesceSettled).toBe(true);
        expect(priv.timerInterval).toBeNull();

        await vi.advanceTimersByTimeAsync(120_000);
        expect(autoPickCalls).not.toHaveBeenCalled();
        await host.dispose();
      }

      // (b) In-flight reconcileEffectivePause async getViewForSeat(0) resolving during quiesce is drained and arms zero timer
      {
        const { host, priv } = makeCompetitiveHost();
        const autoPickCalls = vi.fn(async () => {});
        priv.autoPickAllPending = autoPickCalls;
        priv.draftStarted = true;
        priv.paused = true;
        priv.manualPause = false;
        const viewGate = makeDeferred<DraftPlayerView>();
        priv.adapter.getViewForSeat.mockImplementationOnce(() => viewGate.promise);

        priv.reconcileEffectivePause();
        const quiescing = host.quiesceInstallation();
        let quiesceSettled = false;
        void quiescing.then(() => { quiesceSettled = true; });
        await Promise.resolve();
        expect(quiesceSettled).toBe(false);

        viewGate.resolve(draftingView(1));
        await quiescing;
        expect(quiesceSettled).toBe(true);
        expect(priv.timerInterval).toBeNull();

        await vi.advanceTimersByTimeAsync(120_000);
        expect(autoPickCalls).not.toHaveBeenCalled();
        await host.dispose();
      }

      // (c) Sideboard, play/draw, and reconnect grace during quiesce arm zero timer,
      // (e) stale generation callback ignored, (f) draft_suggest_lands during quiesce does not wedge seat,
      // (h) resumeInstallation re-arms preserved timers and replays deferred disconnects
      {
        const { host, priv } = makeCompetitiveHost();
        const autoPickCalls = vi.fn(async () => {});
        const autoSideboard = vi.fn(async () => {});
        const autoPlayDraw = vi.fn(async () => {});
        const expireGrace = vi.fn(async () => {});
        priv.autoPickAllPending = autoPickCalls;
        priv.autoSubmitSideboards = autoSideboard;
        priv.autoChoosePlayDraw = autoPlayDraw;
        priv.expireReconnectGrace = expireGrace;
        priv.draftStarted = true;

        const guestSession = {
          send: vi.fn(async () => {}),
          close: vi.fn(),
        } as unknown as DraftPeerSession;
        priv.guestSessions.set(1, guestSession);
        priv.seatTokens.set(1, "tok-1");
        priv.seatNames.set(1, "Guest");

        priv.startPickTimer(1, 3_000);
        const staleGen = priv.timerGeneration;
        await host.quiesceInstallation();
        expect(priv.timerInterval).toBeNull();

        // Stale generation tick ignored even if invoked directly
        priv.onPickTimerTick(staleGen);
        expect(autoPickCalls).not.toHaveBeenCalled();

        // Sideboard and play/draw timers during quiesced update logical fields without arming setInterval
        priv.startSideboardTimer("m1", 2_000);
        expect(priv.timerInterval).toBeNull();
        priv.startPlayDrawTimer("m1", 2_000);
        expect(priv.timerInterval).toBeNull();

        // Guest disconnect during quiesced is deferred, not armed
        priv.handleGuestDisconnect(1);
        expect(priv.disconnectedSeats.size).toBe(0);

        // Guest draft_suggest_lands during quiesced is ignored and does NOT leak a reservation
        priv.handleGuestSessionMessage(
          1,
          { type: "draft_suggest_lands", requestId: "req-quiesced" },
          guestSession,
        );
        expect(priv.guestLandSuggestionReservations.size).toBe(0);

        // Advance timers far past all durations while quiesced: zero expiry fires
        await vi.advanceTimersByTimeAsync(120_000);
        expect(autoPickCalls).not.toHaveBeenCalled();
        expect(autoSideboard).not.toHaveBeenCalled();
        expect(autoPlayDraw).not.toHaveBeenCalled();
        expect(expireGrace).not.toHaveBeenCalled();

        // Restore a clean pick timer remaining window, resumeInstallation re-arms timer and replays deferred disconnect
        priv.startPickTimer(1, 3_000);
        host.resumeInstallation(null, null);
        // Replayed disconnect pauses the pod (freezing timer) and schedules reconnect grace
        expect(priv.disconnectedSeats.has(1)).toBe(true);
        expect(priv.disconnectedSeats.get(1)?.timer).not.toBeNull();
        await vi.advanceTimersByTimeAsync(6_000);
        expect(expireGrace).toHaveBeenCalledWith(1);

        // Seat 1 reconnects and draft_suggest_lands works cleanly (no wedged reservation)
        priv.guestSessions.set(1, guestSession);
        priv.perSeatWorkspaceSnapshots.set(1, {
          schemaVersion: 1,
          placements: { c1: { zone: "deck", row: 0, column: 0, order: 0 } },
          virtualBasics: [],
        });
        priv.adapter.getViewForSeat.mockResolvedValueOnce({
          ...draftingView(1),
          status: "Deckbuilding",
          pool: [{ instance_id: "c1", name: "Opt", type_line: "Instant" }],
        });
        priv.handleGuestSessionMessage(
          1,
          { type: "draft_suggest_lands", requestId: "req-live" },
          guestSession,
        );
        await vi.waitFor(() => {
          expect(guestSession.send).toHaveBeenCalledWith(
            expect.objectContaining({ type: "draft_suggest_lands_result", requestId: "req-live" }),
          );
        });
        await host.dispose();
      }

      // (d) dispose() while action is in-flight prevents post-dispose startPickTimer from arming a zombie interval
      {
        const { host, priv } = makeCompetitiveHost();
        const autoPickCalls = vi.fn(async () => {});
        priv.autoPickAllPending = autoPickCalls;
        const gate = makeDeferred<DraftPlayerView>();
        priv.adapter.createMultiplayerDraft.mockImplementationOnce(() => gate.promise);

        const starting = host.startDraft();
        await Promise.resolve();
        const disposing = host.dispose();
        gate.resolve(draftingView(1));
        await Promise.allSettled([starting, disposing]);

        priv.startPickTimer(1, 2_000);
        expect(priv.timerInterval).toBeNull();
        await vi.advanceTimersByTimeAsync(10_000);
        expect(autoPickCalls).not.toHaveBeenCalled();
      }

      // (g) Buffered preparedConnections are closed on retireInstallation() and on dispose()
      {
        const { host: hostA, priv: privA } = makeCompetitiveHost();
        await hostA.quiesceInstallation();
        const connRetire = { close: vi.fn() };
        privA.handleNewConnection(connRetire);
        expect(connRetire.close).not.toHaveBeenCalled();
        hostA.retireInstallation();
        expect(connRetire.close).toHaveBeenCalledOnce();
        await hostA.dispose();

        const { host: hostB, priv: privB } = makeCompetitiveHost();
        await hostB.quiesceInstallation();
        const connDispose = { close: vi.fn() };
        privB.handleNewConnection(connDispose);
        expect(connDispose.close).not.toHaveBeenCalled();
        await hostB.dispose();
        expect(connDispose.close).toHaveBeenCalledOnce();
      }
    } finally {
      vi.useRealTimers();
    }
  });
});

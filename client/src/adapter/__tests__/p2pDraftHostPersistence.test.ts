import "fake-indexeddb/auto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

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
  saveOwnedDraftHostSession: vi.fn<(owner: unknown, session: unknown) => Promise<void>>(async () => {}),
}));

vi.mock("../draft-adapter", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../draft-adapter")>();
  const DraftAdapterMock = Object.assign(
    vi.fn().mockImplementation(function () {
      return {};
    }),
    {
      forLease: vi.fn((_lease: unknown, binding: unknown) => binding),
    },
  );
  return {
    ...actual,
    // draft-core's workspace operations: contract-faithful fakes.
    ...(await import("../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports,
    DraftAdapter: DraftAdapterMock,
  };
});

vi.mock("../../services/draftPersistence", () => ({
  clearDraftHostSession,
  clearOwnedDraftHostSession,
  loadDraftHostSession: vi.fn(async () => ({ type: "absent" })),
  releaseDraftHostSession,
  saveDraftHostSession,
  saveOwnedDraftHostSession,
}));

import { P2PDraftHost, type DraftHostEvent } from "../p2p-draft-host";
import type {
  DraftEngineOperationLease,
  DraftEngineSessionOwner,
  DraftPlayerView,
  PairingView,
} from "../draft-adapter";
import {
  DRAFT_PROTOCOL_VERSION, DraftPauseReason, decodeDraftWireMessage, encodeDraftWireMessage,
  type DraftMatchBinding, type DraftP2PMessage,
} from "../../network/draftProtocol";
import { createDraftPeerSession, type DraftPeerSession } from "../../network/draftPeerSession";
import * as draftProtocol from "../../network/draftProtocol";
import { FakeDraftDataConnection } from "../../network/__tests__/fakeDraftDataConnection";
import type { DraftHostSessionOwner, PersistedDraftHostSession } from "../../services/draftPersistence";
import { commandAcknowledgement, draftIntergameDigest, type DraftIntergameCommand } from "../../services/intergameCommandLedger";
import { draftLobbyMetadataFixture, draftProcedureFixture } from "./draftProcedureFixture";
import type { DraftWorkspaceState } from "../../components/draft/workspace/types";

type PersistenceHost = {
  adapter: { exportSession: () => Promise<string> };
  draftStarted: boolean;
  persistQueue: Promise<void>;
  persistSessionStrict: () => Promise<void>;
};

type AdmissionHost = PersistenceHost & {
  procedure: unknown;
  lobbyMetadata?: unknown;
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

  describe.each(["retireInstallation", "blockInstallation"] as const)("a save cut off by %s", (end) => {
    /** A started host whose session exports its own number of saves so far, over a gated store. */
    function savingHost() {
      const host = recoveredHost("Cut off");
      const priv = host as unknown as PersistenceHost;
      priv.draftStarted = true;
      let exported = 0;
      priv.adapter.exportSession = vi.fn(async () => JSON.stringify({ status: "Drafting", exported: ++exported }));
      const save = () => priv.persistSessionStrict().then(() => "saved", (error: unknown) => String(error));
      /** Holds the next write open. */
      const holdWrite = () => {
        let release!: () => void;
        const reached = new Promise<void>((resolve) => {
          saveDraftHostSession.mockImplementationOnce(() => {
            resolve();
            return new Promise<void>((open) => { release = open; });
          });
        });
        return { reached, release: () => release() };
      };
      return { host, priv, save, holdWrite };
    }

    it.each([
      ["before it was asked for", 0],
      ["while it waited for an earlier save", 1],
      ["while its session was exported", 0],
      ["while an earlier failed result was saved first", 2],
    ] as const)("fails for its caller when that comes %s", async (when, writes) => {
      const { host, priv, save, holdWrite } = savingHost();
      let outcome: Promise<string>;
      if (when === "before it was asked for") {
        host[end]();
        outcome = save();
      } else if (when === "while its session was exported") {
        priv.adapter.exportSession = vi.fn(async () => {
          host[end]();
          return "{}";
        });
        outcome = save();
      } else {
        if (writes === 2) {
          saveDraftHostSession.mockRejectedValueOnce(new Error("disk full"));
          await expect(save()).resolves.toBe("Error: disk full");
        }
        const held = holdWrite();
        const earlier = writes === 1 ? save() : null;
        outcome = save();
        await held.reached;
        host[end]();
        held.release();
        // The earlier save did land.
        if (earlier) await expect(earlier).resolves.toBe("saved");
      }

      await expect(outcome).resolves.toContain("draft host installation");
      expect(saveDraftHostSession).toHaveBeenCalledTimes(writes);
      await host.dispose();
    });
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
      handleGuestSessionMessage: (seat: number, message: DraftP2PMessage, session: unknown) => void;
      mutationQueue: Promise<void>;
    };
    const view = { status: "Pairing", seats: [{ has_submitted_deck: true, is_bot: false }] };
    privateHost.draftStarted = true;
    privateHost.adapter.submitDeckForSeat = vi.fn(async () => view);
    privateHost.adapter.getViewForSeat = vi.fn(async () => view);
    privateHost.adapter.exportSession = vi.fn(async () => "{\"status\":\"Deckbuilding\"}");
    // Generation leaves Pairing, as the engine's does.
    privateHost.generatePairingsInner = vi.fn(async () => { view.status = "MatchInProgress"; });
    const session = { send: vi.fn(async () => {}) };
    privateHost.guestSessions.set(1, session);
    saveDraftHostSession.mockRejectedValueOnce(new Error("IDB unavailable"));

    await expect(privateHost.handleGuestMessage(1, deckCommand("submission-1")))
      .rejects.toThrow("IDB unavailable");
    expect(session.send).toHaveBeenCalledWith(expect.objectContaining({
      type: "draft_error", submissionId: "submission-1", submissionDisposition: "Retryable",
    }));

    // The connection's retry enters through the queue, as the transport delivers it.
    privateHost.handleGuestSessionMessage(1, deckCommand("submission-1"), session);
    await vi.waitFor(() => expect(privateHost.generatePairingsInner).toHaveBeenCalled());
    for (let i = 0; i < 8; i++) await privateHost.mutationQueue;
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
      privateHost.adapter.draftProcedure = vi.fn(async () => draftProcedureFixture({ match_config: { match_type: "Bo1" } }));
      (privateHost.adapter as unknown as Record<string, unknown>).draftLobbyMetadata = vi.fn(async () => draftLobbyMetadataFixture());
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
    adapter.draftProcedure = vi.fn(async () => draftProcedureFixture({ match_config: { match_type: "Bo1" } }));
    (adapter as unknown as Record<string, unknown>).draftLobbyMetadata = vi.fn(async () => draftLobbyMetadataFixture());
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
    await expect(host.getHostView()).rejects.toThrow("Leave engine compensation failed");
    await expect(
      (host as unknown as {
        awaitAdmittedHostView: (fn: () => Promise<unknown>) => Promise<unknown>;
      }).awaitAdmittedHostView(() => Promise.resolve({ status: "Drafting" })),
    ).rejects.toThrow("Leave engine compensation failed");
    await expect(
      (host as unknown as { persistSessionStrict: () => Promise<void> }).persistSessionStrict(),
    ).rejects.toThrow("Leave engine compensation failed");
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
    privateHost.procedure = draftProcedureFixture({ match_config: { match_type: "Bo1" } });
    privateHost.lobbyMetadata = draftLobbyMetadataFixture();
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
    recoveredPrivate.procedure = draftProcedureFixture({ match_config: { match_type: "Bo1" } });
    recoveredPrivate.lobbyMetadata = draftLobbyMetadataFixture();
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
    privateHost.procedure = draftProcedureFixture({ match_config: { match_type: "Bo1" } });
    privateHost.lobbyMetadata = draftLobbyMetadataFixture();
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
    privateHost.procedure = draftProcedureFixture({ match_config: { match_type: "Bo1" } });
    privateHost.lobbyMetadata = draftLobbyMetadataFixture();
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
    privateHost.procedure = draftProcedureFixture({ match_config: { match_type: "Bo1" } });
    privateHost.lobbyMetadata = draftLobbyMetadataFixture();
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
    privateHost.procedure = draftProcedureFixture({ match_config: { match_type: "Bo1" } });
    privateHost.lobbyMetadata = draftLobbyMetadataFixture();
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
    privateHost.procedure = draftProcedureFixture({ match_config: { match_type: "Bo1" } });
    privateHost.lobbyMetadata = draftLobbyMetadataFixture();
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
    adapter.draftProcedure = vi.fn(async () => draftProcedureFixture({ match_config: { match_type: "Bo1" } }));
    adapter.draftLobbyMetadata = vi.fn(async () => draftLobbyMetadataFixture());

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
    (ephemeral as unknown as { adapter: Record<string, unknown> }).adapter.draftProcedure = vi.fn(async () => draftProcedureFixture({ match_config: { match_type: "Bo1" } }));
    (ephemeral as unknown as { adapter: Record<string, unknown> }).adapter.draftLobbyMetadata = vi.fn(async () => draftLobbyMetadataFixture());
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
    (host as unknown as { adapter: Record<string, unknown> }).adapter.draftProcedure = vi.fn(async () => draftProcedureFixture({ match_config: { match_type: "Bo1" } }));
    (host as unknown as { adapter: Record<string, unknown> }).adapter.draftLobbyMetadata = vi.fn(async () => draftLobbyMetadataFixture());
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
      adapter.draftProcedure = vi.fn(async () => draftProcedureFixture({ match_config: { match_type: "Bo1" } }));
      adapter.draftLobbyMetadata = vi.fn(async () => draftLobbyMetadataFixture());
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
        releaseProcedure = () => resolve(draftProcedureFixture({ match_config: { match_type: "Bo1" } }));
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
    closedAdapter.draftProcedure = vi.fn(async () => draftProcedureFixture({ match_config: { match_type: "Bo1" } }));
    closedAdapter.draftLobbyMetadata = vi.fn(async () => draftLobbyMetadataFixture());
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
    adapter.draftProcedure = vi.fn(async () => draftProcedureFixture({ match_config: { match_type: "Bo1" } }));
    adapter.draftLobbyMetadata = vi.fn(async () => draftLobbyMetadataFixture());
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
          draftLobbyMetadata: ReturnType<typeof vi.fn>;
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
        Reflect.set(priv, "lobbyMetadata", draftLobbyMetadataFixture({ pick_clock: "Timed" }));
        priv.adapter = {
          createMultiplayerDraft: vi.fn(async () => draftingView(1)),
          getViewForSeat: vi.fn(async () => draftingView(1)),
          exportSession: vi.fn(async () => "{\"status\":\"Drafting\"}"),
          draftLobbyMetadata: vi.fn(async () => draftLobbyMetadataFixture({ pick_clock: "Timed" })),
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
        const connRetire = new FakeDraftDataConnection();
        privA.handleNewConnection(connRetire);
        expect(connRetire.open).toBe(true);
        hostA.retireInstallation();
        expect(connRetire.open).toBe(false);
        await hostA.dispose();

        const { host: hostB, priv: privB } = makeCompetitiveHost();
        await hostB.quiesceInstallation();
        const connDispose = new FakeDraftDataConnection();
        privB.handleNewConnection(connDispose);
        expect(connDispose.open).toBe(true);
        await hostB.dispose();
        expect(connDispose.open).toBe(false);
      }
    } finally {
      vi.useRealTimers();
    }
  });

  function makePersistentPodHost(options: {
    podSize?: number;
    podPolicy?: "Competitive" | "Casual";
    kind?: "Premier" | "Traditional" | "CommanderDraft" | "Winston";
    persistenceId?: string;
    gracePeriodMs?: number;
  } = {}) {
    const kind = options.kind ?? "Premier";
    const podSize = options.podSize ?? 2;
    const podPolicy = options.podPolicy ?? "Competitive";
    const persistenceId = options.persistenceId ?? "pending-result-pod";
    return new P2PDraftHost(
      { id: "host-peer" } as never,
      () => () => {},
      { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } } as never,
      kind,
      podSize,
      "Host",
      "Swiss",
      podPolicy,
      options.gracePeriodMs ?? 60_000,
      persistenceId,
      "ABCDE",
    );
  }

  function simpleDraftingView(overrides: Record<string, unknown> = {}): DraftPlayerView {
    return {
      status: "Drafting",
      kind: "Premier",
      launch_capability: "None",
      distribution: "PickAndPass",
      commanders_required: 0,
      current_pack: [{ instance_id: "c1", name: "Opt" }],
      required_pick_count: 1,
      draft_effects: [],
      pool: [],
      pool_groups: {
        color_groups: [], type_groups: [], cmc_groups: [], rarity_groups: [],
        type_filter_options: [], color_filter_options: [],
        color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
        workspace_capabilities: { rarity_group_order: null },
        workspace_row_classification: { creature_instance_ids: [], noncreature_instance_ids: [] },
      },
      seats: [
        { seat_index: 0, display_name: "Host", is_bot: false, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
        { seat_index: 1, display_name: "Guest", is_bot: false, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
      ],
      current_pack_number: 1,
      pick_number: 1,
      pass_direction: "Left",
      cards_per_pack: 15,
      pack_count: 3,
      min_deck_size: 40,
      addable_cards: [],
      timer_remaining_ms: null,
      standings: [],
      current_round: 0,
      tournament_format: "Swiss",
      pod_policy: "Competitive",
      pairings: [],
      match_config: { match_type: "Bo1" },
      ...overrides,
    } as unknown as DraftPlayerView;
  }

  it("keeps a pick dirty when export fails and commits it on retry without re-reducing", async () => {
    const host = makePersistentPodHost({ podPolicy: "Casual" });
    const priv = host as unknown as {
      adapter: Record<string, ReturnType<typeof vi.fn>>;
      draftStarted: boolean;
    };
    const submitPickForSeat = vi.fn(async () => simpleDraftingView({ pick_number: 2 }));
    const exportSession = vi.fn()
      .mockRejectedValueOnce(new Error("export failed"))
      .mockRejectedValueOnce(new Error("export still failed"))
      .mockResolvedValueOnce('{"pick":1}');
    priv.draftStarted = true;
    priv.adapter = {
      submitPickForSeat,
      getViewForSeat: vi.fn(async () => simpleDraftingView({ pick_number: 2 })),
      allPicksSubmitted: vi.fn(async () => false),
      exportSession,
    };

    const events = vi.fn();
    host.onEvent(events);

    await expect(host.submitHostPick(["c1"])).rejects.toThrow("export failed");
    expect(submitPickForSeat).toHaveBeenCalledOnce();
    expect(saveDraftHostSession).not.toHaveBeenCalled();
    expect(() => host.isStarted).toThrow("awaiting durability");
    expect(events).not.toHaveBeenCalledWith(expect.objectContaining({ type: "pickReceived" }));

    // A second pick while export still fails must not invoke submitPickForSeat again.
    await expect(host.submitHostPick(["c2"])).rejects.toThrow("export still failed");
    expect(submitPickForSeat).toHaveBeenCalledOnce();

    // Once export succeeds, getHostView() flushes the pending pick without re-reducing.
    const view = await host.getHostView();
    expect(view.pick_number).toBe(2);
    expect(saveDraftHostSession).toHaveBeenCalledOnce();
    expect(saveDraftHostSession).toHaveBeenCalledWith("pending-result-pod", expect.objectContaining({
      draftSessionJson: '{"pick":1}',
    }));
    expect(submitPickForSeat).toHaveBeenCalledOnce();
    expect(host.isStarted).toBe(true);

    // Non-persistent sibling remains unaffected.
    const nonPersistent = ephemeralHost("Local");
    const ep = nonPersistent as unknown as {
      adapter: Record<string, ReturnType<typeof vi.fn>>;
      draftStarted: boolean;
    };
    ep.draftStarted = true;
    ep.adapter = {
      submitPickForSeat: vi.fn(async () => simpleDraftingView()),
      getViewForSeat: vi.fn(async () => simpleDraftingView()),
      allPicksSubmitted: vi.fn(async () => false),
    };
    await nonPersistent.submitHostPick(["c1"]);
    expect(nonPersistent.isStarted).toBe(true);
    await host.dispose();
    await nonPersistent.dispose();
  });

  it("replays an exact captured pick snapshot without re-exporting after a failed save", async () => {
    const host = makePersistentPodHost({ podPolicy: "Casual" });
    const priv = host as unknown as {
      adapter: Record<string, ReturnType<typeof vi.fn>>;
      draftStarted: boolean;
    };
    const submitPickForSeat = vi.fn(async () => simpleDraftingView({ pick_number: 2 }));
    const exportSession = vi.fn(async () => '{"captured":"exact-pick"}');
    priv.draftStarted = true;
    priv.adapter = {
      submitPickForSeat,
      getViewForSeat: vi.fn(async () => simpleDraftingView({ pick_number: 2 })),
      allPicksSubmitted: vi.fn(async () => false),
      exportSession,
    };
    const events = vi.fn();
    host.onEvent(events);

    saveDraftHostSession
      .mockRejectedValueOnce(new Error("IDB busy"))
      .mockResolvedValueOnce(undefined);

    await expect(host.submitHostPick(["c1"])).rejects.toThrow("IDB busy");
    expect(saveDraftHostSession).toHaveBeenCalledOnce();
    const firstSnapshot = saveDraftHostSession.mock.calls[0]?.[1];
    expect(() => host.isPaused).toThrow("awaiting durability");
    expect(events).not.toHaveBeenCalledWith(expect.objectContaining({ type: "viewUpdated" }));

    await host.getHostView();
    // The heal records the view; the drain publishes it as a queued mutation.
    await Reflect.get(host, "mutationQueue");
    expect(exportSession).toHaveBeenCalledOnce();
    expect(submitPickForSeat).toHaveBeenCalledOnce();
    expect(saveDraftHostSession).toHaveBeenCalledTimes(2);
    expect(saveDraftHostSession).toHaveBeenNthCalledWith(2, "pending-result-pod", firstSnapshot);
    expect(events).toHaveBeenCalledWith(expect.objectContaining({ type: "viewUpdated" }));
    expect(host.isPaused).toBe(false);

    // Hostile sibling: a failed lobby save also stays captured and commits on retry.
    saveDraftHostSession.mockClear();
    const lobbyHost = makePersistentPodHost({ persistenceId: "lobby-captured-pod" });
    const lobbyPriv = lobbyHost as unknown as {
      adapter: Record<string, ReturnType<typeof vi.fn>>;
    };
    lobbyPriv.adapter = {
      draftProcedure: vi.fn(async () => draftProcedureFixture({ pod_size: 2, human_seats: 2 })),
      draftLobbyMetadata: vi.fn(async () => draftLobbyMetadataFixture()),
    };
    saveDraftHostSession
      .mockRejectedValueOnce(new Error("lobby write failed"))
      .mockResolvedValueOnce(undefined);
    await expect(lobbyHost.initialize()).rejects.toThrow("lobby write failed");
    const lobbySnapshot = saveDraftHostSession.mock.calls[0]?.[1];
    expect(() => lobbyHost.isStarted).toThrow("awaiting durability");
    await lobbyHost.getHostView();
    expect(saveDraftHostSession).toHaveBeenCalledTimes(2);
    expect(saveDraftHostSession).toHaveBeenNthCalledWith(2, "lobby-captured-pod", lobbySnapshot);
    expect(lobbyHost.isStarted).toBe(false);

    await host.dispose();
    await lobbyHost.dispose();
  });

  it("blocks reads and further saves when session-ended leave engine compensation fails and flushes prior picks before leave", async () => {
    const host = makePersistentPodHost({ podPolicy: "Casual" });
    const priv = host as unknown as {
      adapter: Record<string, ReturnType<typeof vi.fn>>;
      draftStarted: boolean;
      guestSessions: Map<number, unknown>;
      seatTokens: Map<number, string>;
      seatNames: Map<number, string>;
      handleGuestMessage: (seat: number, msg: unknown, session: unknown) => Promise<void>;
      persistSessionStrict: () => Promise<void>;
    };
    let disconnect!: () => void;
    const session = {
      onDisconnect: vi.fn((cb: () => void) => {
        disconnect = cb;
        return vi.fn();
      }),
      send: vi.fn(async () => {}),
      close: vi.fn(),
    };
    priv.draftStarted = true;
    priv.guestSessions.set(1, session);
    priv.seatTokens.set(1, "leave-token");
    priv.seatNames.set(1, "Guest");
    let stateJson = '{"pick":0}';
    priv.adapter = {
      submitPickForSeat: vi.fn(async () => {
        stateJson = '{"pick":1}';
        return simpleDraftingView();
      }),
      getViewForSeat: vi.fn(async () => simpleDraftingView()),
      allPicksSubmitted: vi.fn(async () => false),
      setSeatConnected: vi.fn()
        .mockResolvedValueOnce(simpleDraftingView())
        .mockRejectedValueOnce(new Error("session-ended engine rollback failed")),
      exportSession: vi.fn(async () => stateJson),
    };

    // First create an unrelated failed pick save, then invoke leave: leave must
    // flush the prior pick BEFORE mutating, never discarding the prior pick.
    saveDraftHostSession
      .mockRejectedValueOnce(new Error("pick save failed"))
      .mockResolvedValueOnce(undefined)
      .mockImplementationOnce(() => {
        disconnect();
        return Promise.reject(new Error("leave save failed"));
      });

    await expect(host.submitHostPick(["c1"])).rejects.toThrow("pick save failed");
    await expect(priv.handleGuestMessage(1, {
      type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
    }, session)).rejects.toThrow("leave save failed");

    // Prior pick was flushed on call 2; leave save attempted on call 3; no call 4 after failed rollback.
    expect(saveDraftHostSession).toHaveBeenCalledTimes(3);
    expect(saveDraftHostSession).toHaveBeenNthCalledWith(2, "pending-result-pod", expect.objectContaining({
      draftSessionJson: '{"pick":1}',
      seatTokens: { 1: "leave-token" },
    }));
    await expect(host.getHostView()).rejects.toThrow("Leave engine compensation failed");
    await expect(priv.persistSessionStrict()).rejects.toThrow("Leave engine compensation failed");
    await host.dispose();
  });

  it("saves disconnected recovery after a failed reconnect save instead of replaying its connected snapshot", async () => {
    const host = makePersistentPodHost({ podPolicy: "Casual" });
    const priv = host as unknown as {
      adapter: Record<string, ReturnType<typeof vi.fn>>;
      draftStarted: boolean;
      seatTokens: Map<number, string>;
      seatNames: Map<number, string>;
      disconnectedSeats: Map<number, { deadlineAt: number; timer: null }>;
      handleReconnect: (session: unknown, token: string) => Promise<void>;
    };
    let connected = false;
    priv.draftStarted = true;
    priv.seatTokens.set(1, "guest-token");
    priv.seatNames.set(1, "Guest");
    priv.disconnectedSeats.set(1, { deadlineAt: Date.now() + 60_000, timer: null });
    priv.adapter = {
      setSeatConnected: vi.fn(async (_seat: number, next: boolean) => {
        connected = next;
        return simpleDraftingView();
      }),
      exportSession: vi.fn(async () => JSON.stringify({ connected })),
      getViewForSeat: vi.fn(async () => simpleDraftingView()),
    };
    const session = {
      onDisconnect: vi.fn(() => vi.fn()),
      onMessage: vi.fn(() => vi.fn()),
      send: vi.fn(async () => {}),
      close: vi.fn(),
    };
    saveDraftHostSession
      .mockRejectedValueOnce(new Error("IDB unavailable"))
      .mockResolvedValueOnce(undefined);

    await priv.handleReconnect(session, "guest-token");

    expect(priv.adapter.setSeatConnected).toHaveBeenNthCalledWith(1, 1, true);
    expect(priv.adapter.setSeatConnected).toHaveBeenNthCalledWith(2, 1, false);
    expect(saveDraftHostSession).toHaveBeenCalledTimes(2);
    expect(saveDraftHostSession.mock.calls[0]?.[1]).toMatchObject({ draftSessionJson: '{"connected":true}' });
    expect(saveDraftHostSession.mock.calls[1]?.[1]).toMatchObject({ draftSessionJson: '{"connected":false}' });
    expect(session.send).not.toHaveBeenCalledWith(expect.objectContaining({ type: "draft_reconnect_ack" }));
    expect(session.close).toHaveBeenCalledWith("Reconnect failed");
    await host.dispose();
  });

  it("blocks reads and further saves when reconnect engine compensation fails", async () => {
    const host = makePersistentPodHost({ podPolicy: "Casual" });
    const priv = host as unknown as {
      adapter: Record<string, ReturnType<typeof vi.fn>>;
      draftStarted: boolean;
      seatTokens: Map<number, string>;
      seatNames: Map<number, string>;
      disconnectedSeats: Map<number, { deadlineAt: number; timer: null }>;
      handleReconnect: (session: unknown, token: string) => Promise<void>;
      persistSessionStrict: () => Promise<void>;
    };
    priv.draftStarted = true;
    priv.seatTokens.set(1, "guest-token");
    priv.seatNames.set(1, "Guest");
    priv.disconnectedSeats.set(1, { deadlineAt: Date.now() + 60_000, timer: null });
    priv.adapter = {
      setSeatConnected: vi.fn()
        .mockResolvedValueOnce(simpleDraftingView())
        .mockRejectedValueOnce(new Error("engine disconnect rollback failed")),
      exportSession: vi.fn(async () => '{"connected":true}'),
      getViewForSeat: vi.fn(async () => simpleDraftingView()),
    };
    const session = {
      onDisconnect: vi.fn(() => vi.fn()),
      onMessage: vi.fn(() => vi.fn()),
      send: vi.fn(async () => {}),
      close: vi.fn(),
    };
    saveDraftHostSession.mockRejectedValueOnce(new Error("IDB unavailable"));

    await priv.handleReconnect(session, "guest-token");

    // No recovery save over diverged engine state.
    expect(saveDraftHostSession).toHaveBeenCalledOnce();
    expect(session.send).not.toHaveBeenCalledWith(expect.objectContaining({ type: "draft_reconnect_ack" }));
    await expect(host.getHostView()).rejects.toThrow("Reconnect engine compensation failed");
    await expect(priv.persistSessionStrict()).rejects.toThrow("Reconnect engine compensation failed");
    await host.dispose();
  });

  it("keeps a failed disconnected-admission rollback pending until flushed before the next admission", async () => {
    const host = makePersistentPodHost({ podSize: 3, podPolicy: "Casual" });
    const priv = host as unknown as Omit<AdmissionHost, "adapter"> & {
      adapter: Record<string, ReturnType<typeof vi.fn>>;
    };
    priv.adapter = {
      draftProcedure: vi.fn(async () => draftProcedureFixture({ pod_size: 3, human_seats: 3 })),
      draftLobbyMetadata: vi.fn(async () => draftLobbyMetadataFixture()),
    };
    await host.initialize();
    saveDraftHostSession.mockClear();

    let disconnectAlice!: () => void;
    const aliceSession = {
      onDisconnect: vi.fn((cb: () => void) => {
        disconnectAlice = cb;
        return vi.fn();
      }),
      onMessage: vi.fn(() => vi.fn()),
      send: vi.fn(async () => {}),
      close: vi.fn(),
    };
    const bobSession = {
      onDisconnect: vi.fn(() => vi.fn()),
      onMessage: vi.fn(() => vi.fn()),
      send: vi.fn(async () => {}),
      close: vi.fn(),
    };

    // Alice's admission write succeeds while Alice disconnects mid-save; then
    // rollbackDisconnectedAdmission's removal save fails and stays pending.
    saveDraftHostSession
      .mockImplementationOnce(async () => { disconnectAlice(); })
      .mockRejectedValueOnce(new Error("rollback write failed"))
      .mockRejectedValueOnce(new Error("storage still down"))
      .mockResolvedValue(undefined);

    await priv.handleNewGuest(aliceSession, "Alice");
    expect(priv.seatTokens.size).toBe(0);
    expect(() => host.isFull).toThrow("awaiting durability");

    // While storage is still down, Bob's admission fails at pre-flush without allocating a seat.
    await expect(priv.handleNewGuest(bobSession, "Bob")).rejects.toThrow("storage still down");
    expect(priv.seatTokens.size).toBe(0);

    // Once storage recovers, Bob's admission flushes Alice's removal snapshot BEFORE admitting Bob.
    await priv.handleNewGuest(bobSession, "Bob");
    expect(saveDraftHostSession).toHaveBeenCalledTimes(5);
    expect(saveDraftHostSession.mock.calls[3]?.[1]).toMatchObject({ seatTokens: {} });
    expect(saveDraftHostSession.mock.calls[4]?.[1]).toMatchObject({
      seatNames: expect.objectContaining({ 1: "Bob" }),
    });
    expect(bobSession.send).toHaveBeenCalledWith(expect.objectContaining({ type: "draft_welcome", seatIndex: 1 }));
    await host.dispose();
  });

  it("commits start and initial bot picks as one durable transaction", async () => {
    const host = makePersistentPodHost({ podSize: 3, podPolicy: "Casual" });
    const priv = host as unknown as {
      adapter: Record<string, ReturnType<typeof vi.fn>>;
    };
    const botPicked: number[] = [];
    const botDraftingView = (seat: number): DraftPlayerView => simpleDraftingView({
      seats: [
        { seat_index: 0, display_name: "Host", is_bot: false, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
        { seat_index: 1, display_name: "Bot 1", is_bot: true, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
        { seat_index: 2, display_name: "Bot 2", is_bot: true, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
      ],
      current_pack: [{ instance_id: `card-${seat}`, name: "Opt" }],
    });
    const submitPickForSeat = vi.fn(async (seat: number) => {
      botPicked.push(seat);
      return botDraftingView(seat);
    });
    priv.adapter = {
      draftProcedure: vi.fn(async () => draftProcedureFixture({ pod_size: 3, human_seats: 1 })),
      draftLobbyMetadata: vi.fn(async () => draftLobbyMetadataFixture()),
      loadCardDatabase: vi.fn(async () => 0),
      createMultiplayerDraft: vi.fn(async () => botDraftingView(0)),
      getViewForSeat: vi.fn(async (seat: number) => botDraftingView(seat)),
      submitPickForSeat,
      allPicksSubmitted: vi.fn(async () => false),
      exportSession: vi.fn(async () => JSON.stringify({ botPicked })),
    };

    await host.initialize();
    saveDraftHostSession.mockClear();

    await host.startDraft(true);

    expect(botPicked).toEqual([1, 2]);
    expect(submitPickForSeat).toHaveBeenCalledTimes(2);
    expect(saveDraftHostSession).toHaveBeenCalledOnce();
    expect(saveDraftHostSession).toHaveBeenCalledWith("pending-result-pod", expect.objectContaining({
      draftStarted: true,
      draftSessionJson: JSON.stringify({ botPicked: [1, 2] }),
    }));
    await host.dispose();
  });

  it("settles each later pick before running the next independent bot pick reducer", async () => {
    const host = makePersistentPodHost({ podSize: 3, podPolicy: "Casual" });
    const priv = host as unknown as {
      adapter: Record<string, ReturnType<typeof vi.fn>>;
      draftStarted: boolean;
    };
    const order: string[] = [];
    const viewFor = (seat: number): DraftPlayerView => simpleDraftingView({
      seats: [
        { seat_index: 0, display_name: "Host", is_bot: false, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
        { seat_index: 1, display_name: "Bot 1", is_bot: true, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
        { seat_index: 2, display_name: "Bot 2", is_bot: true, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
      ],
      current_pack: [{ instance_id: `card-${seat}`, name: "Opt" }],
    });
    const submitPickForSeat = vi.fn(async (seat: number) => {
      order.push(`reduce:${seat}`);
      return viewFor(seat);
    });
    const submitPickWithDraftEffectForSeat = vi.fn(async (seat: number) => {
      order.push(`effect-reduce:${seat}`);
      return viewFor(seat);
    });
    priv.draftStarted = true;
    priv.adapter = {
      getViewForSeat: vi.fn(async (seat: number) => viewFor(seat)),
      submitPickForSeat,
      submitPickWithDraftEffectForSeat,
      allPicksSubmitted: vi.fn(async () => false),
      exportSession: vi.fn(async () => JSON.stringify({ order })),
    };

    // Seat 0 commits, bot 1 fails its save -> bot 2 must NEVER run its reducer.
    saveDraftHostSession
      .mockImplementationOnce(async () => { order.push("save:0"); })
      .mockImplementationOnce(async () => {
        order.push("save-fail:1");
        throw new Error("bot 1 save failed");
      })
      .mockImplementationOnce(async () => {
        order.push("save-still-fail:1");
        throw new Error("bot 1 save still failed");
      })
      .mockImplementation(async () => { order.push("save:ok"); });

    await expect(host.submitHostPick(["c0"])).rejects.toThrow("bot 1 save failed");
    expect(order).toEqual(["reduce:0", "save:0", "reduce:1", "save-fail:1"]);
    expect(submitPickForSeat).toHaveBeenCalledTimes(2);

    // An independent pick invoked while bot 1's result is still uncommitted
    // must settle bot 1 via beforeIndependentReducer() before reducing bot 2.
    const resolveBotPicks = Reflect.get(host, "resolveBotPicks") as (
      options: { emit: boolean; persist: boolean },
    ) => Promise<void>;
    await expect(resolveBotPicks.call(host, { emit: true, persist: true }))
      .rejects.toThrow("bot 1 save still failed");
    expect(submitPickForSeat).toHaveBeenCalledTimes(2);

    // Draft-effect pick (Cogwork Librarian) settles the failed bot 1 snapshot first.
    await host.submitHostPickWithDraftEffect("cogwork-1", ["c0", "c1"]);
    expect(submitPickWithDraftEffectForSeat).toHaveBeenCalledOnce();
    expect(order[5]).toBe("save:ok");
    expect(order[6]).toBe("effect-reduce:0");
    await host.dispose();
  });

  it.each([
    "draft_pick",
    "draft_pick_with_draft_effect",
    "draft_pile_decision",
    "draft_submit_deck",
  ] as const)("does not deliver a saved %s acknowledgement to a replacement session", async (commandType) => {
    const host = makePersistentPodHost({
      kind: commandType === "draft_pile_decision" ? "Winston" : "Premier",
      podPolicy: "Casual",
    });
    const priv = host as unknown as {
      adapter: Record<string, ReturnType<typeof vi.fn>>;
      draftStarted: boolean;
      guestSessions: Map<number, { send: ReturnType<typeof vi.fn> }>;
      handleGuestSessionMessage: (seat: number, msg: unknown, session: unknown) => void;
      mutationQueue: Promise<void>;
    };
    priv.draftStarted = true;
    const baseView = simpleDraftingView({
      status: commandType === "draft_submit_deck" ? "Deckbuilding" : "Drafting",
    });
    priv.adapter = {
      submitPickForSeat: vi.fn(async () => baseView),
      submitPickWithDraftEffectForSeat: vi.fn(async () => baseView),
      submitSharedStackDecisionForSeat: vi.fn(async () => baseView),
      submitDeckForSeat: vi.fn(async () => baseView),
      getViewForSeat: vi.fn(async () => baseView),
      allPicksSubmitted: vi.fn(async () => false),
      exportSession: vi.fn(async () => "{}"),
    };

    const makeMsg = (id: string): DraftP2PMessage => {
      switch (commandType) {
        case "draft_pick":
          return { type: "draft_pick", cardInstanceIds: ["c1"] };
        case "draft_pick_with_draft_effect":
          return { type: "draft_pick_with_draft_effect", effectCardInstanceId: "cogwork", cardInstanceIds: ["c1", "c2"] };
        case "draft_pile_decision":
          return { type: "draft_pile_decision", pile: 0, decision: "Take" };
        case "draft_submit_deck":
          return { type: "draft_submit_deck", submissionId: id, mainDeck: ["Island"], commanders: [] };
      }
    };
    const expectedAckType = commandType === "draft_submit_deck"
      ? "draft_deck_submit_ack"
      : "draft_pick_ack";

    // Positive control: same session DOES receive the acknowledgement.
    const sameSession = { send: vi.fn(async () => {}), close: vi.fn() };
    priv.guestSessions.set(1, sameSession);
    priv.handleGuestSessionMessage(1, makeMsg("same-sub"), sameSession);
    await priv.mutationQueue;
    expect(sameSession.send).toHaveBeenCalledWith(expect.objectContaining({ type: expectedAckType }));

    // Replacement during in-flight save: replacementSession must NOT receive the ack.
    const oldSession = { send: vi.fn(async () => {}), close: vi.fn() };
    const replacementSession = { send: vi.fn(async () => {}), close: vi.fn() };
    priv.guestSessions.set(1, oldSession);

    let markSaving!: () => void;
    const saving = new Promise<void>((resolve) => { markSaving = resolve; });
    let releaseSave!: () => void;
    saveDraftHostSession.mockImplementationOnce(() => new Promise<void>((resolve) => {
      markSaving();
      releaseSave = resolve;
    }));

    priv.handleGuestSessionMessage(1, makeMsg("replaced-sub"), oldSession);
    await saving;
    priv.guestSessions.set(1, replacementSession);
    releaseSave();
    await priv.mutationQueue;

    expect(saveDraftHostSession).toHaveBeenCalled();
    expect(replacementSession.send).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: expectedAckType }),
    );
    expect(oldSession.send).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: expectedAckType }),
    );
    await host.dispose();
  });

  it("refuses synchronous and Commander reads while a persistent host result is dirty or blocked", async () => {
    const host = makePersistentPodHost({ kind: "CommanderDraft", podPolicy: "Casual" });
    const priv = host as unknown as {
      adapter: Record<string, ReturnType<typeof vi.fn>>;
      draftStarted: boolean;
      guestSessions: Map<number, unknown>;
      seatTokens: Map<number, string>;
      seatNames: Map<number, string>;
      perSeatWorkspaceSnapshots: Map<number, unknown>;
      handleGuestMessage: (seat: number, msg: unknown, session: unknown) => Promise<void>;
    };
    priv.draftStarted = true;
    const workspace = {
      schemaVersion: 1,
      placements: { c1: { zone: "deck", row: 0, column: 0, order: 0 } },
      virtualBasics: [],
    };
    priv.perSeatWorkspaceSnapshots.set(0, workspace);
    const commanderView = simpleDraftingView({
      status: "Complete",
      kind: "CommanderDraft",
      seats: [
        { seat_index: 0, display_name: "Host", is_bot: false, connected: true, has_submitted_deck: true, pick_status: "NotDrafting", active_pack_count: 0, drafted_card_count: 60, face_up_draft_cards: [] },
        { seat_index: 1, display_name: "Bot", is_bot: true, connected: true, has_submitted_deck: true, pick_status: "NotDrafting", active_pack_count: 0, drafted_card_count: 60, face_up_draft_cards: [] },
      ],
    });
    const sessionJson = JSON.stringify({
      pools: [[{ name: "Island" }], [{ name: "Forest" }]],
      submitted_decks: {
        0: { seat: 0, main_deck: ["Island"], commanders: ["Sol Ring"] },
        1: { seat: 1, main_deck: ["Forest"], commanders: ["Sol Ring"] },
      },
    });
    priv.adapter = {
      submitPickForSeat: vi.fn(async () => simpleDraftingView()),
      getViewForSeat: vi.fn(async () => simpleDraftingView()),
      allPicksSubmitted: vi.fn(async () => false),
      exportSession: vi.fn(async () => sessionJson),
      getBotDeck: vi.fn(async () => ({ main_deck: ["Forest"], lands: {}, commander: ["Sol Ring"] })),
      boosterPackPoolForGame: vi.fn(async () => ["TST"]),
      setSeatConnected: vi.fn()
        .mockResolvedValueOnce(simpleDraftingView())
        .mockRejectedValueOnce(new Error("engine rollback failed")),
    };

    // Dirty state with storage rejecting: all 5 sync getters + Commander reads & launches refuse.
    saveDraftHostSession.mockRejectedValue(new Error("disk offline"));
    await expect(host.submitHostPick(["c1"])).rejects.toThrow("disk offline");

    expect(() => host.isFull).toThrow("awaiting durability");
    expect(() => host.isStarted).toThrow("awaiting durability");
    expect(() => host.isPaused).toThrow("awaiting durability");
    expect(() => host.activeTimerContext).toThrow("awaiting durability");
    expect(() => host.getHostWorkspaceState()).toThrow("awaiting durability");
    await expect(host.commanderSeatDecks(commanderView, 0)).rejects.toThrow("disk offline");
    await expect(host.podCommanderDeckPayload(commanderView, 0)).rejects.toThrow("disk offline");
    await expect(host.boosterPackPoolForGame()).rejects.toThrow("disk offline");
    const dummyDecks = {
      hostDeck: { main_deck: ["Island"], sideboard: [], commander: ["Sol Ring"] },
      liveSeatDecks: [{ seat: 0, deck: { main_deck: ["Island"], sideboard: [], commander: ["Sol Ring"] } }],
      engineSeatDecks: [],
    };
    await expect(
      host.sendCommanderLaunches(
        commanderView, "g1", "ABCDE", dummyDecks, vi.fn(async () => {}), new AbortController().signal,
      ),
    ).rejects.toThrow("awaiting durability");

    // Reach-guard once flushed clean: all getters, defensive clone, and Commander methods succeed.
    saveDraftHostSession.mockResolvedValue(undefined);
    await host.getHostView();
    expect(host.isStarted).toBe(true);
    expect(host.isPaused).toBe(false);
    expect(host.isFull).toBe(false);
    expect(host.activeTimerContext).toBeNull();
    const cloned = host.getHostWorkspaceState() as { placements: Record<string, unknown> };
    cloned.placements.c1 = { zone: "sideboard", row: 9, column: 9, order: 9 };
    expect((host.getHostWorkspaceState() as { placements: Record<string, { zone: string }> }).placements.c1.zone)
      .toBe("deck");
    const decks = await host.commanderSeatDecks(commanderView, 0);
    expect(decks.hostDeck.main_deck).toEqual(["Island"]);
    const payload = await host.podCommanderDeckPayload(commanderView, 0);
    expect(payload.booster_pack_pool).toEqual(["TST"]);
    await expect(host.boosterPackPoolForGame()).resolves.toEqual(["TST"]);
    await expect(
      host.sendCommanderLaunches(
        commanderView, "g1", "ABCDE", decks, vi.fn(async () => {}), new AbortController().signal,
      ),
    ).resolves.toBeUndefined();

    // Blocked state refuses all synchronous getters and Commander methods.
    const guestSession = { onDisconnect: vi.fn(() => vi.fn()), send: vi.fn(async () => {}), close: vi.fn() };
    priv.guestSessions.set(1, guestSession);
    priv.seatTokens.set(1, "tok-1");
    priv.seatNames.set(1, "Guest");
    saveDraftHostSession.mockRejectedValueOnce(new Error("leave write failed"));
    await expect(priv.handleGuestMessage(1, {
      type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "tok-1",
    }, guestSession)).rejects.toThrow("leave write failed");

    expect(() => host.isStarted).toThrow("Leave engine compensation failed");
    expect(() => host.getHostWorkspaceState()).toThrow("Leave engine compensation failed");
    await expect(host.commanderSeatDecks(commanderView, 0)).rejects.toThrow("Leave engine compensation failed");
    await expect(
      host.sendCommanderLaunches(
        commanderView, "g1", "ABCDE", decks, vi.fn(async () => {}), new AbortController().signal,
      ),
    ).rejects.toThrow("Leave engine compensation failed");
    await host.dispose();
  });

  it("persists a disconnect that arrived during a sustained storage outage once the prior pick flushes", async () => {
    vi.useFakeTimers();
    try {
      const host = makePersistentPodHost({ podSize: 2, podPolicy: "Competitive", gracePeriodMs: 60_000 });
      const priv = host as unknown as {
        adapter: Record<string, ReturnType<typeof vi.fn>>;
        draftStarted: boolean;
        guestSessions: Map<number, { send: ReturnType<typeof vi.fn> }>;
        seatTokens: Map<number, string>;
        seatNames: Map<number, string>;
        disconnectedSeats: Map<number, { deadlineAt: number; timer: ReturnType<typeof setTimeout> | null }>;
        handleGuestDisconnect: (seat: number) => void;
        mutationQueue: Promise<void>;
      };
      priv.draftStarted = true;
      const guestSession = { send: vi.fn(async () => {}) };
      priv.guestSessions.set(1, guestSession);
      priv.seatTokens.set(1, "guest-token");
      priv.seatNames.set(1, "Guest");
      const events: string[] = [];
      host.onEvent((event) => { events.push(event.type); });
      priv.adapter = {
        submitPickForSeat: vi.fn(async () => simpleDraftingView()),
        setSeatConnected: vi.fn(async () => simpleDraftingView()),
        getViewForSeat: vi.fn(async () => simpleDraftingView()),
        allPicksSubmitted: vi.fn(async () => false),
        exportSession: vi.fn(async () => '{"state":"ok"}'),
      };

      // Sustained storage outage while pick fails and seat 1 disconnects.
      saveDraftHostSession.mockRejectedValue(new Error("storage outage"));
      await expect(host.submitHostPick(["c1"])).rejects.toThrow("storage outage");

      const t0 = Date.now();
      priv.handleGuestDisconnect(1);
      expect(priv.disconnectedSeats.get(1)).toEqual({ deadlineAt: t0 + 60_000, timer: null });
      expect(priv.adapter.setSeatConnected).not.toHaveBeenCalled();

      // Advancing 10 s while dirty neither fires grace nor drops the disconnect.
      await vi.advanceTimersByTimeAsync(10_000);
      expect(priv.adapter.setSeatConnected).not.toHaveBeenCalled();
      expect(events).not.toContain("seatDisconnected");

      // Storage recovers: getHostView() flushes the pick AND drains the pending disconnect.
      saveDraftHostSession.mockResolvedValue(undefined);
      await host.getHostView();

      expect(priv.adapter.setSeatConnected).toHaveBeenCalledExactlyOnceWith(1, false);
      expect(host.isPaused).toBe(true);
      expect(events).toContain("seatDisconnected");
      expect(events).toContain("draftPaused");
      expect(priv.disconnectedSeats.get(1)?.deadlineAt).toBe(t0 + 60_000);
      expect(priv.disconnectedSeats.get(1)?.timer).not.toBeNull();
      const lastSaved = saveDraftHostSession.mock.calls[saveDraftHostSession.mock.calls.length - 1]?.[1] as {
        reconnectDeadlines?: Record<number, number>;
      };
      expect(lastSaved.reconnectDeadlines?.[1]).toBe(t0 + 60_000);

      // Lobby disconnect guard (!draftStarted) commits without calling setSeatConnected.
      const lobbyHost = makePersistentPodHost({ persistenceId: "lobby-disconnect-pod", podSize: 2 });
      const lobbyPriv = lobbyHost as unknown as typeof priv;
      lobbyPriv.adapter = {
        draftProcedure: vi.fn(async () => draftProcedureFixture({ pod_size: 2, human_seats: 2 })),
      draftLobbyMetadata: vi.fn(async () => draftLobbyMetadataFixture()),
        setSeatConnected: vi.fn(async () => simpleDraftingView()),
      };
      await lobbyHost.initialize();
      lobbyPriv.guestSessions.set(1, { send: vi.fn(async () => {}) });
      lobbyPriv.seatTokens.set(1, "lobby-token");
      lobbyPriv.seatNames.set(1, "LobbyGuest");
      const lobbyEvents: string[] = [];
      lobbyHost.onEvent((event) => { lobbyEvents.push(event.type); });
      lobbyPriv.handleGuestDisconnect(1);
      await lobbyPriv.mutationQueue;
      expect(lobbyPriv.adapter.setSeatConnected).not.toHaveBeenCalled();
      expect(lobbyEvents).toContain("seatDisconnected");

      await host.dispose();
      await lobbyHost.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it("resets pending disconnect inFlight when a queued disconnect fails behind an active multi-persist mutation", async () => {
    vi.useFakeTimers();
    try {
      const host = makePersistentPodHost({ podSize: 3, podPolicy: "Competitive", gracePeriodMs: 60_000 });
      const priv = host as unknown as {
        adapter: Record<string, ReturnType<typeof vi.fn>>;
        draftStarted: boolean;
        guestSessions: Map<number, { send: ReturnType<typeof vi.fn> }>;
        seatTokens: Map<number, string>;
        seatNames: Map<number, string>;
        handleGuestDisconnect: (seat: number) => void;
        mutationQueue: Promise<void>;
      };
      priv.draftStarted = true;
      priv.guestSessions.set(1, { send: vi.fn(async () => {}) });
      priv.seatTokens.set(1, "guest-1");
      priv.seatNames.set(1, "Guest 1");
      const events: string[] = [];
      host.onEvent((event) => { events.push(event.type); });

      const multiView = (seat: number): DraftPlayerView => simpleDraftingView({
        seats: [
          { seat_index: 0, display_name: "Host", is_bot: false, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
          { seat_index: 1, display_name: "Guest 1", is_bot: false, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
          { seat_index: 2, display_name: "Bot 2", is_bot: true, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
        ],
        current_pack: [{ instance_id: `card-${seat}`, name: "Opt" }],
      });
      priv.adapter = {
        getViewForSeat: vi.fn(async (seat: number) => multiView(seat)),
        submitPickForSeat: vi.fn(async (seat: number) => multiView(seat)),
        setSeatConnected: vi.fn(async () => multiView(0)),
        allPicksSubmitted: vi.fn(async () => false),
        exportSession: vi.fn(async () => '{"multi":"ok"}'),
      };

      let markSave1!: () => void;
      const save1Entered = new Promise<void>((resolve) => { markSave1 = resolve; });
      let releaseSave1!: () => void;
      saveDraftHostSession
        .mockImplementationOnce(() => new Promise<void>((resolve) => {
          markSave1();
          releaseSave1 = resolve;
        }))
        .mockRejectedValue(new Error("outage on save 2"));

      const picking = host.submitHostPick(["card-0"]);
      await save1Entered;

      // Seat 1 disconnects while save 1 is in flight.
      priv.handleGuestDisconnect(1);
      // Releasing save 1 drains publishDisconnectedSeat onto mutationQueue,
      // then bot 2's save fails so the queued disconnect rejects in pre-flush
      // before running its operation().
      releaseSave1();
      await expect(picking).rejects.toThrow("outage on save 2");
      await priv.mutationQueue;
      expect(priv.adapter.setSeatConnected).not.toHaveBeenCalled();

      // Once storage recovers, entry.inFlight was reset so getHostView() commits
      // both bot 2's pick and seat 1's disconnect cleanly.
      saveDraftHostSession.mockResolvedValue(undefined);
      await host.getHostView();

      expect(priv.adapter.setSeatConnected).toHaveBeenCalledExactlyOnceWith(1, false);
      expect(host.isPaused).toBe(true);
      expect(events).toContain("seatDisconnected");
      expect(events).toContain("draftPaused");
      const lastSaved = saveDraftHostSession.mock.calls[saveDraftHostSession.mock.calls.length - 1]?.[1] as {
        reconnectDeadlines?: Record<number, number>;
      };
      expect(lastSaved.reconnectDeadlines?.[1]).toBeTypeOf("number");
      await host.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it("expires a dirty disconnect at its original deadline after the failed pick save recovers", async () => {
    vi.useFakeTimers();
    try {
      const host = makePersistentPodHost({ podSize: 2, podPolicy: "Competitive", gracePeriodMs: 60_000 });
      const priv = host as unknown as {
        adapter: Record<string, ReturnType<typeof vi.fn>>;
        draftStarted: boolean;
        guestSessions: Map<number, { send: ReturnType<typeof vi.fn> }>;
        seatTokens: Map<number, string>;
        seatNames: Map<number, string>;
        disconnectedSeats: Map<number, { deadlineAt: number; timer: ReturnType<typeof setTimeout> | null }>;
        expiredDisconnectedSeats: Set<number>;
        handleGuestDisconnect: (seat: number) => void;
        handleReconnect: (session: unknown, token: string) => Promise<void>;
        mutationQueue: Promise<void>;
      };
      priv.draftStarted = true;
      priv.guestSessions.set(1, { send: vi.fn(async () => {}) });
      priv.seatTokens.set(1, "guest-token");
      priv.seatNames.set(1, "Guest");
      priv.adapter = {
        submitPickForSeat: vi.fn(async () => simpleDraftingView()),
        setSeatConnected: vi.fn(async () => simpleDraftingView()),
        getViewForSeat: vi.fn(async () => simpleDraftingView()),
        allPicksSubmitted: vi.fn(async () => false),
        exportSession: vi.fn(async () => '{"expired":"ok"}'),
      };

      saveDraftHostSession.mockRejectedValue(new Error("IDB down"));
      await expect(host.submitHostPick(["c1"])).rejects.toThrow("IDB down");

      priv.handleGuestDisconnect(1);
      await vi.advanceTimersByTimeAsync(60_001);
      // Grace must NOT have fired while the prior pick result was still dirty.
      expect(priv.expiredDisconnectedSeats.has(1)).toBe(false);
      expect(priv.disconnectedSeats.get(1)?.timer).toBeNull();

      // Storage recovers: handleReconnect flushes and MUST reject with NoReconnectWindow.
      saveDraftHostSession.mockResolvedValue(undefined);
      const reconnectSession = {
        onDisconnect: vi.fn(() => vi.fn()),
        onMessage: vi.fn(() => vi.fn()),
        send: vi.fn(async () => {}),
        close: vi.fn(),
      };
      await priv.handleReconnect(reconnectSession, "guest-token");
      expect(reconnectSession.send).toHaveBeenCalledWith(expect.objectContaining({
        type: "draft_reconnect_rejected",
        kind: "NoReconnectWindow",
      }));
      expect(priv.adapter.setSeatConnected).not.toHaveBeenCalledWith(1, true);

      // Armed 0 ms timer expires immediately and moves seat 1 to expiredDisconnectedSeats.
      await vi.advanceTimersByTimeAsync(0);
      await priv.mutationQueue;
      expect(priv.expiredDisconnectedSeats.has(1)).toBe(true);
      await host.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it("ignores an old grace callback after the same seat gets a new grace record", async () => {
    const callbacks: Array<() => void> = [];
    const setTimeoutSpy = vi.spyOn(globalThis, "setTimeout").mockImplementation(((cb: () => void) => {
      callbacks.push(cb);
      return callbacks.length as unknown as ReturnType<typeof setTimeout>;
    }) as typeof setTimeout);
    const clearTimeoutSpy = vi.spyOn(globalThis, "clearTimeout").mockImplementation(() => {});
    try {
      const host = makePersistentPodHost({ podSize: 2, podPolicy: "Competitive" });
      const priv = host as unknown as {
        scheduleReconnectGrace: (seat: number, deadlineAt: number) => void;
        expireReconnectGrace: ReturnType<typeof vi.fn>;
        mutationQueue: Promise<void>;
      };
      priv.expireReconnectGrace = vi.fn(async () => {});

      priv.scheduleReconnectGrace(1, Date.now() + 10_000);
      priv.scheduleReconnectGrace(1, Date.now() + 20_000);
      expect(callbacks).toHaveLength(2);

      // Stale first callback must be ignored because the grace object was replaced.
      callbacks[0]();
      await priv.mutationQueue;
      expect(priv.expireReconnectGrace).not.toHaveBeenCalled();

      // Current second callback expires seat 1 cleanly.
      callbacks[1]();
      await priv.mutationQueue;
      expect(priv.expireReconnectGrace).toHaveBeenCalledExactlyOnceWith(1);
      await host.dispose();
    } finally {
      setTimeoutSpy.mockRestore();
      clearTimeoutSpy.mockRestore();
    }
  });

  it("recovers sideboard and play-draw authorization save failures without minting duplicate commands", async () => {
    vi.useFakeTimers();
    try {
      // (a) Sideboard authorization save failure recovery.
      const host = makePersistentPodHost({ kind: "Traditional", podSize: 2, podPolicy: "Competitive" });
      const priv = host as unknown as {
        adapter: Record<string, ReturnType<typeof vi.fn>>;
        draftStarted: boolean;
        bo3State: Map<string, unknown>;
        launchDigests: Map<string, Map<number, string>>;
        matchLaunches: Map<string, Map<number, unknown>>;
        matchDecks: Map<string, Map<number, { main_deck: string[]; sideboard: string[]; commander: string[] }>>;
        guestSessions: Map<number, { send: ReturnType<typeof vi.fn>; close: ReturnType<typeof vi.fn> }>;
        intergameCommands: { snapshot: () => DraftIntergameCommand[] };
        startSideboardTimer: (matchId: string, durationOverride?: number) => void;
        startPlayDrawTimer: (matchId: string, durationOverride?: number) => void;
        mutationQueue: Promise<void>;
        timerContext: string | null;
      };
      priv.draftStarted = true;
      priv.adapter = {
        getViewForSeat: vi.fn(async () => simpleDraftingView({ status: "MatchInProgress" })),
        exportSession: vi.fn(async () => '{"bo3":"state"}'),
      };
      const seat1Sent: DraftP2PMessage[] = [];
      const hostEvents: DraftHostEvent[] = [];
      host.onEvent((event) => { hostEvents.push(event); });
      priv.guestSessions.set(1, {
        send: vi.fn((msg: DraftP2PMessage) => { seat1Sent.push(msg); }),
        close: vi.fn(),
      });

      const launch0 = { matchId: "bo3-1", seat: 0 };
      const launch1 = { matchId: "bo3-1", seat: 1 };
      const digest0 = draftIntergameDigest(launch0);
      const digest1 = draftIntergameDigest(launch1);
      priv.bo3State.set("bo3-1", {
        seatA: 0, seatB: 1, submittedA: false, submittedB: false,
        loserSeat: 1, gameNumber: 2, score: { p0_wins: 1, p1_wins: 0, draws: 0 },
        decks: [
          { seat: 0, main: [], sideboard: [] },
          { seat: 1, main: [], sideboard: [] },
        ],
      });
      priv.launchDigests.set("bo3-1", new Map([[0, digest0], [1, digest1]]));
      priv.matchLaunches.set("bo3-1", new Map([[0, launch0], [1, launch1]]));
      priv.matchDecks.set("bo3-1", new Map([
        [0, { main_deck: [], sideboard: [], commander: [] }],
        [1, { main_deck: [], sideboard: [], commander: [] }],
      ]));

      const sideboardCmd = (seat: number, launch: unknown, digest: string): DraftIntergameCommand => ({
        commandId: `sb-${seat}`,
        matchId: "bo3-1",
        gameNumber: 2,
        seat,
        payload: { type: "SubmitSideboard", main: [], sideboard: [] },
        launchPayload: launch,
        launchDigest: digest,
        payloadDigest: draftIntergameDigest({ type: "SubmitSideboard", main: [], sideboard: [] }),
        status: "Pending",
      });

      priv.startSideboardTimer("bo3-1", 1_000);
      // Save 1 (hold seat 0) succeeds, save 2 (hold seat 1) succeeds, save 3 (authorize sb-0) FAILS!
      saveDraftHostSession
        .mockResolvedValueOnce(undefined)
        .mockResolvedValueOnce(undefined)
        .mockRejectedValueOnce(new Error("sideboard auth save failed"))
        .mockResolvedValue(undefined);

      host.submitAuthorized(0, sideboardCmd(0, launch0, digest0));
      host.submitAuthorized(1, sideboardCmd(1, launch1, digest1));
      await priv.mutationQueue;

      // Timer stayed armed, neither command delivered yet, bo3BothSideboardsSubmitted not emitted.
      expect(priv.timerContext).toBe("sideboard");
      expect(hostEvents.filter((e) => e.type === "bo3AuthorizedCommand")).toHaveLength(0);
      expect(seat1Sent.filter((m) => m.type === "draft_bo3_intergame_authorized")).toHaveLength(0);
      expect(hostEvents.filter((e) => e.type === "bo3BothSideboardsSubmitted")).toHaveLength(0);

      // Flush captured sb-0 snapshot, then let sideboard timer tick recover both without duplicate IDs.
      await host.getHostView();
      await vi.advanceTimersByTimeAsync(1_000);
      await priv.mutationQueue;

      const sbCommands = priv.intergameCommands.snapshot().filter((c) => c.payload.type === "SubmitSideboard");
      expect(sbCommands.map((c) => c.commandId)).toEqual(["sb-0", "sb-1"]);
      expect(hostEvents.filter((e) => e.type === "bo3AuthorizedCommand")).toHaveLength(1);
      expect(seat1Sent.filter((m) => m.type === "draft_bo3_intergame_authorized")).toHaveLength(1);
      expect(hostEvents.filter((e) => e.type === "bo3BothSideboardsSubmitted")).toHaveLength(1);
      expect(host.activeTimerContext).toBeNull();

      // (b) Play-draw authorization save failure recovery.
      seat1Sent.length = 0;
      priv.startPlayDrawTimer("bo3-1", 1_000);
      // Save 1 (authorize default ChoosePlayDraw) FAILS!
      saveDraftHostSession
        .mockRejectedValueOnce(new Error("playdraw auth save failed"))
        .mockResolvedValue(undefined);

      await vi.advanceTimersByTimeAsync(1_000);
      await priv.mutationQueue;

      const playDrawAfterFail = priv.intergameCommands.snapshot().filter((c) => c.payload.type === "ChoosePlayDraw");
      expect(playDrawAfterFail).toHaveLength(1);
      const originalPlayDrawId = playDrawAfterFail[0]!.commandId;
      expect(priv.timerContext).toBe("playdraw");
      expect(seat1Sent.filter((m) => m.type === "draft_bo3_intergame_authorized")).toHaveLength(0);

      await host.getHostView();
      await vi.advanceTimersByTimeAsync(1_000);
      await priv.mutationQueue;

      const playDrawAfterRecover = priv.intergameCommands.snapshot().filter((c) => c.payload.type === "ChoosePlayDraw");
      expect(playDrawAfterRecover).toHaveLength(1);
      expect(playDrawAfterRecover[0]!.commandId).toBe(originalPlayDrawId);
      expect(seat1Sent.filter((m) => m.type === "draft_bo3_intergame_authorized")).toHaveLength(1);
      expect(host.activeTimerContext).toBeNull();
      await host.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it("flushes a pending owned pick cleanly after quiesceInstallation, failed captureInstallation, and resumeInstallation", async () => {
    const host = makePersistentPodHost({ podPolicy: "Casual" });
    const priv = host as unknown as {
      boundAdapter: Record<string, ReturnType<typeof vi.fn>>;
      draftStarted: boolean;
      installedViaTransaction: boolean;
    };
    const submitPickForSeat = vi.fn(async () => simpleDraftingView({ pick_number: 2 }));
    const exportSession = vi.fn(async () => '{"owned":"resumed-pick"}');
    const rebind = vi.fn();
    Object.assign(priv.boundAdapter, {
      submitPickForSeat,
      getViewForSeat: vi.fn(async () => simpleDraftingView({ pick_number: 2 })),
      allPicksSubmitted: vi.fn(async () => false),
      exportSession,
      rebind,
    });
    priv.draftStarted = true;
    priv.installedViaTransaction = true;

    const owner = { persistenceId: "pending-result-pod" } as unknown as DraftHostSessionOwner;
    const otherOwner = { persistenceId: "pending-result-pod" } as unknown as DraftHostSessionOwner;
    const engineOwner = { id: "engine-owner-1" } as unknown as DraftEngineSessionOwner;
    const lease = {
      currentOwner: () => engineOwner,
    } as unknown as DraftEngineOperationLease;
    host.activateInstallation(owner);

    saveOwnedDraftHostSession
      .mockRejectedValueOnce(new Error("IDB down"))
      .mockRejectedValueOnce(new Error("IDB still down"))
      .mockResolvedValueOnce(undefined);

    await expect(host.submitHostPick(["c1"])).rejects.toThrow("IDB down");
    expect(saveOwnedDraftHostSession).toHaveBeenCalledOnce();
    const firstSnapshot = saveOwnedDraftHostSession.mock.calls[0]?.[1];

    await host.quiesceInstallation();
    await expect(host.captureInstallation(lease)).rejects.toThrow("IDB still down");
    expect(saveOwnedDraftHostSession).toHaveBeenCalledTimes(2);
    expect(saveOwnedDraftHostSession).toHaveBeenNthCalledWith(2, owner, firstSnapshot);

    host.resumeInstallation(host.installedStorageOwner, lease.currentOwner());
    expect(host.installedStorageOwner).toBe(owner);
    expect(rebind).toHaveBeenCalledWith(engineOwner);

    const view = await host.getHostView();
    expect(view.pick_number).toBe(2);
    expect(saveOwnedDraftHostSession).toHaveBeenCalledTimes(3);
    expect(saveOwnedDraftHostSession).toHaveBeenNthCalledWith(3, owner, firstSnapshot);
    expect(exportSession).toHaveBeenCalledOnce();
    expect(submitPickForSeat).toHaveBeenCalledOnce();
    expect(host.isStarted).toBe(true);

    // Negative control: resuming with a distinct storage owner must still reject stale pending state.
    saveOwnedDraftHostSession.mockRejectedValueOnce(new Error("IDB down again"));
    await expect(host.submitHostPick(["c2"])).rejects.toThrow("IDB down again");
    await host.quiesceInstallation();
    host.resumeInstallation(otherOwner, lease.currentOwner());
    await expect(host.getHostView()).rejects.toThrow("Stale draft host installation");

    await host.dispose();
  });

  it("expires an already-armed reconnect deadline that fires during a healthy in-flight save", async () => {
    vi.useFakeTimers();
    try {
      const host = makePersistentPodHost({ podSize: 2, podPolicy: "Competitive", gracePeriodMs: 60_000 });
      const priv = host as unknown as {
        adapter: Record<string, ReturnType<typeof vi.fn>>;
        draftStarted: boolean;
        guestSessions: Map<number, { send: ReturnType<typeof vi.fn> }>;
        seatTokens: Map<number, string>;
        seatNames: Map<number, string>;
        disconnectedSeats: Map<number, { deadlineAt: number; timer: ReturnType<typeof setTimeout> | null }>;
        expiredDisconnectedSeats: Set<number>;
        handleGuestDisconnect: (seat: number) => void;
        mutationQueue: Promise<void>;
      };
      priv.draftStarted = true;
      priv.guestSessions.set(1, { send: vi.fn(async () => {}) });
      priv.seatTokens.set(1, "guest-token");
      priv.seatNames.set(1, "Guest");
      priv.adapter = {
        setSeatConnected: vi.fn(async () => simpleDraftingView()),
        getViewForSeat: vi.fn(async () => simpleDraftingView()),
        exportSession: vi.fn(async () => '{"inflight":"ok"}'),
      };
      const events: DraftHostEvent[] = [];
      host.onEvent((event) => events.push(event));

      saveDraftHostSession.mockResolvedValue(undefined);
      priv.handleGuestDisconnect(1);
      await priv.mutationQueue;
      expect(priv.disconnectedSeats.get(1)?.timer).not.toBeNull();
      expect(priv.expiredDisconnectedSeats.has(1)).toBe(false);

      await vi.advanceTimersByTimeAsync(50_000);

      let finishWorkspaceSave!: () => void;
      saveDraftHostSession.mockImplementationOnce(
        () => new Promise<void>((resolve) => { finishWorkspaceSave = resolve; }),
      );
      const workspaceSave = host.updateHostWorkspace({
        schemaVersion: 1,
        placements: {},
        virtualBasics: [],
      });
      await vi.waitFor(() => expect(saveDraftHostSession).toHaveBeenCalledTimes(2));

      // Reconnect grace timeout fires while the healthy workspace save is in flight.
      await vi.advanceTimersByTimeAsync(10_000);
      expect(priv.expiredDisconnectedSeats.has(1)).toBe(false);

      finishWorkspaceSave();
      await workspaceSave;

      await vi.advanceTimersByTimeAsync(0);
      await priv.mutationQueue;
      expect(priv.expiredDisconnectedSeats.has(1)).toBe(true);
      expect(events).toContainEqual({
        type: "seatKicked",
        seatIndex: 1,
        reason: DraftPauseReason.DisconnectGraceExpired,
      });
      await host.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it("re-arms a suspended pick timer once a resumed dirty installation flushes clean", async () => {
    vi.useFakeTimers();
    try {
      const reducedSeats: number[] = [];
      const host = makePersistentPodHost({ podSize: 2, podPolicy: "Competitive" });
      const priv = host as unknown as {
        boundAdapter: Record<string, ReturnType<typeof vi.fn>>;
        draftStarted: boolean;
        timerContext: string | null;
        timerInterval: ReturnType<typeof setInterval> | null;
        startPickTimer: (pickNumber?: number, durationOverride?: number) => void;
        mutationQueue: Promise<void>;
      };
      const engineOwner = { id: "engine-owner-timer" } as unknown as DraftEngineSessionOwner;
      const lease = {
        currentOwner: () => engineOwner,
      } as unknown as DraftEngineOperationLease;
      const submitPickForSeat = vi.fn(async (seat: number) => {
        reducedSeats.push(seat);
        return simpleDraftingView({
          pick_number: 1,
          seats: [
            { seat_index: 0, display_name: "Host", is_bot: false, connected: true, has_submitted_deck: false, pick_status: reducedSeats.includes(0) ? "Submitted" : "Pending", active_pack_count: 1, drafted_card_count: reducedSeats.includes(0) ? 1 : 0, face_up_draft_cards: [] },
            { seat_index: 1, display_name: "Guest", is_bot: false, connected: true, has_submitted_deck: false, pick_status: reducedSeats.includes(1) ? "Submitted" : "Pending", active_pack_count: 1, drafted_card_count: reducedSeats.includes(1) ? 1 : 0, face_up_draft_cards: [] },
          ],
        });
      });
      Object.assign(priv.boundAdapter, {
        submitPickForSeat,
        getViewForSeat: vi.fn(async () => simpleDraftingView({
          pick_number: 1,
          seats: [
            { seat_index: 0, display_name: "Host", is_bot: false, connected: true, has_submitted_deck: false, pick_status: reducedSeats.includes(0) ? "Submitted" : "Pending", active_pack_count: 1, drafted_card_count: reducedSeats.includes(0) ? 1 : 0, face_up_draft_cards: [] },
            { seat_index: 1, display_name: "Guest", is_bot: false, connected: true, has_submitted_deck: false, pick_status: reducedSeats.includes(1) ? "Submitted" : "Pending", active_pack_count: 1, drafted_card_count: reducedSeats.includes(1) ? 1 : 0, face_up_draft_cards: [] },
          ],
        })),
        allPicksSubmitted: vi.fn(async () => false),
        exportSession: vi.fn(async () => '{"timer":"resumed"}'),
        rebind: vi.fn(),
      });
      priv.draftStarted = true;
      Reflect.set(priv, "lobbyMetadata", draftLobbyMetadataFixture({ pick_clock: "Timed" }));
      const events: DraftHostEvent[] = [];
      host.onEvent((event) => events.push(event));

      priv.startPickTimer(1, 5_000);
      expect(priv.timerContext).toBe("pick");
      expect(priv.timerInterval).not.toBeNull();

      saveDraftHostSession
        .mockRejectedValueOnce(new Error("IDB down"))
        .mockRejectedValueOnce(new Error("IDB still down"))
        .mockResolvedValue(undefined);

      await expect(host.submitHostPick(["c1"])).rejects.toThrow("IDB down");
      await host.quiesceInstallation();
      expect(priv.timerInterval).toBeNull();
      expect(priv.timerContext).toBe("pick");

      await expect(host.captureInstallation(lease)).rejects.toThrow("IDB still down");
      host.resumeInstallation(host.installedStorageOwner, lease.currentOwner());
      // Still dirty: timer must remain suspended until the pending pick commits.
      expect(priv.timerInterval).toBeNull();
      expect(priv.timerContext).toBe("pick");

      await host.getHostView();
      expect(priv.timerContext).toBe("pick");
      expect(priv.timerInterval).not.toBeNull();

      await vi.advanceTimersByTimeAsync(6_000);
      await priv.mutationQueue;
      expect(events).toContainEqual(expect.objectContaining({ type: "timerTick" }));
      expect(events).toContainEqual({ type: "timerExpired" });
      expect(reducedSeats).toEqual([0, 1]);
      expect(priv.timerInterval).toBeNull();
      await host.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  describe("durability retry and the pick-step comparison", () => {
    type RetryHost = {
      adapter: Record<string, ReturnType<typeof vi.fn>>;
      draftStarted: boolean;
      activePodSize: number;
      startPickTimer: (pickNumber?: number, durationOverride?: number) => void;
      mutationQueue: Promise<void>;
      timerContext: string | null;
      picksThisRound: Set<number>;
      resultState: { kind: string };
      guestSessions: Map<number, { send: ReturnType<typeof vi.fn>; close?: ReturnType<typeof vi.fn> }>;
      cancelDurabilityRetry?: () => void;
    };
    type PersistenceModule = typeof import("../../services/draftPersistence");

    afterEach(() => {
      saveDraftHostSession.mockReset();
      saveDraftHostSession.mockResolvedValue(undefined);
      saveOwnedDraftHostSession.mockReset();
      saveOwnedDraftHostSession.mockResolvedValue(undefined);
      clearDraftHostSession.mockReset();
      clearDraftHostSession.mockResolvedValue(undefined);
      vi.useRealTimers();
    });

    async function realContext(): Promise<PersistenceModule> {
      vi.resetModules();
      return vi.importActual<PersistenceModule>("../../services/draftPersistence");
    }

    const WORKSPACE: DraftWorkspaceState = { schemaVersion: 1, placements: {}, virtualBasics: [] };

    function spyOnHost(host: object, method: string) {
      return vi.spyOn(host as Record<string, (...args: never[]) => unknown>, method);
    }

    /** A pod whose single human seat picks, the save of that pick failing. */
    async function failedPick(host: P2PDraftHost, view = simpleDraftingView({ pick_number: 2 })) {
      const priv = host as unknown as RetryHost;
      priv.draftStarted = true;
      priv.adapter = {
        submitPickForSeat: vi.fn(async () => view),
        getViewForSeat: vi.fn(async () => view),
        exportSession: vi.fn(async () => "{}"),
      };
      await expect(host.submitHostPick(["c1"])).rejects.toThrow();
      return priv;
    }

    /** Seat 0's key advances once `advanceAt` seats have been reduced. */
    function steppedPod(options: {
      podSize: number;
      advanceAt: number;
      terminal: boolean;
      reducedAlready?: number[];
    }) {
      const host = makePersistentPodHost({ podSize: options.podSize, podPolicy: "Competitive" });
      const priv = host as unknown as RetryHost;
      const reduced: number[] = [...(options.reducedAlready ?? [])];
      priv.draftStarted = true;
      Reflect.set(priv, "lobbyMetadata", draftLobbyMetadataFixture({ pick_clock: "Timed" }));
      priv.activePodSize = options.podSize;
      const sends: Record<number, string[]> = {};
      for (let seat = 1; seat < options.podSize; seat++) {
        sends[seat] = [];
        priv.guestSessions.set(seat, {
          send: vi.fn(async (message: { type: string }) => { sends[seat]?.push(message.type); }),
          close: vi.fn(),
        });
      }
      const advanced = () => reduced.length >= options.advanceAt;
      const allPicksSubmitted = vi.fn(async () => options.terminal && advanced());
      const submitPickForSeat = vi.fn(async (seat: number) => {
        reduced.push(seat);
        return simpleDraftingView();
      });
      priv.adapter = {
        getViewForSeat: vi.fn(async (seat: number) => simpleDraftingView({
          status: advanced() && options.terminal ? "Deckbuilding" : "Drafting",
          pick_number: advanced() ? 2 : 1,
          current_pack: advanced() && options.terminal
            ? null
            : (!advanced() && reduced.includes(seat) ? null : [{ instance_id: `c-${seat}`, name: "Opt" }]),
        })),
        submitPickForSeat,
        allPicksSubmitted,
        exportSession: vi.fn(async () => JSON.stringify({ reduced })),
      };
      return { host, priv, sends, submitPickForSeat, allPicksSubmitted, reduced };
    }

    it("heals a failed seat save of a nonterminal pass by itself and moves on to the next step", async () => {
      vi.useFakeTimers();
      const { host, priv, submitPickForSeat, allPicksSubmitted, reduced } = steppedPod({
        podSize: 2, advanceAt: 2, terminal: false,
      });
      const events: string[] = [];
      host.onEvent((event) => { events.push(event.type); });
      const startPickTimer = spyOnHost(host, "startPickTimer");
      saveDraftHostSession.mockRejectedValueOnce(new Error("seat 0 save failed")).mockResolvedValue(undefined);
      priv.startPickTimer(0, 1_000);
      startPickTimer.mockClear();

      await vi.advanceTimersByTimeAsync(1_000);
      await priv.mutationQueue;
      expect(reduced).toEqual([0]);
      expect(saveDraftHostSession).toHaveBeenCalledOnce();
      expect(saveDraftHostSession.mock.calls[0]?.[1]).toMatchObject({ draftSessionJson: '{"reduced":[0]}' });
      expect(events.filter((t) => t === "pickReceived")).toHaveLength(0);
      expect(events.filter((t) => t === "timerExpired")).toHaveLength(1);
      expect(priv.timerContext).toBe("pick");

      // No view read and no player action: the retry heals and the clock resumes seat 1.
      await vi.advanceTimersByTimeAsync(6_000);
      await priv.mutationQueue;
      expect(saveDraftHostSession.mock.calls.length).toBeGreaterThanOrEqual(2);
      expect(saveDraftHostSession.mock.calls[1]?.[1]).toMatchObject({ draftSessionJson: '{"reduced":[0]}' });
      expect(reduced).toEqual([0, 1]);
      expect([...priv.picksThisRound]).toEqual([]);
      expect(startPickTimer).toHaveBeenCalledTimes(1);
      expect(submitPickForSeat).toHaveBeenCalledTimes(2);
      expect(allPicksSubmitted).not.toHaveBeenCalled();
      expect(events.filter((t) => t === "roundComplete")).toHaveLength(0);
      await host.dispose();
    });

    it("finishes a timed round whose final seat's save failed once storage returns, with no view read", async () => {
      vi.useFakeTimers();
      const host = makePersistentPodHost({ podSize: 1, podPolicy: "Competitive" });
      const priv = host as unknown as RetryHost;
      const reduced: number[] = [];
      const events: string[] = [];
      host.onEvent((event) => { events.push(event.type); });
      priv.draftStarted = true;
      Reflect.set(priv, "lobbyMetadata", draftLobbyMetadataFixture({ pick_clock: "Timed" }));
      priv.adapter = {
        getViewForSeat: vi.fn(async () => simpleDraftingView({
          status: reduced.length >= 1 ? "Deckbuilding" : "Drafting",
          seats: [
            { seat_index: 0, display_name: "Host", is_bot: false, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: reduced.length, face_up_draft_cards: [] },
          ],
          current_pack: reduced.length >= 1 ? null : [{ instance_id: "c-0", name: "Opt" }],
        })),
        submitPickForSeat: vi.fn(async (seat: number) => {
          reduced.push(seat);
          return simpleDraftingView({ status: "Deckbuilding" });
        }),
        exportSession: vi.fn(async () => JSON.stringify({ reduced })),
      };
      saveDraftHostSession.mockRejectedValueOnce(new Error("final seat save failed")).mockResolvedValue(undefined);

      priv.startPickTimer(0, 1_000);
      await vi.advanceTimersByTimeAsync(1_000);
      await priv.mutationQueue;
      expect(reduced).toEqual([0]);
      expect(events.filter((t) => t === "roundComplete")).toHaveLength(0);
      expect(events.filter((t) => t === "draftComplete")).toHaveLength(0);
      expect(priv.timerContext).toBe("pick");

      await vi.advanceTimersByTimeAsync(6_000);
      await priv.mutationQueue;
      expect(reduced).toEqual([0]);
      expect(events.filter((t) => t === "roundComplete")).toHaveLength(1);
      expect(events.filter((t) => t === "draftComplete")).toHaveLength(1);
      expect(saveDraftHostSession).toHaveBeenCalledTimes(2);
      expect(host.activeTimerContext).toBeNull();
      await host.dispose();
    });

    it("finishes a round with no pick clock once its failed final pick save heals, exactly once", async () => {
      vi.useFakeTimers();
      const host = makePersistentPodHost({ podSize: 1, podPolicy: "Competitive" });
      const priv = host as unknown as RetryHost;
      const reduced: number[] = [];
      const events: string[] = [];
      host.onEvent((event) => { events.push(event.type); });
      priv.draftStarted = true;
      priv.adapter = {
        getViewForSeat: vi.fn(async () => simpleDraftingView({
          status: reduced.length >= 1 ? "Deckbuilding" : "Drafting",
          current_pack: reduced.length >= 1 ? null : [{ instance_id: "c-0", name: "Opt" }],
        })),
        submitPickForSeat: vi.fn(async (seat: number) => {
          reduced.push(seat);
          return simpleDraftingView({ status: "Deckbuilding" });
        }),
        exportSession: vi.fn(async () => JSON.stringify({ reduced })),
      };
      saveDraftHostSession.mockRejectedValueOnce(new Error("final pick save failed")).mockResolvedValue(undefined);

      expect(priv.timerContext).toBeNull();
      await expect(host.submitHostPick(["c-0"])).rejects.toThrow("final pick save failed");
      expect([...priv.picksThisRound]).toEqual([0]);
      expect(events.filter((t) => t === "roundComplete")).toHaveLength(0);

      await vi.advanceTimersByTimeAsync(10_000);
      await priv.mutationQueue;
      expect(saveDraftHostSession).toHaveBeenCalledTimes(2);
      expect(reduced).toEqual([0]);
      expect([...priv.picksThisRound]).toEqual([]);
      expect(events.filter((t) => t === "roundComplete")).toHaveLength(1);
      expect(events.filter((t) => t === "draftComplete")).toHaveLength(1);
      await host.dispose();
    });

    it("finishes nothing when a healed retry finds no pick pending", async () => {
      vi.useFakeTimers();
      const host = makePersistentPodHost({ podSize: 1, podPolicy: "Casual" });
      const priv = host as unknown as RetryHost;
      const events: string[] = [];
      host.onEvent((event) => { events.push(event.type); });
      priv.draftStarted = true;
      priv.adapter = {
        getViewForSeat: vi.fn(async () => simpleDraftingView()),
        exportSession: vi.fn(async () => "{}"),
      };
      const finish = spyOnHost(host, "finishPickRoundIfReady");
      saveDraftHostSession.mockRejectedValueOnce(new Error("busy")).mockResolvedValue(undefined);
      await expect(host.updateHostWorkspace(WORKSPACE)).rejects.toThrow("busy");
      expect(priv.resultState.kind).not.toBe("clean");
      await vi.advanceTimersByTimeAsync(2_000);
      await priv.mutationQueue;
      // Reach guard: the retry ran and healed.
      expect(saveDraftHostSession).toHaveBeenCalledTimes(2);
      expect(priv.resultState.kind).toBe("clean");
      expect(finish).not.toHaveBeenCalled();
      expect(events).not.toContain("roundComplete");
      await host.dispose();
    });

    it("keeps retrying through an outage far past the delay cap and restarts at the shortest delay after a heal", async () => {
      vi.useFakeTimers();
      const host = makePersistentPodHost({ podPolicy: "Casual" });
      saveDraftHostSession.mockRejectedValue(new Error("quota"));
      const priv = await failedPick(host);
      const attempts: number[] = [];
      saveDraftHostSession.mockClear();
      saveDraftHostSession.mockImplementation(async () => {
        attempts.push(Date.now());
        throw new Error("quota");
      });
      const start = Date.now();
      let mostTimers = 0;
      for (let second = 0; second < 1_200; second++) {
        await vi.advanceTimersByTimeAsync(1_000);
        mostTimers = Math.max(mostTimers, vi.getTimerCount());
      }
      expect(attempts.length).toBeGreaterThan(30);
      expect(attempts.slice(0, 4).map((at) => (at - start) / 1_000)).toEqual([1, 3, 7, 15]);
      expect(mostTimers).toBeLessThanOrEqual(1);

      saveDraftHostSession.mockImplementation(async () => {});
      await vi.advanceTimersByTimeAsync(31_000);
      expect(priv.resultState.kind).toBe("clean");

      // A second failure after the heal retries first at the shortest delay.
      saveDraftHostSession.mockClear();
      saveDraftHostSession.mockRejectedValueOnce(new Error("again")).mockResolvedValue(undefined);
      await expect(host.submitHostPick(["c2"])).rejects.toThrow("again");
      expect(saveDraftHostSession).toHaveBeenCalledTimes(1);
      await vi.advanceTimersByTimeAsync(1_000);
      expect(saveDraftHostSession).toHaveBeenCalledTimes(2);
      await host.dispose();
    });

    it("restarts the delay ramp when a view read heals before the retry fires", async () => {
      vi.useFakeTimers();
      const host = makePersistentPodHost({ podPolicy: "Casual" });
      saveDraftHostSession.mockRejectedValueOnce(new Error("one"));
      const priv = await failedPick(host);
      saveDraftHostSession.mockResolvedValue(undefined);
      await host.getHostView();
      expect(priv.resultState.kind).toBe("clean");
      await vi.advanceTimersByTimeAsync(1_500);

      saveDraftHostSession.mockClear();
      saveDraftHostSession.mockRejectedValueOnce(new Error("two")).mockResolvedValue(undefined);
      await expect(host.submitHostPick(["c2"])).rejects.toThrow("two");
      await vi.advanceTimersByTimeAsync(1_000);
      expect(saveDraftHostSession).toHaveBeenCalledTimes(2);
      await host.dispose();
    });

    for (const how of ["quiesce", "retire", "block", "dispose"] as const) {
      it(`cancels a live retry on ${how}`, async () => {
        vi.useFakeTimers();
        const host = makePersistentPodHost({ podPolicy: "Casual" });
        saveDraftHostSession.mockRejectedValue(new Error("busy"));
        await failedPick(host);
        // Reach guard: a retry is live before the event.
        expect(vi.getTimerCount()).toBeGreaterThan(0);
        saveDraftHostSession.mockClear();
        if (how === "quiesce") await host.quiesceInstallation();
        if (how === "retire") host.retireInstallation();
        if (how === "block") host.blockInstallation();
        if (how === "dispose") await host.dispose();
        expect(vi.getTimerCount()).toBe(0);
        await vi.advanceTimersByTimeAsync(120_000);
        expect(saveDraftHostSession).not.toHaveBeenCalled();
        if (how === "quiesce") {
          // Resuming re-arms the retry.
          saveDraftHostSession.mockResolvedValue(undefined);
          host.resumeInstallation(null, null);
          expect(vi.getTimerCount()).toBeGreaterThan(0);
          await vi.advanceTimersByTimeAsync(2_000);
          expect(saveDraftHostSession).toHaveBeenCalled();
          await host.dispose();
        }
      });
    }

    it("reads a lost owner race as blocked and stops saving", async () => {
      vi.useFakeTimers();
      const real = await realContext();
      const host = makePersistentPodHost({ podPolicy: "Casual" });
      saveDraftHostSession.mockRejectedValue(new real.DraftHostRecordConflictError());
      const priv = await failedPick(host);
      expect(priv.resultState.kind).toBe("blocked");
      saveDraftHostSession.mockClear();
      await vi.advanceTimersByTimeAsync(120_000);
      expect(saveDraftHostSession).not.toHaveBeenCalled();
      expect(vi.getTimerCount()).toBe(0);
      await host.dispose();
    });

    it("reads a write against an already blocked storage lane as blocked and stops saving", async () => {
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval", "Date"] });
      const stale = await realContext();
      const newer = await realContext();
      const id = "pending-result-pod";
      const record = (code: string) => ({
        persistenceId: id, roomCode: "ABCDE", kind: "Premier", podSize: 8, hostDisplayName: "Alice",
        tournamentFormat: "Swiss", podPolicy: "Competitive", seatTokens: { 0: "t" }, seatNames: { 0: "A" },
        kickedTokens: [], draftStarted: true, draftCode: code, draftSessionJson: "{}",
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      }) as never;
      const takeOwnership = async (context: PersistenceModule, code: string) => {
        const transfer = await context.prepareDraftHostSessionTransfer(context.reserveDraftHostSession(id), null);
        await transfer.save(record(code));
        await transfer.promote(() => {});
        return transfer.commit();
      };
      const staleOwner = await takeOwnership(stale, "first");
      await takeOwnership(newer, "newer");
      const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
      // The stale owner meets the lost race itself, which blocks its storage lane.
      const first = await stale.saveOwnedDraftHostSession(staleOwner, record("stale")).then(() => "saved", (e: unknown) => e);
      warn.mockRestore();
      expect(first).toBeInstanceOf(stale.DraftHostRecordConflictError);

      const host = makePersistentPodHost({ podPolicy: "Casual" });
      saveDraftHostSession.mockImplementation((_id, snapshot) => stale.saveOwnedDraftHostSession(staleOwner, snapshot as never));
      const priv = await failedPick(host);
      expect(priv.resultState.kind).toBe("blocked");
      const afterFirstFailure = saveDraftHostSession.mock.calls.length;
      await vi.advanceTimersByTimeAsync(120_000);
      expect(saveDraftHostSession.mock.calls.length).toBe(afterFirstFailure);
      await host.dispose();
    });

    it("blocks the host when a lost owner race meets the capture write or the terminal clear", async () => {
      const real = await realContext();
      // Capture write.
      const capturing = makePersistentPodHost({ podPolicy: "Casual" });
      const capturingPriv = capturing as unknown as RetryHost & { installedViaTransaction: boolean };
      capturingPriv.installedViaTransaction = true;
      capturing.activateInstallation({ persistenceId: "pending-result-pod" } as unknown as DraftHostSessionOwner);
      capturingPriv.draftStarted = false;
      await capturing.quiesceInstallation();
      expect(capturingPriv.resultState.kind).toBe("clean");
      saveOwnedDraftHostSession.mockRejectedValueOnce(new real.DraftHostRecordConflictError());
      const lease = { currentOwner: () => ({ id: "engine-owner" }) } as unknown as DraftEngineOperationLease;
      await expect(capturing.captureInstallation(lease)).rejects.toThrow();
      expect(saveOwnedDraftHostSession).toHaveBeenCalledOnce();
      expect(capturingPriv.resultState.kind).toBe("blocked");
      await capturing.dispose();

      // Terminal clear.
      const leaving = recoveredHost("LeaveConflict");
      (leaving as unknown as { hostPeer: { destroy: ReturnType<typeof vi.fn> } }).hostPeer.destroy = vi.fn();
      clearDraftHostSession.mockRejectedValueOnce(new real.DraftHostRecordConflictError());
      await expect(leaving.terminateDraft()).rejects.toThrow();
      expect(clearDraftHostSession).toHaveBeenCalledOnce();
      expect((leaving as unknown as RetryHost).resultState.kind).toBe("blocked");
    });

    it("schedules a retry when a clock tick finds a retained failure with no live retry", async () => {
      vi.useFakeTimers();
      const host = makePersistentPodHost({ podSize: 1, podPolicy: "Competitive" });
      const priv = host as unknown as RetryHost;
      priv.draftStarted = true;
      Reflect.set(priv, "lobbyMetadata", draftLobbyMetadataFixture({ pick_clock: "Timed" }));
      priv.adapter = {
        getViewForSeat: vi.fn(async () => simpleDraftingView()),
        exportSession: vi.fn(async () => "{}"),
      };
      priv.startPickTimer(0, 600_000);
      saveDraftHostSession.mockRejectedValueOnce(new Error("busy"));
      await expect(host.updateHostWorkspace(WORKSPACE)).rejects.toThrow("busy");
      // Hand-built state: production reaches it only through a missed re-arm.
      priv.cancelDurabilityRetry?.();
      expect(priv.resultState.kind).not.toBe("clean");
      saveDraftHostSession.mockClear();
      await vi.advanceTimersByTimeAsync(4_000);
      expect(saveDraftHostSession).toHaveBeenCalled();
      expect(priv.resultState.kind).toBe("clean");
      await host.dispose();
    });

    it("re-arms the retry when an installation holding a retained failure publishes", async () => {
      vi.useFakeTimers();
      const host = makePersistentPodHost({ podPolicy: "Casual" });
      saveDraftHostSession.mockRejectedValue(new Error("busy"));
      await failedPick(host);
      await host.quiesceInstallation();
      expect(vi.getTimerCount()).toBe(0);
      // Hand-built state: production reaches publish with a retained failure by no path found.
      host.activateInstallation(null);
      const save = spyOnHost(host, "saveOwnedSnapshot").mockResolvedValue(undefined as never);
      host.publishInstallation();
      expect(vi.getTimerCount()).toBeGreaterThan(0);
      await vi.advanceTimersByTimeAsync(2_500);
      expect(save).toHaveBeenCalled();
      await host.dispose();
    });

    for (const clock of ["sideboard", "playdraw"] as const) {
      it(`expires the ${clock} clock once after a failed save heals`, async () => {
        vi.useFakeTimers();
        const host = makePersistentPodHost({ podSize: 2, podPolicy: "Competitive" });
        const priv = host as unknown as RetryHost & Record<string, (...args: unknown[]) => unknown>;
        priv.draftStarted = true;
        priv.adapter = {
          getViewForSeat: vi.fn(async () => simpleDraftingView()),
          exportSession: vi.fn(async () => "{}"),
        };
        const expiry = spyOnHost(
          host,
          clock === "sideboard" ? "autoSubmitSideboards" : "autoChoosePlayDraw",
        ).mockResolvedValue(undefined);
        (priv[clock === "sideboard" ? "startSideboardTimer" : "startPlayDrawTimer"] as (m: string, d: number) => void)
          .call(host, "m1", 3_000);
        saveDraftHostSession.mockRejectedValueOnce(new Error("busy"));
        await expect(host.updateHostWorkspace(WORKSPACE)).rejects.toThrow("busy");
        await vi.advanceTimersByTimeAsync(10_000);
        await priv.mutationQueue;
        expect(saveDraftHostSession.mock.calls.length).toBeGreaterThanOrEqual(2);
        expect(expiry).toHaveBeenCalledTimes(1);
        await host.dispose();
      });
    }

    for (const clock of ["sideboard", "playdraw"] as const) {
      it(`schedules a retry when a ${clock} clock tick finds a retained failure with no live retry`, async () => {
        vi.useFakeTimers();
        const host = makePersistentPodHost({ podSize: 2, podPolicy: "Competitive" });
        const priv = host as unknown as RetryHost & { durabilityRetryTimer: unknown } & Record<string, (...args: unknown[]) => unknown>;
        priv.draftStarted = true;
        priv.adapter = {
          getViewForSeat: vi.fn(async () => simpleDraftingView()),
          exportSession: vi.fn(async () => "{}"),
        };
        (priv[clock === "sideboard" ? "startSideboardTimer" : "startPlayDrawTimer"] as (m: string, d: number) => void)
          .call(host, "m1", 600_000);
        saveDraftHostSession.mockRejectedValueOnce(new Error("busy"));
        await expect(host.updateHostWorkspace(WORKSPACE)).rejects.toThrow("busy");
        // Hand-built state: production reaches it only through a missed re-arm.
        priv.cancelDurabilityRetry?.();
        expect(priv.resultState.kind).not.toBe("clean");
        // Reach guard: no retry is live before the tick.
        expect(priv.durabilityRetryTimer).toBeNull();
        saveDraftHostSession.mockClear();
        const timersBefore = vi.getTimerCount();
        await vi.advanceTimersByTimeAsync(1_000);
        // The tick scheduled exactly one retry and the clock itself keeps running.
        expect(priv.durabilityRetryTimer).not.toBeNull();
        expect(vi.getTimerCount()).toBe(timersBefore + 1);
        expect(saveDraftHostSession).not.toHaveBeenCalled();
        await vi.advanceTimersByTimeAsync(3_000);
        expect(saveDraftHostSession).toHaveBeenCalled();
        expect(priv.resultState.kind).toBe("clean");
        await host.dispose();
      });
    }

    describe("reconnect grace", () => {
      type GraceHost = RetryHost & {
        seatTokens: Map<number, string>;
        seatNames: Map<number, string>;
        expiredDisconnectedSeats: Set<number>;
        handleGuestDisconnect: (seat: number) => void;
      };
      async function disconnectedGuest() {
        const host = makePersistentPodHost({ podSize: 2, podPolicy: "Competitive", gracePeriodMs: 60_000 });
        const priv = host as unknown as GraceHost;
        priv.draftStarted = true;
        priv.guestSessions.set(1, { send: vi.fn(async () => {}) });
        priv.seatTokens.set(1, "guest-token");
        priv.seatNames.set(1, "Guest");
        const setSeatConnected = vi.fn(async () => simpleDraftingView());
        priv.adapter = {
          setSeatConnected,
          getViewForSeat: vi.fn(async () => simpleDraftingView()),
          exportSession: vi.fn(async () => '{"grace":"ok"}'),
        };
        saveDraftHostSession.mockResolvedValue(undefined);
        priv.handleGuestDisconnect(1);
        await priv.mutationQueue;
        return { host, priv, setSeatConnected };
      }

      it("expires a seat whose reconnect deadline fires during a retained failure once storage returns", async () => {
        vi.useFakeTimers();
        const { host, priv, setSeatConnected } = await disconnectedGuest();
        const events: DraftHostEvent[] = [];
        host.onEvent((event) => events.push(event));
        await vi.advanceTimersByTimeAsync(50_000);
        saveDraftHostSession.mockRejectedValue(new Error("IDB busy"));
        await expect(host.updateHostWorkspace(WORKSPACE)).rejects.toThrow("IDB busy");

        // The deadline fires while the failure is retained and storage is still down.
        await vi.advanceTimersByTimeAsync(10_000);
        expect(priv.expiredDisconnectedSeats.has(1)).toBe(false);

        saveDraftHostSession.mockResolvedValue(undefined);
        await vi.advanceTimersByTimeAsync(40_000);
        await priv.mutationQueue;
        expect(priv.expiredDisconnectedSeats.has(1)).toBe(true);
        expect(setSeatConnected).toHaveBeenCalledTimes(2);
        expect(events).toContainEqual({
          type: "seatKicked",
          seatIndex: 1,
          reason: DraftPauseReason.DisconnectGraceExpired,
        });
        await host.dispose();
      });

      it("schedules a retry when a reconnect deadline fires on a retained failure with no live retry", async () => {
        vi.useFakeTimers();
        const { host, priv } = await disconnectedGuest();
        const retained = priv as unknown as { durabilityRetryTimer: unknown };
        await vi.advanceTimersByTimeAsync(50_000);
        saveDraftHostSession.mockRejectedValueOnce(new Error("IDB busy"));
        await expect(host.updateHostWorkspace(WORKSPACE)).rejects.toThrow("IDB busy");
        // Hand-built state: production reaches it only through a missed re-arm.
        priv.cancelDurabilityRetry?.();
        expect(priv.resultState.kind).not.toBe("clean");
        // Reach guard: no retry is live before the deadline fires.
        expect(retained.durabilityRetryTimer).toBeNull();
        saveDraftHostSession.mockClear();
        const timersBefore = vi.getTimerCount();
        await vi.advanceTimersByTimeAsync(10_000);
        // The expiring timer is spent and exactly one retry took its place.
        expect(retained.durabilityRetryTimer).not.toBeNull();
        expect(vi.getTimerCount()).toBe(timersBefore);
        expect(saveDraftHostSession).not.toHaveBeenCalled();
        await vi.advanceTimersByTimeAsync(3_000);
        await priv.mutationQueue;
        expect(saveDraftHostSession).toHaveBeenCalled();
        expect(priv.resultState.kind).toBe("clean");
        await host.dispose();
      });

      it("heals a deadline expiry whose own save failed, without repeating it", async () => {
        vi.useFakeTimers();
        const { host, priv, setSeatConnected } = await disconnectedGuest();
        await vi.advanceTimersByTimeAsync(50_000);
        saveDraftHostSession.mockClear();
        saveDraftHostSession.mockRejectedValueOnce(new Error("grace save busy")).mockResolvedValue(undefined);
        await vi.advanceTimersByTimeAsync(10_500);
        await priv.mutationQueue;
        await vi.advanceTimersByTimeAsync(3_000);
        expect(priv.resultState.kind).toBe("clean");
        expect(priv.expiredDisconnectedSeats.has(1)).toBe(true);
        expect(setSeatConnected).toHaveBeenCalledTimes(2);
        expect(saveDraftHostSession.mock.calls.length).toBeGreaterThanOrEqual(2);
        await host.dispose();
      });
    });

    it("sweeps every pending seat of a host that never ran a start exactly once", async () => {
      vi.useFakeTimers();
      const { host, priv, submitPickForSeat } = steppedPod({ podSize: 3, advanceAt: 3, terminal: false });
      priv.startPickTimer(0, 1_000);
      await vi.advanceTimersByTimeAsync(1_000);
      await priv.mutationQueue;
      expect(submitPickForSeat.mock.calls.map((call) => call[0])).toEqual([0, 1, 2]);
      await host.dispose();
    });

    it("stops a sweep whose step advanced under it before picking into the new step", async () => {
      vi.useFakeTimers();
      const { host, priv, submitPickForSeat } = steppedPod({
        podSize: 3, advanceAt: 3, terminal: false, reducedAlready: [0, 2],
      });
      priv.picksThisRound.add(0);
      priv.picksThisRound.add(2);
      priv.startPickTimer(0, 1_000);
      await vi.advanceTimersByTimeAsync(1_000);
      await priv.mutationQueue;
      expect(submitPickForSeat.mock.calls.map((call) => call[0])).toEqual([1]);
      await host.dispose();
    });

    it("publishes once to every seat when a sweep completes a nonterminal pass", async () => {
      vi.useFakeTimers();
      const { host, priv, sends } = steppedPod({ podSize: 3, advanceAt: 3, terminal: false });
      const events: string[] = [];
      host.onEvent((event) => { events.push(event.type); });
      const startPickTimer = spyOnHost(host, "startPickTimer");
      priv.startPickTimer(0, 1_000);
      startPickTimer.mockClear();
      await vi.advanceTimersByTimeAsync(1_000);
      await priv.mutationQueue;
      for (const seat of [1, 2]) {
        expect(sends[seat]?.filter((t) => t === "draft_state_update")).toHaveLength(1);
      }
      expect(events.filter((t) => t === "viewUpdated")).toHaveLength(1);
      expect(events).not.toContain("roundComplete");
      expect([...priv.picksThisRound]).toEqual([]);
      expect(startPickTimer).toHaveBeenCalledTimes(1);
      await host.dispose();
    });

    it("publishes once to every seat when a sweep completes a terminal round", async () => {
      vi.useFakeTimers();
      const { host, priv, sends } = steppedPod({ podSize: 3, advanceAt: 3, terminal: true });
      const events: string[] = [];
      host.onEvent((event) => { events.push(event.type); });
      priv.startPickTimer(0, 1_000);
      await vi.advanceTimersByTimeAsync(1_000);
      await priv.mutationQueue;
      for (const seat of [1, 2]) {
        expect(sends[seat]?.filter((t) => t === "draft_state_update")).toHaveLength(1);
      }
      expect(events.filter((t) => t === "viewUpdated")).toHaveLength(1);
      expect(events.filter((t) => t === "roundComplete")).toHaveLength(1);
      await host.dispose();
    });
  });

  describe("owed publications", () => {
    type OwedEntry = {
      kind: string;
      recipients?: Map<number, string | null>;
      token?: string | null;
      session?: unknown;
    };
    type OwedHost = {
      adapter: Record<string, ReturnType<typeof vi.fn>>;
      draftStarted: boolean;
      activePodSize: number;
      guestSessions: Map<number, unknown>;
      seatTokens: Map<number, string>;
      seatNames: Map<number, string>;
      owed: Map<string, OwedEntry>;
      mutationQueue: Promise<void>;
      paused: boolean;
      persistSessionStrict: () => Promise<void>;
      handleGuestMessage: (seat: number, msg: unknown, session: unknown) => Promise<void>;
      handleGuestDisconnect: (seat: number) => void;
      reconcileEffectivePause: () => void;
      broadcastViews: () => Promise<void>;
      recordViews: (seats?: number[]) => void;
      syncLobbyToGuests: () => void;
      handleGuestSessionMessage: (seat: number, msg: unknown, session: unknown) => void;
    };
    type OwedSession = {
      sent: DraftP2PMessage[];
      send: ReturnType<typeof vi.fn>;
      close: ReturnType<typeof vi.fn>;
      onDisconnect: ReturnType<typeof vi.fn>;
      onMessage: ReturnType<typeof vi.fn>;
    };

    afterEach(() => {
      saveDraftHostSession.mockReset();
      saveDraftHostSession.mockResolvedValue(undefined);
      vi.useRealTimers();
    });

    function fakeSession(): OwedSession {
      const sent: DraftP2PMessage[] = [];
      return {
        sent,
        send: vi.fn(async (message: DraftP2PMessage) => { sent.push(message); }),
        close: vi.fn(),
        onDisconnect: vi.fn((_callback: () => void) => vi.fn()),
        onMessage: vi.fn(() => vi.fn()),
      };
    }

    /** A started persistent pod whose guest seats each hold a recording session. */
    function owedPod(options: {
      podSize?: number;
      podPolicy?: "Competitive" | "Casual";
      kind?: "Premier" | "Traditional";
      adapter?: Record<string, ReturnType<typeof vi.fn>>;
    } = {}) {
      const podSize = options.podSize ?? 3;
      const host = makePersistentPodHost({ podSize, podPolicy: options.podPolicy ?? "Casual", kind: options.kind });
      const priv = host as unknown as OwedHost;
      const events: DraftHostEvent[] = [];
      host.onEvent((event) => { events.push(event); });
      const sessions = new Map<number, OwedSession>();
      priv.draftStarted = true;
      Reflect.set(
        priv,
        "lobbyMetadata",
        draftLobbyMetadataFixture({
          pick_clock: (options.podPolicy ?? "Casual") === "Competitive" ? "Timed" : "Untimed",
        }),
      );
      priv.activePodSize = podSize;
      for (let seat = 1; seat < podSize; seat++) {
        const session = fakeSession();
        sessions.set(seat, session);
        priv.guestSessions.set(seat, session);
        priv.seatTokens.set(seat, `t${seat}`);
        priv.seatNames.set(seat, `Guest ${seat}`);
      }
      priv.adapter = {
        getViewForSeat: vi.fn(async () => simpleDraftingView()),
        setSeatConnected: vi.fn(async () => simpleDraftingView()),
        exportSession: vi.fn(async () => "{}"),
        submitPickForSeat: vi.fn(async () => simpleDraftingView({ pick_number: 2 })),
        allPicksSubmitted: vi.fn(async () => false),
        ...options.adapter,
      };
      return { host, priv, events, sessions };
    }

    /** Lets every queued mutation, including a drain queued behind one, finish. */
    async function settle(priv: OwedHost): Promise<void> {
      for (let i = 0; i < 12; i++) {
        await priv.mutationQueue;
        if (vi.isFakeTimers()) await vi.advanceTimersByTimeAsync(0);
        else await new Promise<void>((resolve) => setTimeout(resolve, 0));
      }
    }

    const typesOf = (session: OwedSession) => session.sent.map((message) => message.type);
    const countOf = (session: OwedSession, type: string) => typesOf(session).filter((t) => t === type).length;
    const eventCount = (events: DraftHostEvent[], type: string) => events.filter((e) => e.type === type).length;

    /** A save that stays open until the returned release runs. */
    function holdNextSave() {
      let release!: () => void;
      const held = new Promise<void>((resolve) => { release = resolve; });
      saveDraftHostSession.mockImplementationOnce(() => held);
      return release;
    }

    /** One seat of the engine's view: connected, its deck in, holding `activePackCount` packs. */
    function engineSeat(seat: number, isBot: boolean, activePackCount: number) {
      return {
        seat_index: seat, display_name: `Seat ${seat}`, is_bot: isBot, connected: true,
        has_submitted_deck: true, pick_status: "Pending", active_pack_count: activePackCount,
        drafted_card_count: 0, face_up_draft_cards: [],
      };
    }

    /**
     * The engine's round flow, stateful: an advance only from `RoundComplete`,
     * pairings only from `Pairing` (a new round, every seat paired in table
     * order), the last deck into `Pairing` (or `Complete`), a replaced seat a
     * bot, and the pod `Complete` once every pairing of its round is.
     */
    function roundFlowEngine(podSize: number, options: {
      status?: "RoundComplete" | "Deckbuilding" | "MatchInProgress";
      kind?: "Premier" | "Traditional";
      matchType?: "Bo1" | "Bo3";
      completeOnDeck?: boolean;
    } = {}) {
      let status: string = options.status ?? "RoundComplete";
      let round = status === "Deckbuilding" ? 0 : 1;
      const bots = new Set<number>();
      const pairingsOf = (pairingRound: number): PairingView[] => Array.from(
        { length: podSize / 2 },
        (_, table) => ({
          round: pairingRound, table, seat_a: 2 * table, name_a: `Seat ${2 * table}`,
          seat_b: 2 * table + 1, name_b: `Seat ${2 * table + 1}`, match_id: `r${pairingRound}-t${table}`,
          status: "Pending", winner_seat: null, score_a: null, score_b: null,
        }) as unknown as PairingView,
      );
      let pairings: PairingView[] = status === "MatchInProgress" ? pairingsOf(round) : [];
      const view = () => simpleDraftingView({
        status, kind: options.kind ?? "Premier", current_pack: null, current_round: round, pairings,
        pod_policy: "Casual", match_config: { match_type: options.matchType ?? "Bo1" },
        seats: Array.from({ length: podSize }, (_, seat) => engineSeat(seat, bots.has(seat), 0)),
      });
      const submittedDecks = Object.fromEntries(Array.from({ length: podSize }, (_, seat) => [
        seat, { seat, main_deck: [`Deck ${seat}`], commanders: [] },
      ]));
      return {
        getViewForSeat: vi.fn(async () => view()),
        setSeatConnected: vi.fn(async () => view()),
        exportSession: vi.fn(async () => JSON.stringify({
          status, round, pools: Array.from({ length: podSize }, () => []), submitted_decks: submittedDecks,
        })),
        boosterPackPoolForGame: vi.fn(async () => null),
        advanceRound: vi.fn(async () => {
          if (status !== "RoundComplete") throw new Error(`InvalidTransition from ${status}`);
          status = "Pairing";
          return view();
        }),
        generatePairings: vi.fn(async () => {
          if (status !== "Pairing") throw new Error(`InvalidTransition from ${status}`);
          round += 1;
          status = "MatchInProgress";
          pairings = pairingsOf(round);
          return view();
        }),
        submitDeckForSeat: vi.fn(async () => {
          status = options.completeOnDeck ? "Complete" : "Pairing";
          return view();
        }),
        replaceSeatWithBot: vi.fn(async (seat: number) => {
          bots.add(seat);
          return view();
        }),
        reportMatchResult: vi.fn(async (matchId: string) => {
          pairings = pairings.map((pairing) => (
            pairing.match_id === matchId ? { ...pairing, status: "Complete" } as PairingView : pairing
          ));
          if (pairings.every((pairing) => pairing.status === "Complete")) status = "Complete";
          return view();
        }),
      };
    }

    /**
     * The engine's legacy pick-and-pass flow, stateful: a seat that has picked
     * keeps its pack but shows no active pack until every seat has picked, and a
     * second pick in the same step is refused, as `pick_pass.rs` refuses it.
     */
    function pickFlowEngine(bots: boolean[], podPolicy: "Casual" | "Competitive" = "Casual") {
      let pickNumber = 1;
      const picked = new Set<number>();
      const log: number[] = [];
      const view = (seat: number) => simpleDraftingView({
        pick_number: pickNumber, pod_policy: podPolicy,
        seats: bots.map((isBot, index) => engineSeat(index, isBot, picked.has(index) ? 0 : 1)),
        current_pack: [{ instance_id: `p${pickNumber}-s${seat}`, name: "Opt" }],
      });
      const adapter = {
        getViewForSeat: vi.fn(async (seat: number) => view(seat)),
        setSeatConnected: vi.fn(async () => view(0)),
        exportSession: vi.fn(async () => JSON.stringify({ log })),
        allPicksSubmitted: vi.fn(async () => false),
        draftLobbyMetadata: vi.fn(async () => draftLobbyMetadataFixture({
          pick_clock: podPolicy === "Competitive" ? "Timed" : "Untimed",
        })),
        submitPickForSeat: vi.fn(async (seat: number) => {
          if (picked.has(seat)) throw new Error(`SeatAlreadyPickedThisRound ${seat}`);
          picked.add(seat);
          log.push(seat);
          if (picked.size === bots.length) {
            picked.clear();
            pickNumber += 1;
          }
          return view(seat);
        }),
      };
      return { adapter, log, pickNumber: () => pickNumber };
    }

    it("publishes a pause once however often the effective pause is reconciled", async () => {
      const { host, priv, sessions, events } = owedPod();
      host.requestPause();
      await settle(priv);
      expect(host.isPaused).toBe(true);
      priv.reconcileEffectivePause();
      priv.reconcileEffectivePause();
      for (const session of sessions.values()) expect(countOf(session, "draft_paused")).toBe(1);
      expect(eventCount(events, "draftPaused")).toBe(1);
      await host.dispose();
    });

    it("publishes the pause of a failed leave whose connection then dropped, once", async () => {
      const { host, priv, sessions, events } = owedPod();
      let disconnect!: () => void;
      const leaver = sessions.get(1)!;
      leaver.onDisconnect.mockImplementation((callback: () => void) => {
        disconnect = callback;
        return vi.fn();
      });
      saveDraftHostSession
        .mockImplementationOnce(() => {
          disconnect();
          return Promise.reject(new Error("leave save failed"));
        })
        .mockRejectedValueOnce(new Error("recovery save failed"));
      await expect(priv.handleGuestMessage(1, {
        type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "t1",
      }, leaver)).rejects.toThrow("leave save failed");
      // Reach guard: the pause was computed and the guests were told nothing.
      expect(priv.paused).toBe(true);
      expect(countOf(sessions.get(2)!, "draft_paused")).toBe(0);

      await host.getHostView();
      await settle(priv);
      expect(countOf(sessions.get(2)!, "draft_paused")).toBe(1);
      expect(eventCount(events, "draftPaused")).toBe(1);
      await host.dispose();
    });

    it("publishes a pause whose save failed once the save heals", async () => {
      const { host, priv, sessions, events } = owedPod();
      saveDraftHostSession.mockRejectedValueOnce(new Error("pause save failed"));
      host.requestPause();
      await settle(priv);
      // Reach guard: the failed save left the pause unannounced.
      expect(sessions.get(1)!.sent.filter((m) => m.type === "draft_paused")).toHaveLength(0);
      await host.getHostView();
      await settle(priv);
      for (const session of sessions.values()) expect(countOf(session, "draft_paused")).toBe(1);
      expect(eventCount(events, "draftPaused")).toBe(1);
      await host.dispose();
    });

    it("publishes a pause requested while another persist is open once it closes", async () => {
      const { host, priv, sessions, events } = owedPod();
      let overlap: Promise<void> = Promise.resolve();
      saveDraftHostSession.mockImplementationOnce(() => {
        // The pause's own save succeeds, and a persist outside the mutation
        // queue opens before the pause reaches its publication.
        overlap = priv.persistSessionStrict();
        return Promise.resolve();
      });
      const release = holdNextSave();
      host.requestPause();
      await settle(priv);
      // Reach guard: the overlap is open and the pause is still unannounced.
      expect(priv.paused).toBe(true);
      expect(countOf(sessions.get(1)!, "draft_paused")).toBe(0);
      release();
      await overlap;
      await settle(priv);
      for (const session of sessions.values()) expect(countOf(session, "draft_paused")).toBe(1);
      expect(eventCount(events, "draftPaused")).toBe(1);
      await host.dispose();
    });

    /** A started pod installed through a transaction whose engine binding the test controls. */
    function installedPod(podSize = 3) {
      const host = makePersistentPodHost({ podSize, podPolicy: "Casual" });
      const priv = host as unknown as OwedHost & {
        boundAdapter: Record<string, ReturnType<typeof vi.fn>>;
        installedViaTransaction: boolean;
      };
      const events: DraftHostEvent[] = [];
      host.onEvent((event) => { events.push(event); });
      const sessions = new Map<number, OwedSession>();
      const submitPickForSeat = vi.fn(async () => simpleDraftingView({ pick_number: 2 }));
      const rebind = vi.fn();
      Object.assign(priv.boundAdapter, {
        submitPickForSeat,
        getViewForSeat: vi.fn(async () => simpleDraftingView({ pick_number: 2 })),
        allPicksSubmitted: vi.fn(async () => false),
        exportSession: vi.fn(async () => '{"installed":true}'),
        rebind,
      });
      priv.draftStarted = true;
      priv.activePodSize = podSize;
      priv.installedViaTransaction = true;
      for (let seat = 1; seat < podSize; seat++) {
        const session = fakeSession();
        sessions.set(seat, session);
        priv.guestSessions.set(seat, session);
        priv.seatTokens.set(seat, `t${seat}`);
        priv.seatNames.set(seat, `Guest ${seat}`);
      }
      const owner = { persistenceId: "pending-result-pod" } as unknown as DraftHostSessionOwner;
      const engineOwner = { id: "engine-owner" } as unknown as DraftEngineSessionOwner;
      const lease = { currentOwner: () => engineOwner } as unknown as DraftEngineOperationLease;
      host.activateInstallation(owner);
      return { host, priv, events, sessions, submitPickForSeat, owner, engineOwner, lease };
    }

    /** A pick whose save fails, then a capture that heals it while the host is quiesced. */
    async function healedWhileQuiesced(pod: ReturnType<typeof installedPod>) {
      saveOwnedDraftHostSession.mockRejectedValueOnce(new Error("IDB down"));
      await expect(pod.host.submitHostPick(["c1"])).rejects.toThrow("IDB down");
      await pod.host.quiesceInstallation();
      await pod.host.captureInstallation(pod.lease);
    }

    it("delivers the views a quiesced capture healed once the same owner resumes", async () => {
      const pod = installedPod();
      await healedWhileQuiesced(pod);
      // Reach guard: nothing was published while quiesced, and the views are owed.
      for (const session of pod.sessions.values()) expect(countOf(session, "draft_state_update")).toBe(0);
      expect([...pod.priv.owed.keys()]).toContain("views");

      pod.host.resumeInstallation(pod.host.installedStorageOwner, pod.engineOwner);
      await settle(pod.priv);
      for (const session of pod.sessions.values()) expect(countOf(session, "draft_state_update")).toBe(1);
      expect(eventCount(pod.events, "viewUpdated")).toBe(1);
      expect(pod.submitPickForSeat).toHaveBeenCalledOnce();
      await pod.host.dispose();
    });

    it("delivers nothing from a replaced predecessor and leaves its ledger empty", async () => {
      const pod = installedPod();
      await healedWhileQuiesced(pod);
      expect(pod.priv.owed.size).toBeGreaterThan(0);

      pod.host.retireInstallation();
      expect(pod.priv.owed.size).toBe(0);
      pod.host.resumeInstallation(pod.host.installedStorageOwner, pod.engineOwner);
      pod.priv.handleGuestDisconnect(1);
      await settle(pod.priv);
      for (const session of pod.sessions.values()) expect(session.sent).toHaveLength(0);
      expect(pod.priv.owed.size).toBe(0);
      await pod.host.dispose();
    });

    it("delivers nothing from a blocked host and leaves its ledger empty", async () => {
      const pod = installedPod();
      await healedWhileQuiesced(pod);
      expect(pod.priv.owed.size).toBeGreaterThan(0);

      pod.host.blockInstallation();
      expect(pod.priv.owed.size).toBe(0);
      pod.host.resumeInstallation(pod.host.installedStorageOwner, pod.engineOwner);
      await settle(pod.priv);
      for (const session of pod.sessions.values()) expect(session.sent).toHaveLength(0);
      expect(pod.priv.owed.size).toBe(0);
      await pod.host.dispose();
    });

    /** Starts a broadcast whose first guest send stays open, then raises an overlapping persist. */
    async function cutShortBroadcast(pod: ReturnType<typeof owedPod>) {
      let releaseSend!: () => void;
      const first = pod.sessions.get(1)!;
      first.send.mockImplementationOnce(async (message: DraftP2PMessage) => {
        first.sent.push(message);
        await new Promise<void>((resolve) => { releaseSend = resolve; });
      });
      const broadcast = pod.priv.broadcastViews();
      await vi.waitFor(() => expect(first.send).toHaveBeenCalled());
      const releaseSave = holdNextSave();
      const overlap = pod.priv.persistSessionStrict();
      releaseSend();
      await broadcast;
      return { overlap, releaseSave };
    }

    it("delivers a cut-short broadcast to the seats it did not reach once the gate reopens", async () => {
      const pod = owedPod();
      const { overlap, releaseSave } = await cutShortBroadcast(pod);
      // Reach guard: guest 1 was reached, guest 2 and the host were not.
      expect(countOf(pod.sessions.get(1)!, "draft_state_update")).toBe(1);
      expect(countOf(pod.sessions.get(2)!, "draft_state_update")).toBe(0);
      expect(eventCount(pod.events, "viewUpdated")).toBe(0);

      releaseSave();
      await overlap;
      await settle(pod.priv);
      expect(countOf(pod.sessions.get(1)!, "draft_state_update")).toBe(1);
      expect(countOf(pod.sessions.get(2)!, "draft_state_update")).toBe(1);
      expect(eventCount(pod.events, "viewUpdated")).toBe(1);
      await pod.host.dispose();
    });

    it("keeps a seat whose view read was overtaken by a shut gate, and delivers it once the gate reopens", async () => {
      let releaseRead!: () => void;
      const reading = new Promise<void>((resolve) => { releaseRead = resolve; });
      const readFor = vi.fn(async (seat: number) => {
        if (seat === 2) await reading;
        return simpleDraftingView();
      });
      const pod = owedPod({ adapter: { getViewForSeat: readFor } });
      const broadcast = pod.priv.broadcastViews();
      await vi.waitFor(() => expect(readFor).toHaveBeenCalledWith(2));
      const releaseSave = holdNextSave();
      const overlap = pod.priv.persistSessionStrict();
      releaseRead();
      await broadcast;
      // The read finished behind the gate: seat 2 was not sent its view and is still owed.
      expect(countOf(pod.sessions.get(2)!, "draft_state_update")).toBe(0);
      expect([...(pod.priv.owed.get("views")?.recipients?.keys() ?? [])].sort()).toEqual([0, 2]);

      releaseSave();
      await overlap;
      await settle(pod.priv);
      expect(countOf(pod.sessions.get(2)!, "draft_state_update")).toBe(1);
      expect(eventCount(pod.events, "viewUpdated")).toBe(1);
      await pod.host.dispose();
    });

    it("merges a second cut-short broadcast into the recipients still owed", async () => {
      const pod = owedPod();
      const { overlap, releaseSave } = await cutShortBroadcast(pod);
      // A second broadcast cut short by the same gate names only seat 1; the
      // seats still owed from the first keep their place beside it.
      pod.priv.recordViews([1]);
      expect([...(pod.priv.owed.get("views")?.recipients?.keys() ?? [])].sort()).toEqual([0, 1, 2]);

      releaseSave();
      await overlap;
      await settle(pod.priv);
      expect(countOf(pod.sessions.get(1)!, "draft_state_update")).toBe(2);
      expect(countOf(pod.sessions.get(2)!, "draft_state_update")).toBe(1);
      expect(eventCount(pod.events, "viewUpdated")).toBe(1);
      await pod.host.dispose();
    });

    it("publishes a resume whose save failed once the save heals", async () => {
      const pod = owedPod();
      pod.host.requestPause();
      await settle(pod.priv);
      expect(countOf(pod.sessions.get(1)!, "draft_paused")).toBe(1);
      saveDraftHostSession.mockRejectedValueOnce(new Error("resume save failed"));
      pod.host.requestResume();
      await settle(pod.priv);
      expect(countOf(pod.sessions.get(1)!, "draft_resumed")).toBe(0);

      await pod.host.getHostView();
      await settle(pod.priv);
      for (const session of pod.sessions.values()) expect(countOf(session, "draft_resumed")).toBe(1);
      expect(eventCount(pod.events, "draftResumed")).toBe(1);
      await pod.host.dispose();
    });

    it("delivers a lobby update dropped by an overlapping persist", async () => {
      const pod = owedPod();
      pod.priv.draftStarted = false;
      const releaseSave = holdNextSave();
      const overlap = pod.priv.persistSessionStrict();
      pod.priv.syncLobbyToGuests();
      for (const session of pod.sessions.values()) expect(countOf(session, "draft_lobby_update")).toBe(0);
      expect(pod.priv.owed.has("lobby")).toBe(true);

      releaseSave();
      await overlap;
      await settle(pod.priv);
      for (const session of pod.sessions.values()) expect(countOf(session, "draft_lobby_update")).toBe(1);
      expect(eventCount(pod.events, "lobbyUpdate")).toBe(1);
      await pod.host.dispose();
    });

    it("keeps a recorded lobby update across a compensated failed leave", async () => {
      const pod = owedPod();
      pod.priv.draftStarted = false;
      const releaseSave = holdNextSave();
      const overlap = pod.priv.persistSessionStrict();
      pod.priv.syncLobbyToGuests();
      expect(pod.priv.owed.has("lobby")).toBe(true);
      const leaver = pod.sessions.get(1)!;
      pod.priv.handleGuestSessionMessage(1, {
        type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "t1",
      }, leaver);
      saveDraftHostSession.mockRejectedValueOnce(new Error("leave save failed"));

      releaseSave();
      await overlap;
      await settle(pod.priv);
      // The leave was compensated, so the seat stays and the lobby is still owed to it.
      expect(pod.priv.seatTokens.get(1)).toBe("t1");
      expect(countOf(pod.sessions.get(2)!, "draft_lobby_update")).toBe(1);
      expect(countOf(leaver, "draft_lobby_update")).toBe(1);
      await pod.host.dispose();
    });

    const leaveMessage = (token: string) => ({
      type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: token,
    });

    /** Stops the drain so a test reads the ledger exactly as a site left it. */
    function disableDrain(host: P2PDraftHost) {
      return vi.spyOn(host as unknown as { requestOwedDrain: () => void }, "requestOwedDrain")
        .mockImplementation(() => undefined);
    }

    const pausedFor = (session: OwedSession, reason: DraftPauseReason) =>
      session.sent.filter((m) => m.type === "draft_paused" && m.reason === reason);

    it("delivers a kick whose save failed to the kicked session once, leaving the others one lobby and view", async () => {
      vi.useFakeTimers();
      const pod = owedPod();
      const kicked = pod.sessions.get(1)!;
      const other = pod.sessions.get(2)!;
      saveDraftHostSession.mockRejectedValueOnce(new Error("kick save failed"));
      pod.host.kickPlayer(1);
      await settle(pod.priv);
      expect(countOf(kicked, "draft_kicked")).toBe(0);

      await pod.host.getHostView();
      await settle(pod.priv);
      expect(countOf(kicked, "draft_kicked")).toBe(1);
      expect(kicked.close).toHaveBeenCalledTimes(1);
      expect(countOf(other, "draft_lobby_update")).toBe(1);
      expect(countOf(other, "draft_state_update")).toBe(1);
      expect(eventCount(pod.events, "seatKicked")).toBe(1);
      await pod.host.dispose();
    });

    it("never kicks a newer session that took the seat while the kick was owed", async () => {
      vi.useFakeTimers();
      const pod = owedPod();
      const kicked = pod.sessions.get(1)!;
      saveDraftHostSession.mockRejectedValueOnce(new Error("kick save failed"));
      pod.host.kickPlayer(1);
      await settle(pod.priv);
      const successor = fakeSession();
      pod.priv.guestSessions.set(1, successor);

      await pod.host.getHostView();
      await settle(pod.priv);
      expect(countOf(kicked, "draft_kicked")).toBe(1);
      expect(countOf(successor, "draft_kicked")).toBe(0);
      expect(successor.close).not.toHaveBeenCalled();
      await pod.host.dispose();
    });

    it("records a kick after clearing the seat, so the clear never removes it", async () => {
      vi.useFakeTimers();
      const pod = owedPod();
      saveDraftHostSession.mockRejectedValueOnce(new Error("kick save failed"));
      pod.host.kickPlayer(1);
      await settle(pod.priv);
      expect(pod.priv.owed.has("kick:1")).toBe(true);
      await pod.host.getHostView();
      await settle(pod.priv);
      expect(countOf(pod.sessions.get(1)!, "draft_kicked")).toBe(1);
      expect(eventCount(pod.events, "seatKicked")).toBe(1);
      expect(pod.priv.owed.has("kick:1")).toBe(false);
      await pod.host.dispose();
    });

    /** A started pod whose seat 1 dropped while storage was failing, so its disconnect is still owed. */
    async function retainedDisconnectPod() {
      const pod = owedPod();
      saveDraftHostSession.mockRejectedValueOnce(new Error("disconnect save failed"));
      pod.priv.handleGuestDisconnect(1);
      await settle(pod.priv);
      expect(pod.priv.owed.has("disconnect:1")).toBe(true);
      return pod;
    }

    it("clears the retained disconnect of a kicked seat", async () => {
      vi.useFakeTimers();
      // Reach guard: without the kick the same retained entry is published once.
      const control = await retainedDisconnectPod();
      await control.host.getHostView();
      await settle(control.priv);
      expect(eventCount(control.events, "seatDisconnected")).toBe(1);

      const pod = await retainedDisconnectPod();
      pod.host.kickPlayer(1);
      await settle(pod.priv);
      await pod.host.getHostView();
      await settle(pod.priv);
      expect(eventCount(pod.events, "seatKicked")).toBe(1);
      expect(eventCount(pod.events, "seatDisconnected")).toBe(0);
      expect(pod.priv.owed.has("disconnect:1")).toBe(false);
      await control.host.dispose();
      await pod.host.dispose();
    });

    it("drops the seat from the owed views when its leave is durable, and keeps it when the leave is compensated", async () => {
      const recipientsAt = (pod: ReturnType<typeof owedPod>) => [...(pod.priv.owed.get("views")?.recipients?.keys() ?? [])];
      const leavePod = owedPod();
      disableDrain(leavePod.host);
      leavePod.priv.recordViews();
      expect(recipientsAt(leavePod)).toContain(1);
      // Read the ledger when the leaver's session closes: after the save, before the broadcast.
      let atClose: number[] = [];
      leavePod.sessions.get(1)!.close.mockImplementation(() => { atClose = recipientsAt(leavePod); });
      await leavePod.priv.handleGuestMessage(1, leaveMessage("t1"), leavePod.sessions.get(1));
      expect(atClose).toEqual(expect.arrayContaining([0, 2]));
      expect(atClose).not.toContain(1);

      const failedPod = owedPod();
      disableDrain(failedPod.host);
      failedPod.priv.recordViews();
      saveDraftHostSession.mockRejectedValueOnce(new Error("leave save failed"));
      await expect(
        failedPod.priv.handleGuestMessage(1, leaveMessage("t1"), failedPod.sessions.get(1)),
      ).rejects.toThrow("leave save failed");
      expect(recipientsAt(failedPod)).toContain(1);
      await leavePod.host.dispose();
      await failedPod.host.dispose();
    });

    it("clears the retained disconnect of a lobby seat whose grace expires", async () => {
      vi.useFakeTimers();
      const pod = owedPod();
      pod.priv.draftStarted = false;
      disableDrain(pod.host);
      pod.priv.handleGuestDisconnect(1);
      expect(pod.priv.owed.has("disconnect:1")).toBe(true);
      await (pod.priv as unknown as { expireReconnectGrace: (seat: number) => Promise<void> }).expireReconnectGrace(1);
      expect(pod.priv.owed.has("disconnect:1")).toBe(false);
      expect(eventCount(pod.events, "seatDisconnected")).toBe(1);
      await pod.host.dispose();
    });

    it("clears the retained disconnect of a started seat whose grace expires and keeps the expiry owed", async () => {
      vi.useFakeTimers();
      const pod = owedPod();
      const drain = disableDrain(pod.host);
      pod.priv.handleGuestDisconnect(1);
      expect(pod.priv.owed.has("disconnect:1")).toBe(true);
      saveDraftHostSession.mockRejectedValueOnce(new Error("expiry save failed"));
      await expect(
        (pod.priv as unknown as { expireReconnectGrace: (seat: number) => Promise<void> }).expireReconnectGrace(1),
      ).rejects.toThrow("expiry save failed");
      expect(pod.priv.owed.has("disconnect:1")).toBe(false);
      expect(pod.priv.owed.has("graceExpired:1")).toBe(true);

      drain.mockRestore();
      await pod.host.getHostView();
      await settle(pod.priv);
      const order = pod.events.map((event) => event.type);
      expect(order).toContain("seatKicked");
      expect(order.slice(order.indexOf("seatKicked"))).not.toContain("seatDisconnected");
      await pod.host.dispose();
    });

    it("clears the retained disconnect of a replaced seat and keeps the other seats' views", async () => {
      vi.useFakeTimers();
      const pod = owedPod({
        adapter: { replaceSeatWithBot: vi.fn(async () => simpleDraftingView({ status: "Deckbuilding" })) },
      });
      disableDrain(pod.host);
      pod.priv.handleGuestDisconnect(1);
      pod.priv.recordViews();
      expect(pod.priv.owed.has("disconnect:1")).toBe(true);
      // Read the ledger from the replacement's own save, after its state change.
      let seen: { disconnect: boolean; views: number[] } | null = null;
      saveDraftHostSession.mockImplementationOnce(async () => {
        seen = {
          disconnect: pod.priv.owed.has("disconnect:1"),
          views: [...(pod.priv.owed.get("views")?.recipients?.keys() ?? [])],
        };
      });
      await pod.host.replaceSeatWithBot(1);
      expect(seen).toEqual({ disconnect: false, views: expect.arrayContaining([2]) });
      await pod.host.dispose();
    });

    it("matches an entry by seat and token, so a newer token on the seat keeps its entry", async () => {
      vi.useFakeTimers();
      const pod = owedPod();
      type Clearing = { clearOwedForSeat: (seat: number, token: string | null) => void };
      const priv = pod.priv as unknown as OwedHost & Clearing;
      const entry = { kind: "disconnect", epoch: 0, seat: 1, token: "t2", session: fakeSession(), reduced: false };
      priv.owed.set("disconnect:1", entry);
      priv.clearOwedForSeat(1, "t1");
      expect(priv.owed.has("disconnect:1")).toBe(true);
      priv.clearOwedForSeat(1, "t2");
      expect(priv.owed.has("disconnect:1")).toBe(false);

      // Production path: a lobby seat's expiry for t1, then a new guest t2 whose disconnect is owed.
      priv.draftStarted = false;
      const drain = disableDrain(pod.host);
      priv.handleGuestDisconnect(1);
      await (priv as unknown as { expireReconnectGrace: (seat: number) => Promise<void> }).expireReconnectGrace(1);
      drain.mockRestore();
      priv.seatTokens.set(1, "t2");
      priv.guestSessions.set(1, fakeSession());
      const before = eventCount(pod.events, "seatDisconnected");
      priv.handleGuestDisconnect(1);
      await settle(priv);
      expect(eventCount(pod.events, "seatDisconnected")).toBe(before + 1);
      await pod.host.dispose();
    });

    it("publishes the pause and kick of a grace expiry whose save failed once the save heals", async () => {
      vi.useFakeTimers();
      const pod = owedPod();
      const other = pod.sessions.get(2)!;
      pod.priv.handleGuestDisconnect(1);
      await settle(pod.priv);
      expect(pausedFor(other, DraftPauseReason.PlayerDisconnected)).toHaveLength(1);
      saveDraftHostSession.mockRejectedValueOnce(new Error("expiry save failed"));
      await vi.advanceTimersByTimeAsync(60_000);
      await settle(pod.priv);
      expect(pausedFor(other, DraftPauseReason.DisconnectGraceExpired)).toHaveLength(0);
      expect(eventCount(pod.events, "seatKicked")).toBe(0);

      await pod.host.getHostView();
      await settle(pod.priv);
      expect(pausedFor(other, DraftPauseReason.DisconnectGraceExpired)).toHaveLength(1);
      expect(eventCount(pod.events, "seatKicked")).toBe(1);
      await pod.host.dispose();
    });

    it("publishes a grace expiry that an overlapping persist held back once the overlap ends", async () => {
      vi.useFakeTimers();
      const pod = owedPod();
      const other = pod.sessions.get(2)!;
      pod.priv.handleGuestDisconnect(1);
      await settle(pod.priv);
      let overlap: Promise<void> = Promise.resolve();
      saveDraftHostSession.mockImplementationOnce(() => {
        overlap = pod.priv.persistSessionStrict();
        return Promise.resolve();
      });
      const release = holdNextSave();
      await vi.advanceTimersByTimeAsync(60_000);
      await settle(pod.priv);
      expect(pausedFor(other, DraftPauseReason.DisconnectGraceExpired)).toHaveLength(0);
      expect(pod.priv.owed.has("graceExpired:1")).toBe(true);

      release();
      await overlap;
      await settle(pod.priv);
      expect(pausedFor(other, DraftPauseReason.DisconnectGraceExpired)).toHaveLength(1);
      expect(eventCount(pod.events, "seatKicked")).toBe(1);
      await pod.host.dispose();
    });

    it("records a lobby grace expiry before its save so the lobby update follows the heal", async () => {
      vi.useFakeTimers();
      const pod = owedPod();
      pod.priv.draftStarted = false;
      (pod.priv as unknown as { procedure: unknown; lobbyMetadata: unknown }).procedure =
        draftProcedureFixture({ pod_size: 3, human_seats: 3 });
      (pod.priv as unknown as { procedure: unknown; lobbyMetadata: unknown }).lobbyMetadata =
        draftLobbyMetadataFixture();
      const other = pod.sessions.get(2)!;
      pod.priv.handleGuestDisconnect(1);
      await settle(pod.priv);
      const before = countOf(other, "draft_lobby_update");
      saveDraftHostSession.mockRejectedValueOnce(new Error("expiry save failed"));
      await vi.advanceTimersByTimeAsync(60_000);
      await settle(pod.priv);
      expect(countOf(other, "draft_lobby_update")).toBe(before);

      await pod.host.getHostView();
      await settle(pod.priv);
      expect(countOf(other, "draft_lobby_update")).toBe(before + 1);
      expect(pod.priv.seatTokens.has(1)).toBe(false);
      await pod.host.dispose();
    });

    /** A three-seat pod with two bot seats whose start persist can be followed by an overlap. */
    async function botStartPod() {
      const host = makePersistentPodHost({ podSize: 3, podPolicy: "Casual" });
      const priv = host as unknown as OwedHost;
      const events: DraftHostEvent[] = [];
      host.onEvent((event) => { events.push(event); });
      const control: { saved: boolean; hold: Promise<void> | null; pick: number } = { saved: false, hold: null, pick: 1 };
      const view = () => simpleDraftingView({
        pick_number: control.pick,
        seats: [
          { seat_index: 0, display_name: "Host", is_bot: false, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
          { seat_index: 1, display_name: "Bot 1", is_bot: true, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
          { seat_index: 2, display_name: "Bot 2", is_bot: true, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
        ],
      });
      priv.adapter = {
        draftProcedure: vi.fn(async () => draftProcedureFixture({ pod_size: 3, human_seats: 1 })),
      draftLobbyMetadata: vi.fn(async () => draftLobbyMetadataFixture()),
        loadCardDatabase: vi.fn(async () => 0),
        createMultiplayerDraft: vi.fn(async () => view()),
        getViewForSeat: vi.fn(async () => {
          if (control.saved && control.hold) await control.hold;
          return view();
        }),
        submitPickForSeat: vi.fn(async (seat: number) => { if (seat === 0) control.pick += 1; return view(); }),
        allPicksSubmitted: vi.fn(async () => false),
        exportSession: vi.fn(async () => "{}"),
      };
      await host.initialize();
      return { host, priv, events, control };
    }

    it("delivers a start announcement that an overlap raised after the start save dropped", async () => {
      const pod = await botStartPod();
      let release!: () => void;
      pod.control.hold = new Promise<void>((resolve) => { release = resolve; });
      saveDraftHostSession.mockImplementationOnce(async () => { pod.control.saved = true; });
      const starting = pod.host.startDraft(true);
      await vi.waitFor(() => expect(pod.control.saved).toBe(true));
      const releaseSave = holdNextSave();
      const overlap = pod.priv.persistSessionStrict();
      release();
      // Reach guard: the announcement was dropped at the gate and is owed.
      await vi.waitFor(() => expect(pod.priv.owed.has("event:draftStarted")).toBe(true));
      expect(eventCount(pod.events, "draftStarted")).toBe(0);

      releaseSave();
      await overlap;
      await starting;
      await settle(pod.priv);
      expect(eventCount(pod.events, "draftStarted")).toBe(1);
      const started = pod.events.find((event) => event.type === "draftStarted");
      expect(started?.type === "draftStarted" ? started.view.status : null).toBe("Drafting");
      await pod.host.dispose();
    });

    it("delivers the current view when a dropped start announcement drains after a host pick", async () => {
      const pod = await botStartPod();
      let release!: () => void;
      pod.control.hold = new Promise<void>((resolve) => { release = resolve; });
      saveDraftHostSession.mockImplementationOnce(async () => { pod.control.saved = true; });
      const starting = pod.host.startDraft(true);
      await vi.waitFor(() => expect(pod.control.saved).toBe(true));
      const releaseSave = holdNextSave();
      const overlap = pod.priv.persistSessionStrict();
      release();
      await vi.waitFor(() => expect(pod.priv.owed.has("event:draftStarted")).toBe(true));
      expect(eventCount(pod.events, "draftStarted")).toBe(0);
      const picking = pod.host.submitHostPick(["c1"]);

      releaseSave();
      await overlap;
      await starting;
      await picking;
      await settle(pod.priv);
      // Reach guard: the pick reached the engine, so the opening view is no longer current.
      expect(pod.control.pick).toBe(2);
      const shown = pod.events.flatMap((event) => (
        event.type === "draftStarted" || event.type === "viewUpdated" ? [event] : []
      ));
      expect(shown.some((event) => event.type === "viewUpdated")).toBe(true);
      expect(shown.filter((event) => event.type === "draftStarted")).toHaveLength(1);
      // Every view the host was shown, whichever event carried it, is the current one.
      expect(shown.map((event) => event.view.pick_number)).toEqual(shown.map(() => 2));
      await pod.host.dispose();
    });

    it("keeps a start announcement whose view read was overtaken by a shut gate, and delivers it once", async () => {
      const pod = await botStartPod();
      let release!: () => void;
      pod.control.hold = new Promise<void>((resolve) => { release = resolve; });
      saveDraftHostSession.mockImplementationOnce(async () => { pod.control.saved = true; });
      const starting = pod.host.startDraft(true);
      await vi.waitFor(() => expect(pod.control.saved).toBe(true));
      const releaseFirst = holdNextSave();
      const firstOverlap = pod.priv.persistSessionStrict();
      release();
      await vi.waitFor(() => expect(pod.priv.owed.has("event:draftStarted")).toBe(true));
      // The drain's own read of the host view stays open.
      let releaseRead!: () => void;
      pod.control.hold = new Promise<void>((resolve) => { releaseRead = resolve; });
      const reads = pod.priv.adapter.getViewForSeat.mock.calls.length;
      releaseFirst();
      await firstOverlap;
      await starting;
      await vi.waitFor(() => expect(pod.priv.adapter.getViewForSeat.mock.calls.length).toBe(reads + 1));
      // Reach guard: the drain reached its read, and nothing was announced yet.
      expect(eventCount(pod.events, "draftStarted")).toBe(0);
      const releaseSecond = holdNextSave();
      const secondOverlap = pod.priv.persistSessionStrict();
      releaseRead();
      await settle(pod.priv);
      expect(eventCount(pod.events, "draftStarted")).toBe(0);
      expect(pod.priv.owed.has("event:draftStarted")).toBe(true);

      releaseSecond();
      await secondOverlap;
      await settle(pod.priv);
      expect(eventCount(pod.events, "draftStarted")).toBe(1);
      expect(pod.priv.owed.has("event:draftStarted")).toBe(false);
      await pod.host.dispose();
    });

    it.each(["retireInstallation", "blockInstallation"] as const)(
      "reports nothing and announces nothing when %s overtakes the drain's view read",
      async (overtake) => {
        const pod = await botStartPod();
        let release!: () => void;
        pod.control.hold = new Promise<void>((resolve) => { release = resolve; });
        saveDraftHostSession.mockImplementationOnce(async () => { pod.control.saved = true; });
        const starting = pod.host.startDraft(true);
        await vi.waitFor(() => expect(pod.control.saved).toBe(true));
        const releaseSave = holdNextSave();
        const overlap = pod.priv.persistSessionStrict();
        release();
        await vi.waitFor(() => expect(pod.priv.owed.has("event:draftStarted")).toBe(true));
        let releaseRead!: () => void;
        pod.control.hold = new Promise<void>((resolve) => { releaseRead = resolve; });
        const reads = pod.priv.adapter.getViewForSeat.mock.calls.length;
        releaseSave();
        await overlap;
        await starting;
        await vi.waitFor(() => expect(pod.priv.adapter.getViewForSeat.mock.calls.length).toBe(reads + 1));
        // Reach guard: the drain is inside its read, with nothing reported or announced yet.
        expect(eventCount(pod.events, "error")).toBe(0);
        expect(eventCount(pod.events, "draftStarted")).toBe(0);
        (pod.host as unknown as Record<typeof overtake, () => void>)[overtake]();
        releaseRead();
        await settle(pod.priv);
        expect(eventCount(pod.events, "error")).toBe(0);
        expect(eventCount(pod.events, "draftStarted")).toBe(0);
        expect(pod.priv.owed.size).toBe(0);
        await pod.host.dispose();
      },
    );

    it("reports a failed view read once and keeps the start announcement owed while the gate is open", async () => {
      const pod = await botStartPod();
      let release!: () => void;
      pod.control.hold = new Promise<void>((resolve) => { release = resolve; });
      saveDraftHostSession.mockImplementationOnce(async () => { pod.control.saved = true; });
      const starting = pod.host.startDraft(true);
      await vi.waitFor(() => expect(pod.control.saved).toBe(true));
      const releaseSave = holdNextSave();
      const overlap = pod.priv.persistSessionStrict();
      release();
      await vi.waitFor(() => expect(pod.priv.owed.has("event:draftStarted")).toBe(true));
      const reads = pod.priv.adapter.getViewForSeat.mock.calls.length;
      pod.priv.adapter.getViewForSeat.mockImplementationOnce(async () => { throw new Error("read failed"); });
      releaseSave();
      await overlap;
      await starting;
      await settle(pod.priv);
      // Reach guard: the drain made its read, and the gate was open when it failed.
      expect(pod.priv.adapter.getViewForSeat.mock.calls.length).toBe(reads + 1);
      expect(eventCount(pod.events, "error")).toBe(1);
      expect(eventCount(pod.events, "draftStarted")).toBe(0);
      expect(pod.priv.owed.has("event:draftStarted")).toBe(true);
      await pod.host.dispose();
    });

    it("announces the start once when nothing dropped it", async () => {
      const pod = await botStartPod();
      await pod.host.startDraft(true);
      await settle(pod.priv);
      expect(eventCount(pod.events, "draftStarted")).toBe(1);
      await pod.host.dispose();
    });

    it("delivers a round completion that an overlapping persist dropped", async () => {
      const pod = owedPod();
      const priv = pod.priv as unknown as OwedHost & {
        pickStep: { key: string; drafting: boolean } | null;
        finishPickRoundIfReady: () => Promise<boolean>;
      };
      priv.pickStep = { key: "Drafting:1:1", drafting: true };
      pod.priv.adapter.getViewForSeat.mockImplementation(async () => simpleDraftingView({ status: "RoundComplete" }));
      const releaseSave = holdNextSave();
      const overlap = pod.priv.persistSessionStrict();
      const finishing = priv.finishPickRoundIfReady();
      await vi.waitFor(() => expect(pod.priv.owed.has("event:roundComplete")).toBe(true));
      expect(eventCount(pod.events, "roundComplete")).toBe(0);

      releaseSave();
      await overlap;
      await finishing;
      await settle(pod.priv);
      expect(eventCount(pod.events, "roundComplete")).toBe(1);
      await pod.host.dispose();
    });

    it("continues a round advance whose save failed, once, when the retry heals it", async () => {
      vi.useFakeTimers();
      const adapter = roundFlowEngine(8);
      const pod = owedPod({ podSize: 8, adapter });
      saveDraftHostSession.mockRejectedValueOnce(new Error("advance save failed"));
      await pod.host.advanceRound();
      expect(eventCount(pod.events, "error")).toBe(1);
      expect(eventCount(pod.events, "roundAdvanced")).toBe(0);

      // No player acts and no view is read: the host's own retry heals the save.
      await vi.advanceTimersByTimeAsync(10_000);
      await settle(pod.priv);
      await settle(pod.priv);
      expect((pod.priv as unknown as { resultState: { kind: string } }).resultState.kind).toBe("clean");
      expect(eventCount(pod.events, "roundAdvanced")).toBe(1);
      expect(adapter.advanceRound).toHaveBeenCalledOnce();
      // The advance's own continuation: the next round's pairings, and one
      // launch to every seat of each open pairing.
      expect(adapter.generatePairings).toHaveBeenCalledOnce();
      expect([...pod.sessions.values()].map((session) => countOf(session, "draft_match_start")))
        .toEqual([1, 1, 1, 1, 1, 1, 1]);
      expect(eventCount(pod.events, "matchStart")).toBe(1);
      expect(eventCount(pod.events, "pairingsGenerated")).toBe(1);
      // The heal's own delivery of the committed views, then the pairings' own.
      expect(eventCount(pod.events, "viewUpdated")).toBe(3);
      expect([...pod.sessions.values()].map((session) => countOf(session, "draft_state_update")))
        .toEqual([2, 2, 2, 2, 2, 2, 2]);
      await pod.host.dispose();
    });

    it("announces a round advance once when no save failed", async () => {
      const advanceRound = vi.fn(async () => simpleDraftingView({ status: "Pairing" }));
      const pod = owedPod({ adapter: { advanceRound } });
      await pod.host.advanceRound();
      await settle(pod.priv);
      expect(eventCount(pod.events, "roundAdvanced")).toBe(1);

      await pod.host.getHostView();
      await settle(pod.priv);
      expect(eventCount(pod.events, "roundAdvanced")).toBe(1);
      expect(pod.priv.owed.has("event:roundAdvanced")).toBe(false);
      expect(advanceRound).toHaveBeenCalledOnce();
      await pod.host.dispose();
    });

    /** `overrideMatchResult` after a failed pause save, against the same call with no failure. */
    async function overrideAfter(failedSave: boolean) {
      const pod = owedPod({
        adapter: { reportMatchResult: vi.fn(async () => simpleDraftingView()) },
      });
      if (failedSave) {
        saveDraftHostSession.mockRejectedValueOnce(new Error("pause save failed"));
        pod.host.requestPause();
        await settle(pod.priv);
      }
      await pod.host.overrideMatchResult("match-1", 0);
      await settle(pod.priv);
      return pod;
    }

    it("sends each seat the control count of views when a heal is followed by a live broadcast", async () => {
      const control = await overrideAfter(false);
      const healed = await overrideAfter(true);
      for (const seat of [1, 2]) {
        expect(countOf(healed.sessions.get(seat)!, "draft_state_update"))
          .toBe(countOf(control.sessions.get(seat)!, "draft_state_update"));
      }
      expect(countOf(control.sessions.get(1)!, "draft_state_update")).toBeGreaterThan(0);
      expect(eventCount(healed.events, "viewUpdated")).toBe(eventCount(control.events, "viewUpdated"));
      await control.host.dispose();
      await healed.host.dispose();
    });

    it("sends a reconnecting seat's heal and the live broadcast as one view to the other guest", async () => {
      vi.useFakeTimers();
      const pod = owedPod();
      const other = pod.sessions.get(2)!;
      pod.priv.guestSessions.delete(1);
      (pod.priv as unknown as { disconnectedSeats: Map<number, unknown> }).disconnectedSeats
        .set(1, { deadlineAt: Date.now() + 60_000, timer: null });
      saveDraftHostSession.mockRejectedValueOnce(new Error("pause save failed"));
      pod.host.requestPause();
      await settle(pod.priv);
      const returning = fakeSession();
      const priv = pod.priv as unknown as {
        handleReconnect: (s: unknown, t: string) => Promise<void>;
        enqueueAuthoritativeMutation: (run: () => Promise<void>) => Promise<void>;
      };
      await priv.enqueueAuthoritativeMutation(() => priv.handleReconnect(returning, "t1"));
      await settle(pod.priv);
      expect(countOf(returning, "draft_reconnect_ack")).toBe(1);
      expect(countOf(other, "draft_state_update")).toBe(1);
      expect(countOf(other, "draft_paused")).toBe(1);
      await pod.host.dispose();
    });

    /** A host method a test reaches through the private-state cast. */
    type OwedInternals = OwedHost & {
      recordOwed: (entry: Record<string, unknown>) => void;
      requestOwedDrain: () => void;
      resumeInstallationTimers: () => void;
      emit: (event: DraftHostEvent) => void;
      handleReconnect: (session: unknown, token: string) => Promise<void>;
      acceptMatchSettlement: (seat: number, settlement: unknown) => Promise<void>;
      procedure: unknown;
      paused: boolean;
      matchBindings: Map<string, unknown>;
    };
    const internals = (pod: { priv: OwedHost }) => pod.priv as OwedInternals;

    it("drops a reconnected seat's owed disconnect instead of announcing it", async () => {
      vi.useFakeTimers();
      const pod = await retainedDisconnectPod();
      const returning = fakeSession();
      // With the drain held off, the retraction alone is what removes the entry.
      const drain = disableDrain(pod.host);
      expect(pod.priv.owed.has("disconnect:1")).toBe(true);
      await internals(pod).handleReconnect(returning, "t1");
      expect(countOf(returning, "draft_reconnect_ack")).toBe(1);
      expect(pod.priv.owed.has("disconnect:1")).toBe(false);
      drain.mockRestore();
      internals(pod).requestOwedDrain();
      await settle(pod.priv);
      expect(eventCount(pod.events, "seatDisconnected")).toBe(0);
      await pod.host.dispose();
    });

    describe("a reconnect completes once", () => {
      type ReconnectInternals = OwedInternals & {
        disconnectedSeats: Map<number, { deadlineAt: number }>;
        expiredDisconnectedSeats: Set<number>;
      };
      const seatRecords = (pod: ReturnType<typeof owedPod>) => pod.priv as ReconnectInternals;
      const graceOf = (pod: ReturnType<typeof owedPod>) => seatRecords(pod).disconnectedSeats.get(1);
      const guest = (pod: ReturnType<typeof owedPod>, seat: number) => pod.sessions.get(seat)!;
      /** Reconnects a seat inside the host's mutation queue. */
      const reconnectSeat = (pod: ReturnType<typeof owedPod>, session: OwedSession, seat = 1) =>
        inQueue(pod as never, () => internals(pod).handleReconnect(session, `t${seat}`));
      const flushMicrotasks = async () => {
        for (let i = 0; i < 12; i++) await vi.advanceTimersByTimeAsync(0);
      };
      const reachDeadline = async (pod: ReturnType<typeof owedPod>) => {
        await vi.advanceTimersByTimeAsync(graceOf(pod)!.deadlineAt - Date.now() - 10);
      };
      /** A pod whose named seats have dropped and been announced. */
      async function awayPod(options: Parameters<typeof owedPod>[0] = {}, away: number[] = [1]) {
        vi.useFakeTimers();
        const pod = owedPod(options);
        for (const seat of away) pod.priv.handleGuestDisconnect(seat);
        await settle(pod.priv);
        // Reach guard: each outage was announced once, before any reconnect.
        expect(eventCount(pod.events, "seatDisconnected")).toBe(away.length);
        for (const session of pod.sessions.values()) session.sent.length = 0;
        return pod;
      }
      const matchPod = (podSize = 4, away: number[] = [1]) =>
        awayPod({ podSize, adapter: roundFlowEngine(podSize, { status: "MatchInProgress" }) }, away);
      /** A session whose end runs the host's own disconnect, as the host room wires it. */
      function closableSession(pod: ReturnType<typeof owedPod>) {
        const session = fakeSession();
        let watcher: () => void = () => {};
        session.onDisconnect.mockImplementation((callback: () => void) => {
          watcher = callback;
          return vi.fn();
        });
        const end = () => {
          watcher();
          pod.priv.handleGuestDisconnect(1);
        };
        return { session, end };
      }

      it("still announces an owed disconnect after a reconnect whose second save fails", async () => {
        vi.useFakeTimers();
        const pod = await retainedDisconnectPod();
        // The flush and the tentative save land; the save before the acknowledgement does not.
        saveDraftHostSession
          .mockResolvedValueOnce(undefined)
          .mockResolvedValueOnce(undefined)
          .mockRejectedValueOnce(new Error("handoff save failed"));
        const returning = fakeSession();
        await reconnectSeat(pod, returning);
        await settle(pod.priv);
        expect(returning.close).toHaveBeenCalledWith("Reconnect failed");
        expect(countOf(returning, "draft_reconnect_ack")).toBe(0);
        expect(eventCount(pod.events, "seatDisconnected")).toBe(1);
        expect(countOf(guest(pod, 2), "draft_paused")).toBe(1);
        expect(pod.priv.paused).toBe(true);
        await pod.host.dispose();
      });

      it("expires a seat whose deadline passes while its failed reconnect is compensated", async () => {
        const pod = await awayPod();
        await reachDeadline(pod);
        let release!: () => void;
        const held = new Promise<void>((resolve) => { release = resolve; });
        pod.priv.adapter.setSeatConnected!.mockImplementation(async (_seat: number, connected: boolean) => {
          if (!connected) await held;
          return simpleDraftingView();
        });
        saveDraftHostSession
          .mockResolvedValueOnce(undefined)
          .mockRejectedValueOnce(new Error("handoff save failed"));
        const running = reconnectSeat(pod, fakeSession());
        await flushMicrotasks();
        // Reach guard: the compensation is running.
        expect(pod.priv.adapter.setSeatConnected!.mock.calls.at(-1)).toEqual([1, false]);
        await vi.advanceTimersByTimeAsync(50);
        release();
        await running;
        await settle(pod.priv);
        expect(eventCount(pod.events, "seatKicked")).toBe(1);
        expect(seatRecords(pod).expiredDisconnectedSeats.has(1)).toBe(true);
        await pod.host.dispose();
      });

      it("releases a lobby seat whose deadline passes while its reconnect save fails", async () => {
        vi.useFakeTimers();
        const pod = owedPod();
        pod.priv.draftStarted = false;
        pod.priv.handleGuestDisconnect(1);
        await settle(pod.priv);
        await reachDeadline(pod);
        let fail!: (error: Error) => void;
        saveDraftHostSession
          .mockResolvedValueOnce(undefined)
          .mockImplementationOnce(() => new Promise<void>((_resolve, reject) => { fail = reject; }));
        const running = reconnectSeat(pod, fakeSession());
        await flushMicrotasks();
        await vi.advanceTimersByTimeAsync(50);
        fail(new Error("handoff save failed"));
        await running;
        await settle(pod.priv);
        expect(pod.priv.seatTokens.has(1)).toBe(false);
        expect(seatRecords(pod).expiredDisconnectedSeats.has(1)).toBe(false);
        await pod.host.dispose();
      });

      it("admits a reconnect whose deadline passes while its last save runs, and never expires the seat", async () => {
        const pod = await awayPod();
        await reachDeadline(pod);
        saveDraftHostSession.mockResolvedValueOnce(undefined);
        const release = holdNextSave();
        const returning = fakeSession();
        const running = reconnectSeat(pod, returning);
        await flushMicrotasks();
        await vi.advanceTimersByTimeAsync(50);
        // Reach guard: the deadline passed while the save was still open.
        expect(countOf(returning, "draft_reconnect_ack")).toBe(0);
        release();
        await running;
        await settle(pod.priv);
        expect(countOf(returning, "draft_reconnect_ack")).toBe(1);
        expect(eventCount(pod.events, "seatReconnected")).toBe(1);
        expect(eventCount(pod.events, "seatKicked")).toBe(0);
        expect(seatRecords(pod).expiredDisconnectedSeats.has(1)).toBe(false);
        await pod.host.dispose();
      });

      it("admits a reconnect whose deadline passes while its view is read, and drops the expiry it queued", async () => {
        const pod = await awayPod();
        await reachDeadline(pod);
        let release!: () => void;
        const held = new Promise<void>((resolve) => { release = resolve; });
        pod.priv.adapter.getViewForSeat!.mockImplementationOnce(async () => {
          await held;
          return simpleDraftingView();
        });
        const spied = pod.host as unknown as Record<string, (...args: never[]) => unknown>;
        const queued = vi.spyOn(spied, "runDetachedMutation");
        const expire = vi.spyOn(spied, "expireReconnectGrace");
        const returning = fakeSession();
        const running = reconnectSeat(pod, returning);
        await flushMicrotasks();
        await vi.advanceTimersByTimeAsync(50);
        // Reach guard: the gate was open at the deadline, so the timer queued the expiry.
        expect(queued.mock.calls.map(([label]) => label)).toEqual(["reconnect grace expiry"]);
        expect(countOf(returning, "draft_reconnect_ack")).toBe(0);
        release();
        await running;
        await settle(pod.priv);
        expect(countOf(returning, "draft_reconnect_ack")).toBe(1);
        expect(expire).not.toHaveBeenCalled();
        expect(eventCount(pod.events, "seatKicked")).toBe(0);
        expect(pod.priv.paused).toBe(false);
        await pod.host.dispose();
      });

      it("announces nothing twice when the session ends before its acknowledgement", async () => {
        const pod = await awayPod();
        const deadlineAt = graceOf(pod)!.deadlineAt;
        const { session, end } = closableSession(pod);
        saveDraftHostSession.mockResolvedValueOnce(undefined);
        const release = holdNextSave();
        const running = reconnectSeat(pod, session);
        await flushMicrotasks();
        end();
        release();
        await running;
        await settle(pod.priv);
        expect(countOf(session, "draft_reconnect_ack")).toBe(0);
        expect(eventCount(pod.events, "seatDisconnected")).toBe(1);
        expect(graceOf(pod)?.deadlineAt).toBe(deadlineAt);
        await pod.host.dispose();
      });

      it("keeps the outage of a session that ends while its acknowledgement is sent, and admits the next one once", async () => {
        const pod = await awayPod();
        const deadlineAt = graceOf(pod)!.deadlineAt;
        const { session, end } = closableSession(pod);
        session.send.mockImplementation(async (message: DraftP2PMessage) => {
          session.sent.push(message);
          if (message.type === "draft_reconnect_ack") end();
        });
        await reconnectSeat(pod, session);
        await settle(pod.priv);
        expect(countOf(session, "draft_reconnect_ack")).toBe(1);
        expect(eventCount(pod.events, "seatDisconnected")).toBe(1);
        expect(eventCount(pod.events, "seatReconnected")).toBe(0);
        expect(graceOf(pod)?.deadlineAt).toBe(deadlineAt);
        expect(pod.priv.guestSessions.has(1)).toBe(false);
        expect(pod.priv.adapter.setSeatConnected!.mock.calls.at(-1)).toEqual([1, false]);

        const next = fakeSession();
        await reconnectSeat(pod, next);
        await settle(pod.priv);
        expect(countOf(next, "draft_reconnect_ack")).toBe(1);
        expect(eventCount(pod.events, "seatReconnected")).toBe(1);
        expect(countOf(guest(pod, 2), "draft_resumed")).toBe(1);
        await pod.host.dispose();
      });

      it("opens a new outage for a session that ends while its reconnect is published", async () => {
        const pod = await awayPod();
        const deadlineAt = graceOf(pod)!.deadlineAt;
        const { session, end } = closableSession(pod);
        session.send.mockImplementation(async (message: DraftP2PMessage) => {
          session.sent.push(message);
          if (message.type === "draft_state_update") end();
        });
        await reconnectSeat(pod, session);
        await settle(pod.priv);
        // Reach guard: the reconnect had committed when the session ended.
        expect(eventCount(pod.events, "seatReconnected")).toBe(1);
        expect(eventCount(pod.events, "seatDisconnected")).toBe(2);
        expect(graceOf(pod)?.deadlineAt).toBe(deadlineAt);
        expect(pod.priv.paused).toBe(true);
        // The pod never resumed: the seat was gone again before its pause was reconciled.
        expect(countOf(guest(pod, 2), "draft_resumed")).toBe(0);
        expect(pod.priv.owed.size).toBe(0);
        await pod.host.dispose();
      });

      it("refuses a reconnect whose match start cannot be saved, and completes the next one once", async () => {
        const pod = await matchPod(6, [1, 3]);
        const refused = fakeSession();
        // The tentative and the handoff save land; the match start's does not.
        saveDraftHostSession
          .mockResolvedValueOnce(undefined)
          .mockResolvedValueOnce(undefined)
          .mockRejectedValueOnce(new Error("launch save failed"));
        await reconnectSeat(pod, refused);
        await settle(pod.priv);
        expect(refused.sent).toEqual([]);
        expect(refused.close).toHaveBeenCalledWith("Reconnect failed");
        // Reach guard: the save that failed was the match start's.
        expect(pod.events).toContainEqual({ type: "error", message: "Failed to launch matches: launch save failed" });
        for (const seat of [2, 4, 5]) {
          expect(countOf(guest(pod, seat), "draft_lobby_update")).toBe(0);
          expect(countOf(guest(pod, seat), "draft_paused")).toBe(0);
        }
        expect(eventCount(pod.events, "seatReconnected")).toBe(0);
        expect(eventCount(pod.events, "seatDisconnected")).toBe(2);

        const returning = fakeSession();
        await reconnectSeat(pod, returning);
        await settle(pod.priv);
        expect(countOf(returning, "draft_reconnect_ack")).toBe(1);
        expect(countOf(returning, "draft_match_start")).toBe(1);
        // Seat 3 is still away: the returning seat is told the standing pause, and nobody else again.
        expect(countOf(returning, "draft_paused")).toBe(1);
        for (const seat of [2, 4, 5]) {
          expect(countOf(guest(pod, seat), "draft_lobby_update")).toBe(1);
          expect(countOf(guest(pod, seat), "draft_paused")).toBe(0);
        }
        expect(eventCount(pod.events, "seatReconnected")).toBe(1);
        expect(eventCount(pod.events, "matchStart")).toBe(1);
        expect(pod.priv.owed.size).toBe(0);
        await pod.host.dispose();
      });

      it("sends nothing after a match start save finds the record owned by another host", async () => {
        const pod = await matchPod(6, [1, 3]);
        const returning = fakeSession();
        const conflict = Object.assign(new Error("record taken"), { name: "DraftHostRecordConflictError" });
        saveDraftHostSession
          .mockResolvedValueOnce(undefined)
          .mockResolvedValueOnce(undefined)
          .mockRejectedValueOnce(conflict);
        await reconnectSeat(pod, returning);
        await settle(pod.priv);
        // Reach guard: the conflict blocked the host.
        expect(pod.host.installationBlocked).toBe(true);
        expect(returning.sent).toEqual([]);
        expect(returning.close).toHaveBeenCalledWith("Reconnect failed");
        for (const seat of [2, 4, 5]) expect(guest(pod, seat).sent).toEqual([]);
        await pod.host.dispose();
      });

      it.each(["transient", "conflict"] as const)(
        "holds back what a committed reconnect publishes while a save is open, and %s failure of that save",
        async (failure) => {
          const pod = await matchPod(6, [1, 3]);
          const returning = fakeSession();
          let fail!: (error: Error) => void;
          let overlap: Promise<void> = Promise.resolve();
          // The match start's save raises a persist outside the queue, whose own save stays open.
          saveDraftHostSession
            .mockResolvedValueOnce(undefined)
            .mockResolvedValueOnce(undefined)
            .mockImplementationOnce(() => {
              overlap = pod.priv.persistSessionStrict();
              overlap.catch(() => {});
              return Promise.resolve();
            })
            .mockImplementationOnce(() => new Promise<void>((_resolve, reject) => { fail = reject; }));
          await reconnectSeat(pod, returning);
          // Reach guard: the reconnect committed while that save was open.
          expect(countOf(returning, "draft_reconnect_ack")).toBe(1);
          expect(graceOf(pod)).toBeUndefined();
          const published = () => ({
            returning: typesOf(returning).slice(1).sort(),
            others: [2, 4, 5].map((seat) => typesOf(guest(pod, seat)).sort()),
          });
          const nothing = { returning: [], others: [[], [], []] };
          expect(published()).toEqual(nothing);

          fail(failure === "conflict"
            ? Object.assign(new Error("record taken"), { name: "DraftHostRecordConflictError" })
            : new Error("save failed"));
          await overlap.catch(() => {});
          await settle(pod.priv);
          expect(published()).toEqual(nothing);

          await vi.advanceTimersByTimeAsync(1_000);
          await settle(pod.priv);
          const healed = failure === "transient" ? 1 : 0;
          for (const type of ["draft_lobby_update", "draft_match_start", "draft_paused"] as const) {
            expect([type, countOf(returning, type)]).toEqual([type, healed]);
          }
          for (const seat of [1, 2, 4, 5]) {
            const session = seat === 1 ? returning : guest(pod, seat);
            expect(countOf(session, "draft_lobby_update")).toBe(healed);
            // The heal pass publishes its own views too.
            expect(countOf(session, "draft_state_update") > 0).toBe(failure === "transient");
          }
          expect(returning.close).not.toHaveBeenCalled();
          await pod.host.dispose();
        },
      );

      it("refuses a reconnect whose match start cannot be built, and delivers it once with the next one", async () => {
        const pod = await matchPod();
        pod.priv.adapter.boosterPackPoolForGame!.mockRejectedValueOnce(new Error("pool failed"));
        const refused = fakeSession();
        await reconnectSeat(pod, refused);
        await settle(pod.priv);
        expect(refused.sent).toEqual([]);
        expect(refused.close).toHaveBeenCalledWith("Reconnect failed");
        expect(pod.events).toContainEqual({ type: "error", message: "Failed to launch matches: pool failed" });

        const returning = fakeSession();
        await reconnectSeat(pod, returning);
        await settle(pod.priv);
        // Healthy host traffic afterwards repeats nothing.
        await pod.priv.persistSessionStrict();
        await settle(pod.priv);
        expect(countOf(returning, "draft_reconnect_ack")).toBe(1);
        expect(countOf(returning, "draft_match_start")).toBe(1);
        expect(returning.close).not.toHaveBeenCalled();
        expect(eventCount(pod.events, "seatReconnected")).toBe(1);
        expect(eventCount(pod.events, "seatDisconnected")).toBe(1);
        await pod.host.dispose();
      });

      it("publishes nothing from a host retired while the acknowledgement is sent", async () => {
        const pod = await awayPod({ podSize: 4 }, [1, 3]);
        const returning = fakeSession();
        returning.send.mockImplementation(async (message: DraftP2PMessage) => {
          returning.sent.push(message);
          if (message.type === "draft_reconnect_ack") pod.host.retireInstallation();
        });
        await reconnectSeat(pod, returning);
        // Reach guard: the acknowledgement was sent, then the host was retired.
        expect(pod.host.installationBlocked).toBe(true);
        expect(returning.sent.map((message) => message.type)).toEqual(["draft_reconnect_ack"]);
        expect(guest(pod, 2).sent).toEqual([]);
        await pod.host.dispose();
      });

      it.each([
        ["retireInstallation", "the match start's build"],
        ["retireInstallation", "the match start's save"],
        ["blockInstallation", "the match start's save"],
        ["retireInstallation", "the workspace's save"],
        ["retireInstallation", "a lobby's last save"],
      ] as const)("refuses a reconnect when %s runs during %s", async (end, during) => {
        const inMatch = during.startsWith("the match start");
        const lobby = during === "a lobby's last save";
        const pod = await (inMatch ? matchPod() : awayPod());
        if (lobby) {
          pod.priv.draftStarted = false;
          internals(pod).procedure = draftProcedureFixture({ pod_size: 3, human_seats: 3 });
        }
        const ended = vi.fn(async () => pod.host[end]());
        if (during === "the match start's build") {
          pod.priv.adapter.boosterPackPoolForGame!.mockImplementationOnce(async () => {
            await ended();
            return null;
          });
        } else {
          // The tentative save lands, and outside a lobby the handoff save does too.
          saveDraftHostSession.mockResolvedValueOnce(undefined);
          if (!lobby) saveDraftHostSession.mockResolvedValueOnce(undefined);
          saveDraftHostSession.mockImplementationOnce(ended);
        }
        if (during === "the workspace's save") {
          Reflect.get(pod.host, "perSeatWorkspaceSnapshots").set(1, { schemaVersion: 1 });
        }
        const returning = fakeSession();
        await reconnectSeat(pod, returning);
        // Reach guard: the host lost its installation during that await.
        expect(ended).toHaveBeenCalledOnce();
        expect(pod.host.installationBlocked).toBe(true);
        expect(returning.sent).toEqual([]);
        expect(returning.close).toHaveBeenCalledWith("Reconnect failed");
        expect(guest(pod, 2).sent).toEqual([]);
        await pod.host.dispose();
      });

      it("keeps an expired seat's outage when the engine rejects the expiry, and publishes it once", async () => {
        const pod = await awayPod();
        const outageDuringCall: boolean[] = [];
        pod.priv.adapter.setSeatConnected!.mockImplementationOnce(async () => {
          outageDuringCall.push(seatRecords(pod).expiredDisconnectedSeats.has(1));
          throw new Error("engine rejected");
        });
        await reachDeadline(pod);
        await vi.advanceTimersByTimeAsync(50);
        await settle(pod.priv);
        // Reach guard: the expiry was reported as failed, then told to the engine again.
        expect(pod.events).toContainEqual({
          type: "error", message: "reconnect grace expiry did not commit: engine rejected",
        });
        expect(outageDuringCall).toEqual([true]);
        expect(eventCount(pod.events, "seatKicked")).toBe(1);
        expect(seatRecords(pod).expiredDisconnectedSeats.has(1)).toBe(true);
        expect(saveDraftHostSession.mock.calls.at(-1)![1]).toMatchObject({ expiredDisconnectedSeats: [1] });

        // Another seat's drop and return leaves the pod paused for the expired one.
        pod.priv.handleGuestDisconnect(2);
        await settle(pod.priv);
        await reconnectSeat(pod, fakeSession(), 2);
        await settle(pod.priv);
        // Reach guard: the other seat did return.
        expect(eventCount(pod.events, "seatReconnected")).toBe(1);
        expect(pod.priv.paused).toBe(true);
        expect(eventCount(pod.events, "draftResumed")).toBe(0);
        expect(eventCount(pod.events, "seatKicked")).toBe(1);
        await pod.host.dispose();
      });

      it.each([
        ["nothing else wrong", false],
        ["a heal pass owed and every view read failing", true],
      ] as const)("tries a permanently rejected expiry twice and then waits, with %s", async (_state, healOwed) => {
        const pod = await awayPod();
        const rejecting = (message: string) => async () => {
          await new Promise<void>((resolve) => setTimeout(resolve, 1));
          throw new Error(message);
        };
        if (healOwed) {
          pod.priv.adapter.getViewForSeat!.mockImplementation(rejecting("view refused"));
          saveDraftHostSession.mockRejectedValueOnce(new Error("save failed"));
          await pod.priv.persistSessionStrict().catch(() => {});
          await vi.advanceTimersByTimeAsync(2_000);
          // Reach guard: the save healed, and the pass that follows it could not read a view.
          expect(pod.events).toContainEqual({ type: "error", message: "heal continuation did not commit: view refused" });
          expect(Reflect.get(pod.host, "healContinuation")).toBe("owed");
        }
        const tellEngine = pod.priv.adapter.setSeatConnected!;
        tellEngine.mockClear();
        tellEngine.mockImplementation(rejecting("engine rejected"));
        await reachDeadline(pod);
        await vi.advanceTimersByTimeAsync(500);
        expect(seatRecords(pod).expiredDisconnectedSeats.has(1)).toBe(true);
        expect(tellEngine.mock.calls).toEqual([[1, false], [1, false]]);
        await vi.advanceTimersByTimeAsync(5_000);
        expect(tellEngine).toHaveBeenCalledTimes(2);
        expect(eventCount(pod.events, "seatKicked")).toBe(0);
        expect(pod.priv.paused).toBe(true);

        // Once the engine answers again, the next save publishes the expiry, once.
        tellEngine.mockImplementation(async () => simpleDraftingView());
        pod.priv.adapter.getViewForSeat!.mockImplementation(async () => simpleDraftingView());
        await pod.priv.persistSessionStrict();
        await settle(pod.priv);
        expect(eventCount(pod.events, "seatKicked")).toBe(1);
        expect(tellEngine).toHaveBeenCalledTimes(3);
        await pod.host.dispose();
      });

      it.each([
        ["another seat's refused reconnect", false],
        ["another seat's drop during a mutation", true],
      ] as const)("stops retrying a dead engine after %s, and publishes once it answers", async (_trigger, drops) => {
        const pod = await awayPod();
        const rejecting = (message: string) => async () => {
          await new Promise<void>((resolve) => setTimeout(resolve, 1));
          throw new Error(message);
        };
        const readView = pod.priv.adapter.getViewForSeat!;
        const tellEngine = pod.priv.adapter.setSeatConnected!;
        readView.mockImplementation(rejecting("view refused"));
        saveDraftHostSession.mockRejectedValueOnce(new Error("save failed"));
        await pod.priv.persistSessionStrict().catch(() => {});
        await vi.advanceTimersByTimeAsync(2_000);
        // Reach guard: the save healed, and the pass that follows it is still owed.
        expect(Reflect.get(pod.host, "healContinuation")).toBe("owed");
        tellEngine.mockImplementation(rejecting("engine rejected"));
        await reachDeadline(pod);
        await vi.advanceTimersByTimeAsync(100);
        // Reach guard: the expiry was rejected and stays owed.
        expect(pod.priv.owed.has("graceExpired:1")).toBe(true);

        if (drops) {
          const running = inQueue(pod as never, () => new Promise<void>((resolve) => setTimeout(resolve, 20)));
          pod.priv.handleGuestDisconnect(2);
          await vi.advanceTimersByTimeAsync(20);
          await running;
        } else {
          const refused = fakeSession();
          void reconnectSeat(pod, refused, 2);
          await vi.advanceTimersByTimeAsync(20);
          expect(countOf(refused, "draft_reconnect_rejected")).toBe(1);
        }
        await vi.advanceTimersByTimeAsync(100);
        const calls = () => tellEngine.mock.calls.length + readView.mock.calls.length;
        const settledAt = calls();
        await vi.advanceTimersByTimeAsync(1_000);
        expect(calls()).toBe(settledAt);
        expect(eventCount(pod.events, "seatKicked")).toBe(0);

        tellEngine.mockImplementation(async () => simpleDraftingView());
        readView.mockImplementation(async () => simpleDraftingView());
        await pod.priv.persistSessionStrict();
        await settle(pod.priv);
        expect(eventCount(pod.events, "seatKicked")).toBe(1);
        expect(eventCount(pod.events, "seatDisconnected")).toBe(drops ? 2 : 1);
        expect(pod.priv.owed.size).toBe(0);
        await pod.host.dispose();
      });

      it.each([
        ["the last absent seat returns", []],
        ["the host pauses the pod", [DraftPauseReason.PausedByHost]],
      ] as const)("tells a returning seat the pause as it stands once its save lands, when meanwhile %s", async (change, told) => {
        const pod = await awayPod({ podSize: 4 }, [1, 3]);
        const returning = fakeSession();
        let release!: () => void;
        let overlap: Promise<void> = Promise.resolve();
        // The handoff save raises a persist outside the queue, whose own save stays open.
        saveDraftHostSession
          .mockResolvedValueOnce(undefined)
          .mockImplementationOnce(() => {
            overlap = pod.priv.persistSessionStrict();
            return Promise.resolve();
          })
          .mockImplementationOnce(() => new Promise<void>((resolve) => { release = resolve; }));
        await reconnectSeat(pod, returning);
        // Reach guard: the reconnect committed, and its standing pause is owed.
        expect(typesOf(returning)).toEqual(["draft_reconnect_ack"]);
        expect(pod.priv.owed.has("seatMessage:1:pause")).toBe(true);

        // Queued ahead of the drain that the finished save asks for.
        const other = fakeSession();
        const queued = change === "the host pauses the pod"
          ? Promise.resolve(pod.host.requestPause())
          : reconnectSeat(pod, other, 3);
        release();
        await overlap;
        await queued;
        await settle(pod.priv);
        expect(returning.sent.flatMap((message) => (message.type === "draft_paused" ? [message.reason] : []))).toEqual(told);
        expect(countOf(returning, "draft_resumed")).toBe(told.length === 0 ? 1 : 0);
        expect(pod.priv.owed.size).toBe(0);
        await pod.host.dispose();
      });

      it("sends a returning seat no match start for a match of its round that is over", async () => {
        const pod = await matchPod();
        const first = fakeSession();
        await reconnectSeat(pod, first);
        await settle(pod.priv);
        // Reach guard: the match start was built, saved and sent while the match was open.
        expect(countOf(first, "draft_match_start")).toBe(1);
        await pod.host.overrideMatchResult("r1-t0", 0);
        pod.priv.handleGuestDisconnect(1);
        await settle(pod.priv);

        const returning = fakeSession();
        await reconnectSeat(pod, returning);
        await settle(pod.priv);
        expect(countOf(returning, "draft_reconnect_ack")).toBe(1);
        expect(countOf(returning, "draft_match_start")).toBe(0);
        // The returning seat has the view; the lobby update is for the others.
        expect(countOf(returning, "draft_lobby_update")).toBe(0);
        await pod.host.dispose();
      });
    });

    it("keeps an owed pause and lobby update across a compensated failed leave", async () => {
      vi.useFakeTimers();
      const pod = owedPod();
      const drain = disableDrain(pod.host);
      let overlap: Promise<void> = Promise.resolve();
      saveDraftHostSession.mockImplementationOnce(() => {
        overlap = pod.priv.persistSessionStrict();
        return Promise.resolve();
      });
      const release = holdNextSave();
      pod.host.requestPause();
      await settle(pod.priv);
      pod.priv.syncLobbyToGuests();
      expect(pod.priv.owed.has("pause")).toBe(true);
      expect(pod.priv.owed.has("lobby")).toBe(true);
      release();
      await overlap;

      saveDraftHostSession.mockRejectedValueOnce(new Error("leave save failed"));
      await expect(
        pod.priv.handleGuestMessage(1, leaveMessage("t1"), pod.sessions.get(1)),
      ).rejects.toThrow("leave save failed");
      // The compensation discarded the leave and nothing else.
      expect(pod.priv.owed.has("pause")).toBe(true);
      expect(pod.priv.owed.has("lobby")).toBe(true);

      drain.mockRestore();
      internals(pod).requestOwedDrain();
      await settle(pod.priv);
      for (const session of pod.sessions.values()) {
        expect(countOf(session, "draft_paused")).toBe(1);
        expect(countOf(session, "draft_lobby_update")).toBe(1);
      }
      await pod.host.dispose();
    });

    it("discards an entry recorded under an earlier engine epoch without delivering it", async () => {
      const pod = owedPod();
      internals(pod).recordOwed({
        kind: "lobby",
        epoch: (pod.priv as unknown as { engineEpoch: number }).engineEpoch - 1,
      });
      expect(pod.priv.owed.has("lobby")).toBe(true);
      internals(pod).requestOwedDrain();
      await settle(pod.priv);
      expect(pod.priv.owed.has("lobby")).toBe(false);
      for (const session of pod.sessions.values()) expect(countOf(session, "draft_lobby_update")).toBe(0);
      await pod.host.dispose();
    });

    it("delivers nothing from a disposed host and leaves its ledger empty", async () => {
      const pod = owedPod();
      internals(pod).recordOwed({ kind: "lobby", epoch: 0 });
      pod.priv.recordViews();
      expect(pod.priv.owed.size).toBeGreaterThan(0);
      const disposing = pod.host.dispose();
      expect(pod.priv.owed.size).toBe(0);
      internals(pod).resumeInstallationTimers();
      pod.priv.handleGuestDisconnect(1);
      await disposing;
      await settle(pod.priv);
      for (const session of pod.sessions.values()) expect(session.send).not.toHaveBeenCalled();
    });

    it("skips the entries a drain had already snapshotted once the host is retired", async () => {
      const pod = owedPod();
      const first = pod.sessions.get(1)!;
      let releaseSend!: () => void;
      first.send.mockImplementationOnce(async (message: DraftP2PMessage) => {
        first.sent.push(message);
        await new Promise<void>((resolve) => { releaseSend = resolve; });
      });
      pod.priv.recordViews();
      internals(pod).recordOwed({ kind: "lobby", epoch: 0 });
      internals(pod).requestOwedDrain();
      await vi.waitFor(() => expect(first.send).toHaveBeenCalled());
      pod.host.retireInstallation();
      releaseSend();
      await settle(pod.priv);
      for (const session of pod.sessions.values()) expect(countOf(session, "draft_lobby_update")).toBe(0);
      expect(pod.priv.owed.size).toBe(0);
      await pod.host.dispose();
    });

    it("runs one drain when two triggers arrive in the same tick with two entries owed", async () => {
      vi.useFakeTimers();
      const pod = owedPod();
      const drain = vi.spyOn(pod.host as unknown as { drainOwed: () => Promise<void> }, "drainOwed");
      pod.priv.recordViews();
      internals(pod).recordOwed({ kind: "lobby", epoch: 0 });
      pod.priv.handleGuestDisconnect(1);
      internals(pod).resumeInstallationTimers();
      await settle(pod.priv);
      expect(drain).toHaveBeenCalledTimes(1);
      const other = pod.sessions.get(2)!;
      expect(countOf(other, "draft_state_update")).toBeGreaterThanOrEqual(1);
      expect(countOf(other, "draft_lobby_update")).toBe(1);
      await pod.host.dispose();
    });

    it("delivers owed entries in the order they were first recorded", async () => {
      const pod = owedPod();
      const releaseSave = holdNextSave();
      const overlap = pod.priv.persistSessionStrict();
      pod.priv.syncLobbyToGuests();
      pod.priv.recordViews();
      pod.priv.syncLobbyToGuests();
      releaseSave();
      await overlap;
      await settle(pod.priv);
      for (const session of pod.sessions.values()) {
        expect(typesOf(session).filter((t) => t === "draft_lobby_update" || t === "draft_state_update"))
          .toEqual(["draft_lobby_update", "draft_state_update"]);
      }
      await pod.host.dispose();
    });

    it("delivers the owner projection and acknowledgement before the views of a deck retry", async () => {
      const completeView = (status: string) => simpleDraftingView({
        status,
        seats: [0, 1, 2].map((seat) => ({
          seat_index: seat, display_name: `S${seat}`, is_bot: false, connected: true,
          has_submitted_deck: true, pick_status: "Pending", active_pack_count: 0,
          drafted_card_count: 0, face_up_draft_cards: [],
        })),
      });
      const adapter = () => ({
        getViewForSeat: vi.fn(async () => completeView("Complete")),
        submitDeckForSeat: vi.fn(async () => ({ ...completeView("Complete"), accepted_deck: undefined })),
      });
      const run = async (failFirst: boolean) => {
        const pod = owedPod({ adapter: adapter() });
        const submitter = pod.sessions.get(1)!;
        if (failFirst) {
          saveDraftHostSession.mockRejectedValueOnce(new Error("deck save failed"));
          pod.priv.handleGuestSessionMessage(1, deckCommand("s1"), submitter);
          await settle(pod.priv);
        }
        const mark = submitter.sent.length;
        pod.priv.handleGuestSessionMessage(1, deckCommand("s1"), submitter);
        await settle(pod.priv);
        return { pod, tail: submitter.sent.slice(mark).map((m) => m.type) };
      };
      const control = await run(false);
      const retried = await run(true);
      expect(control.tail).toEqual(["draft_state_update", "draft_deck_submit_ack", "draft_state_update"]);
      expect(retried.tail).toEqual(control.tail);
      expect(countOf(retried.pod.sessions.get(2)!, "draft_state_update"))
        .toBe(countOf(control.pod.sessions.get(2)!, "draft_state_update"));
      await control.pod.host.dispose();
      await retried.pod.host.dispose();
    });

    /** A guest pick (or shared-stack decision) after a failed host pick, against the same call with no failure. */
    async function guestDecisionAfter(failedSave: boolean, shared: boolean) {
      const pod = owedPod({
        adapter: { submitSharedStackDecisionForSeat: vi.fn(async () => simpleDraftingView({ pick_number: 2 })) },
      });
      if (failedSave) {
        saveDraftHostSession.mockRejectedValueOnce(new Error("host pick save failed"));
        await expect(pod.host.submitHostPick(["c1"])).rejects.toThrow("host pick save failed");
      } else {
        await pod.host.submitHostPick(["c1"]);
      }
      const picker = pod.sessions.get(1)!;
      const mark = picker.sent.length;
      const bystander = pod.sessions.get(2)!;
      const bystanderMark = bystander.sent.length;
      const hostMark = eventCount(pod.events, "viewUpdated");
      pod.priv.handleGuestSessionMessage(
        1,
        shared
          ? { type: "draft_pile_decision", pile: 0, decision: "Take" }
          : { type: "draft_pick", cardInstanceIds: ["c2"] },
        picker,
      );
      await settle(pod.priv);
      return {
        pod,
        picked: picker.sent.slice(mark).map((m) => m.type),
        bystanderViews: bystander.sent.slice(bystanderMark).filter((m) => m.type === "draft_state_update").length,
        hostViews: eventCount(pod.events, "viewUpdated") - hostMark,
      };
    }

    it.each([["pick", false], ["shared-stack decision", true]])(
      "sends a %s heal and the live broadcast as the control count of views",
      async (_name, shared) => {
        const control = await guestDecisionAfter(false, shared);
        const healed = await guestDecisionAfter(true, shared);
        expect(control.picked[0]).toBe("draft_pick_ack");
        expect(healed.picked).toEqual(control.picked);
        // The decision's own broadcast and the heal's owed views are one delivery, not two.
        expect(healed.bystanderViews).toBe(control.bystanderViews);
        expect(healed.hostViews).toBe(control.hostViews);
        await control.pod.host.dispose();
        await healed.pod.host.dispose();
      },
    );

    it("sends a replacement's own heal and broadcast as the control count of views", async () => {
      const botView = () => simpleDraftingView({
        seats: [
          { seat_index: 0, display_name: "Host", is_bot: false, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
          { seat_index: 1, display_name: "Bot 1", is_bot: true, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
          { seat_index: 2, display_name: "Guest 2", is_bot: false, connected: true, has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 0, face_up_draft_cards: [] },
        ],
      });
      const run = async (failedSave: boolean) => {
        // A bot that has picked owes no pick this step, as the engine counts it.
        let botPicked = false;
        const view = () => {
          const current = botView();
          if (botPicked) current.seats[1]!.active_pack_count = 0;
          return current;
        };
        const replaceSeatWithBot = vi.fn(async () => view());
        const pod = owedPod({
          adapter: {
            replaceSeatWithBot,
            getViewForSeat: vi.fn(async () => view()),
            submitPickForSeat: vi.fn(async () => { botPicked = true; return view(); }),
          },
        });
        internals(pod).procedure = draftProcedureFixture({ pod_size: 3, human_seats: 2 });
        (internals(pod) as unknown as { lobbyMetadata: unknown }).lobbyMetadata = draftLobbyMetadataFixture();
        saveDraftHostSession.mockResolvedValueOnce(undefined);
        if (failedSave) saveDraftHostSession.mockRejectedValueOnce(new Error("bot chain save failed"));
        await pod.host.replaceSeatWithBot(1);
        await settle(pod.priv);
        return { pod, replaceSeatWithBot };
      };
      const control = await run(false);
      const healed = await run(true);
      expect(eventCount(healed.pod.events, "error")).toBe(1);
      expect(eventCount(control.pod.events, "error")).toBe(0);
      expect(countOf(healed.pod.sessions.get(2)!, "draft_state_update"))
        .toBe(countOf(control.pod.sessions.get(2)!, "draft_state_update"));
      expect(eventCount(healed.pod.events, "viewUpdated")).toBe(eventCount(control.pod.events, "viewUpdated"));
      expect(healed.replaceSeatWithBot).toHaveBeenCalledOnce();
      await control.pod.host.dispose();
      await healed.pod.host.dispose();
    });

    it("reports an error even while the gate is shut and never owes it", async () => {
      const pod = owedPod();
      const releaseSave = holdNextSave();
      const overlap = pod.priv.persistSessionStrict();
      internals(pod).emit({ type: "error", message: "boom" });
      internals(pod).emit({ type: "viewUpdated", view: simpleDraftingView() });
      expect(eventCount(pod.events, "error")).toBe(1);
      expect(eventCount(pod.events, "viewUpdated")).toBe(0);
      // The view is dropped and recorded; the error is neither.
      expect([...pod.priv.owed.keys()]).toEqual(["views"]);
      releaseSave();
      await overlap;
      await settle(pod.priv);
      expect(eventCount(pod.events, "viewUpdated")).toBe(1);
      expect(eventCount(pod.events, "error")).toBe(1);
      await pod.host.dispose();
    });

    it("re-sends the clock on the next tick and delivers an expiry the gate suppressed", async () => {
      vi.useFakeTimers();
      const pod = owedPod({ podPolicy: "Competitive" });
      const priv = pod.priv as OwedHost & { startPickTimer: (pick?: number, ms?: number) => void };
      priv.startPickTimer(0, 2_000);
      const syncs = () => pod.sessions.get(2)!.sent.filter((m) => m.type === "draft_timer_sync");
      await vi.advanceTimersByTimeAsync(1_000);
      expect(syncs()).toHaveLength(1);

      const releaseSave = holdNextSave();
      const overlap = priv.persistSessionStrict();
      await vi.advanceTimersByTimeAsync(1_000);
      // The tick that reaches zero while the gate is shut is suppressed whole.
      expect(syncs()).toHaveLength(1);
      expect(eventCount(pod.events, "timerExpired")).toBe(0);

      releaseSave();
      await overlap;
      await vi.advanceTimersByTimeAsync(1_000);
      expect(syncs().length).toBeGreaterThan(1);
      const ticks = pod.events.filter((event) => event.type === "timerTick");
      expect(ticks[ticks.length - 1]).toEqual({ type: "timerTick", remainingMs: 0 });
      expect(eventCount(pod.events, "timerExpired")).toBe(1);
      await pod.host.dispose();
    });

    it("answers a refused request with one error and owes nothing", async () => {
      const pod = owedPod();
      const priv = internals(pod);
      priv.paused = true;
      const picker = pod.sessions.get(1)!;
      await pod.priv.handleGuestMessage(1, { type: "draft_pick", cardInstanceIds: ["c1"] }, picker);
      expect(picker.sent.filter((m) => m.type === "draft_error")).toHaveLength(1);
      expect(pod.priv.owed.size).toBe(0);
      priv.paused = false;
      await pod.priv.handleGuestMessage(1, { type: "draft_pick", cardInstanceIds: ["c1"] }, picker);
      expect(countOf(picker, "draft_pick_ack")).toBe(1);
      expect(picker.sent.filter((m) => m.type === "draft_error")).toHaveLength(1);
      await pod.host.dispose();
    });

    it("acknowledges a settlement retry without a second reducer call after a failed acknowledgement", async () => {
      const binding = {
        podId: "p", matchId: "m1", round: 0, sessionKey: "k", lease: "l", nonce: "n", revision: 1, matchAuthoritySeat: 1,
      };
      const pairing = {
        round: 0, table: 0, seat_a: 1, name_a: "A", seat_b: 2, name_b: "B", match_id: "m1",
        status: "Pending", winner_seat: null, score_a: null, score_b: null,
      };
      const reportMatchResult = vi.fn(async () => simpleDraftingView({ pairings: [pairing] }));
      const pod = owedPod({
        adapter: {
          reportMatchResult,
          getViewForSeat: vi.fn(async () => simpleDraftingView({ pairings: [pairing] })),
        },
      });
      internals(pod).matchBindings.set("m1", binding);
      const settlement = { binding, receiptId: "r1", winnerSeat: 1 };
      const submitter = pod.sessions.get(1)!;
      submitter.send.mockImplementation(async (message: DraftP2PMessage) => {
        if (message.type === "draft_match_settlement_ack") throw new Error("channel closed");
        submitter.sent.push(message);
      });
      await internals(pod).acceptMatchSettlement(1, settlement);
      await settle(pod.priv);
      expect(reportMatchResult).toHaveBeenCalledOnce();
      expect(countOf(submitter, "draft_match_settlement_ack")).toBe(0);

      submitter.send.mockImplementation(async (message: DraftP2PMessage) => { submitter.sent.push(message); });
      await internals(pod).acceptMatchSettlement(1, settlement);
      await settle(pod.priv);
      expect(reportMatchResult).toHaveBeenCalledOnce();
      expect(countOf(submitter, "draft_match_settlement_ack")).toBe(1);
      expect(pod.priv.owed.size).toBe(0);
      await pod.host.dispose();
    });

    it("rejects a commander launch whose send failed and delivers the retried launch", async () => {
      const pod = owedPod({ podSize: 2 });
      const guest = pod.sessions.get(1)!;
      const deck = { main: [], sideboard: [], commander: [] } as never;
      const decks = { liveSeatDecks: [{ seat: 0, deck }, { seat: 1, deck }], engineSeatDecks: [] };
      const launch = () => pod.host.sendCommanderLaunches(
        simpleDraftingView(), "game-1", "room-1", decks as never, vi.fn(async () => {}), new AbortController().signal,
      );
      guest.send.mockRejectedValueOnce(new Error("channel closed"));
      await expect(launch()).rejects.toThrow("channel closed");
      expect(pod.priv.owed.size).toBe(0);
      await launch();
      expect(countOf(guest, "draft_commander_launch")).toBe(1);
      await pod.host.dispose();
    });

    it("rolls a failed admission back and admits the guest's second attempt once", async () => {
      const pod = owedPod({ podSize: 3 });
      pod.priv.draftStarted = false;
      pod.priv.guestSessions.clear();
      pod.priv.seatTokens.clear();
      pod.priv.seatNames.clear();
      internals(pod).procedure = draftProcedureFixture({ pod_size: 3, human_seats: 3 });
      (internals(pod) as unknown as { lobbyMetadata: unknown }).lobbyMetadata = draftLobbyMetadataFixture();
      const joining = fakeSession();
      const admit = (session: OwedSession) => (pod.priv as unknown as {
        handleNewGuest: (s: unknown, name: string) => Promise<void>;
      }).handleNewGuest(session, "Guest");
      saveDraftHostSession.mockRejectedValueOnce(new Error("admission save failed"));
      await admit(joining);
      expect(pod.priv.seatTokens.size).toBe(0);
      expect(joining.close).toHaveBeenCalled();

      const second = fakeSession();
      await admit(second);
      expect(countOf(second, "draft_welcome")).toBe(1);
      expect([...pod.priv.owed.values()].filter((entry) => entry.kind !== "lobby")).toHaveLength(0);
      await pod.host.dispose();
    });

    // ── Seat messages and match tails ──────────────────────────────────

    type SeatHost = OwedInternals & {
      enqueueAuthoritativeMutation: <T>(run: () => Promise<T>) => Promise<T>;
      handleMatchBetweenGamesDurably: (
        matchId: string, gameNumber: number, score: unknown, loserSeat: number | null, seatA: number, seatB: number,
      ) => Promise<void>;
      resolvePlayDrawChoice: (matchId: string, playFirst: boolean) => Promise<void>;
      transitionToPlayDraw: (matchId: string, state: unknown) => Promise<void>;
      dispatchMatchLaunch: (pairing: unknown, view: unknown, replaySeat?: number) => Promise<void>;
      dispatchMatchLaunchesForSeat: (view: unknown, seat: number) => Promise<void>;
      sendMatchLaunch: (seat: number, launch: unknown) => Promise<void>;
      sendToSeat: (seat: number, message: DraftP2PMessage) => string;
      announceMatchTail: (entry: unknown) => string;
      expireReconnectGrace: (seat: number) => Promise<void>;
      bo3State: Map<string, { loserSeat: number | null; gameNumber: number }>;
      matchLaunches: Map<string, Map<number, unknown>>;
      launchDigests: Map<string, Map<number, string>>;
      matchDecks: Map<string, Map<number, unknown>>;
      intergameCommands: {
        snapshot: () => DraftIntergameCommand[];
        receipt: (id: string, ack: unknown, receiptId: string) => unknown;
      };
      dispatchedIntergameCommands: Set<string>;
      disconnectedSeats: Map<number, unknown>;
      kickedTokens: Set<string>;
      expiredDisconnectedSeats: Set<number>;
      engineEpoch: number;
      lifecycle: string;
      preparedEvents: DraftHostEvent[];
    };

    const matchScore = { p0_wins: 1, p1_wins: 0, draws: 0 };
    const bo3Pairing = (seatA: number, seatB: number, status = "Pending") => ({
      round: 0, table: 0, seat_a: seatA, name_a: "A", seat_b: seatB, name_b: "B", match_id: "m1",
      status, winner_seat: null, score_a: null, score_b: null,
    });

    /** A started pod with the match `m1` between two seats and a view the test can change. */
    function bo3Pod(options: {
      podPolicy?: "Competitive" | "Casual";
      seatA?: number;
      seatB?: number;
      ephemeral?: boolean;
    } = {}) {
      const seatA = options.seatA ?? 1;
      const seatB = options.seatB ?? 2;
      const shared = { view: simpleDraftingView({ pairings: [bo3Pairing(seatA, seatB)] }) };
      const adapter = { getViewForSeat: vi.fn(async () => shared.view) };
      let pod: ReturnType<typeof owedPod>;
      if (options.ephemeral) {
        const host = new P2PDraftHost(
          { id: "host-peer" } as never,
          () => () => {},
          { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } } as never,
          "Premier", 3, "Host", "Swiss", options.podPolicy ?? "Casual", 60_000,
        );
        const priv = host as unknown as OwedHost;
        const events: DraftHostEvent[] = [];
        host.onEvent((event) => { events.push(event); });
        const sessions = new Map<number, OwedSession>();
        priv.draftStarted = true;
        priv.activePodSize = 3;
        for (const seat of [1, 2]) {
          const session = fakeSession();
          sessions.set(seat, session);
          priv.guestSessions.set(seat, session);
          priv.seatTokens.set(seat, `t${seat}`);
          priv.seatNames.set(seat, `Guest ${seat}`);
        }
        priv.adapter = {
          getViewForSeat: adapter.getViewForSeat,
          setSeatConnected: vi.fn(async () => shared.view),
          exportSession: vi.fn(async () => "{}"),
        };
        pod = { host, priv, events, sessions };
      } else {
        pod = owedPod({ podPolicy: options.podPolicy ?? "Casual", adapter });
      }
      const priv = pod.priv as unknown as SeatHost;
      const launchOf = (seat: number) => ({
        type: seat === Math.min(seatA, seatB) ? "HumanHost" : "HumanGuest", matchId: "m1", localSeat: seat,
      });
      priv.matchLaunches.set("m1", new Map([[seatA, launchOf(seatA)], [seatB, launchOf(seatB)]]));
      priv.launchDigests.set("m1", new Map([
        [seatA, draftIntergameDigest(launchOf(seatA))], [seatB, draftIntergameDigest(launchOf(seatB))],
      ]));
      const emptyDeck = { main_deck: [], sideboard: [], commander: [] };
      priv.matchDecks.set("m1", new Map([[seatA, emptyDeck], [seatB, emptyDeck]]));
      return { ...pod, priv, shared, launchOf, seatA, seatB };
    }
    type Bo3Pod = ReturnType<typeof bo3Pod>;

    const inQueue = <T,>(pod: { priv: SeatHost }, run: () => Promise<T>) => pod.priv.enqueueAuthoritativeMutation(run);
    const betweenGames = (pod: Bo3Pod, gameNumber = 2) => inQueue(pod, () =>
      pod.priv.handleMatchBetweenGamesDurably("m1", gameNumber, matchScore, pod.seatA, pod.seatA, pod.seatB));
    const bo3Entry = (pod: Bo3Pod, loserSeat: number | null = pod.seatA, gameNumber = 2) => {
      const state = {
        seatA: pod.seatA, seatB: pod.seatB, submittedA: true, submittedB: true,
        loserSeat, gameNumber, score: matchScore, decks: [],
      };
      pod.priv.bo3State.set("m1", state);
      return state;
    };

    /** Raises a persist outside the queue from the target save; its own save stays open until released. */
    function overlapOnNextSave(priv: OwedHost) {
      let overlap: Promise<void> = Promise.resolve();
      saveDraftHostSession.mockImplementationOnce(() => {
        overlap = priv.persistSessionStrict();
        return Promise.resolve();
      });
      const release = holdNextSave();
      return { release: async () => { release(); await overlap; } };
    }

    const heal = async (pod: { host: P2PDraftHost; priv: OwedHost }) => {
      await pod.host.getHostView();
      await settle(pod.priv);
    };

    it("delivers the sideboard prompt, score update and tail of a transition that met an overlapping persist", async () => {
      vi.useFakeTimers();
      const pod = bo3Pod({ podPolicy: "Competitive" });
      const overlap = overlapOnNextSave(pod.priv);
      await betweenGames(pod);
      // Reach guard: the transition ran and recorded what it owes while the gate was shut.
      expect(pod.priv.bo3State.get("m1")?.gameNumber).toBe(2);
      expect(pod.priv.owed.has("seatMessage:1:sideboard:m1:2")).toBe(true);
      for (const session of pod.sessions.values()) expect(session.sent.map((m) => m.type)).not.toContain("draft_bo3_sideboard_prompt");
      expect(eventCount(pod.events, "bo3SideboardPromptSent")).toBe(0);

      await overlap.release();
      await settle(pod.priv);
      for (const session of pod.sessions.values()) {
        expect(countOf(session, "draft_bo3_sideboard_prompt")).toBe(1);
        expect(countOf(session, "draft_bo3_score_update")).toBe(1);
      }
      expect(eventCount(pod.events, "bo3SideboardPromptSent")).toBe(1);
      expect(pod.priv.owed.size).toBe(0);
      await pod.host.dispose();
    });

    it("delivers a transition's messages once when nothing interfered, however long the drain waits", async () => {
      vi.useFakeTimers();
      const pod = bo3Pod({ podPolicy: "Competitive" });
      await betweenGames(pod);
      await settle(pod.priv);
      await vi.advanceTimersByTimeAsync(60_000);
      for (const session of pod.sessions.values()) {
        expect(countOf(session, "draft_bo3_sideboard_prompt")).toBe(1);
        expect(countOf(session, "draft_bo3_score_update")).toBe(1);
      }
      expect(eventCount(pod.events, "bo3SideboardPromptSent")).toBe(1);
      expect(pod.priv.owed.size).toBe(0);
      await pod.host.dispose();
    });

    it("delivers a transition's messages and tail once the save that failed heals", async () => {
      vi.useFakeTimers();
      const pod = bo3Pod({ podPolicy: "Competitive" });
      saveDraftHostSession.mockRejectedValueOnce(new Error("transition save failed"));
      await expect(betweenGames(pod)).rejects.toThrow("transition save failed");
      await settle(pod.priv);
      for (const session of pod.sessions.values()) {
        expect(session.sent.map((m) => m.type)).not.toContain("draft_bo3_sideboard_prompt");
        expect(session.sent.map((m) => m.type)).not.toContain("draft_bo3_score_update");
      }
      expect(eventCount(pod.events, "bo3SideboardPromptSent")).toBe(0);

      await heal(pod);
      for (const session of pod.sessions.values()) {
        expect(countOf(session, "draft_bo3_sideboard_prompt")).toBe(1);
        expect(countOf(session, "draft_bo3_score_update")).toBe(1);
      }
      expect(eventCount(pod.events, "bo3SideboardPromptSent")).toBe(1);
      await pod.host.dispose();
    });

    /** A seat away in its grace window while the transition runs, then the seat returns. */
    async function reconnectHeldSeat(pod: Bo3Pod, persistent = true) {
      const returning = fakeSession();
      const priv = pod.priv;
      await inQueue(pod, () => priv.handleReconnect(returning, "t2"));
      await settle(priv);
      void persistent;
      return returning;
    }
    const awaySeat = (pod: Bo3Pod, seat = 2) => {
      pod.priv.guestSessions.delete(seat);
      pod.priv.disconnectedSeats.set(seat, { deadlineAt: Date.now() + 60_000, timer: null });
    };

    it("holds a seat's prompt and score update until the seat reconnects, leaving the other seat one of each", async () => {
      vi.useFakeTimers();
      const pod = bo3Pod({ podPolicy: "Competitive" });
      awaySeat(pod);
      await betweenGames(pod);
      await settle(pod.priv);
      expect(countOf(pod.sessions.get(1)!, "draft_bo3_sideboard_prompt")).toBe(1);
      expect(countOf(pod.sessions.get(1)!, "draft_bo3_score_update")).toBe(1);
      expect(pod.host.activeTimerContext).toBe("sideboard");
      expect(eventCount(pod.events, "bo3SideboardPromptSent")).toBe(1);

      const returning = await reconnectHeldSeat(pod);
      expect(typesOf(returning).filter((type) => ["draft_reconnect_ack", "draft_bo3_sideboard_prompt", "draft_bo3_score_update"].includes(type)))
        .toEqual(["draft_reconnect_ack", "draft_bo3_sideboard_prompt", "draft_bo3_score_update"]);
      expect(countOf(returning, "draft_reconnect_ack")).toBe(1);
      expect(countOf(returning, "draft_bo3_sideboard_prompt")).toBe(1);
      expect(countOf(returning, "draft_bo3_score_update")).toBe(1);
      expect(countOf(pod.sessions.get(1)!, "draft_bo3_sideboard_prompt")).toBe(1);
      expect(countOf(pod.sessions.get(1)!, "draft_bo3_score_update")).toBe(1);
      expect(pod.priv.owed.size).toBe(0);
      await pod.host.dispose();
    });

    it("delivers a returning seat's prompt on a host with no persistence, where the reconnect is the only drain trigger", async () => {
      const pod = bo3Pod({ ephemeral: true });
      awaySeat(pod);
      await betweenGames(pod);
      await settle(pod.priv);
      // Reach guard: the held seat's prompt is owed and the other seat has its own.
      expect(pod.priv.owed.has("seatMessage:2:sideboard:m1:2")).toBe(true);
      expect(countOf(pod.sessions.get(1)!, "draft_bo3_sideboard_prompt")).toBe(1);

      const returning = await reconnectHeldSeat(pod, false);
      expect(countOf(returning, "draft_reconnect_ack")).toBe(1);
      expect(countOf(returning, "draft_bo3_sideboard_prompt")).toBe(1);
      expect(countOf(returning, "draft_bo3_score_update")).toBe(1);
      expect(pod.priv.owed.size).toBe(0);

      // A reconnect that fails leaves the entry owed and delivers nothing.
      const failing = bo3Pod({ ephemeral: true });
      awaySeat(failing);
      await betweenGames(failing);
      const stranger = fakeSession();
      await inQueue(failing, () => failing.priv.handleReconnect(stranger, "unknown"));
      await settle(failing.priv);
      expect(failing.priv.owed.has("seatMessage:2:sideboard:m1:2")).toBe(true);
      expect(countOf(stranger, "draft_bo3_sideboard_prompt")).toBe(0);
      await pod.host.dispose();
      await failing.host.dispose();
    });

    it("starts the sideboard clock and raises its event once however many drains are asked for", async () => {
      vi.useFakeTimers();
      const pod = bo3Pod({ podPolicy: "Competitive" });
      const start = vi.spyOn(pod.host as unknown as { startSideboardTimer: (m: string) => void }, "startSideboardTimer");
      const overlap = overlapOnNextSave(pod.priv);
      await betweenGames(pod);
      await overlap.release();
      await settle(pod.priv);
      pod.priv.requestOwedDrain();
      pod.priv.requestOwedDrain();
      await settle(pod.priv);
      expect(eventCount(pod.events, "bo3SideboardPromptSent")).toBe(1);
      expect(start).toHaveBeenCalledTimes(1);
      await pod.host.dispose();
    });

    it("delivers the play/draw prompt and starts its clock once a gate-shut transition reopens", async () => {
      vi.useFakeTimers();
      const pod = bo3Pod({ podPolicy: "Competitive" });
      const state = bo3Entry(pod, 1);
      const start = vi.spyOn(pod.host as unknown as { startPlayDrawTimer: (m: string) => void }, "startPlayDrawTimer");
      const release = holdNextSave();
      await inQueue(pod, async () => {
        void pod.priv.persistSessionStrict();
        await pod.priv.transitionToPlayDraw("m1", state);
      });
      expect(countOf(pod.sessions.get(1)!, "draft_bo3_play_draw_prompt")).toBe(0);
      expect(start).not.toHaveBeenCalled();
      release();
      await settle(pod.priv);
      expect(countOf(pod.sessions.get(1)!, "draft_bo3_play_draw_prompt")).toBe(1);
      expect(countOf(pod.sessions.get(2)!, "draft_bo3_play_draw_prompt")).toBe(0);
      expect(start).toHaveBeenCalledTimes(1);
      await pod.host.dispose();
    });

    it("drops a recorded play/draw prompt whose match state is gone", async () => {
      vi.useFakeTimers();
      const pod = bo3Pod({ podPolicy: "Competitive" });
      const state = bo3Entry(pod, 1);
      const release = holdNextSave();
      await inQueue(pod, async () => {
        void pod.priv.persistSessionStrict();
        await pod.priv.transitionToPlayDraw("m1", state);
      });
      expect(pod.priv.owed.has("seatMessage:1:playDraw:m1:2")).toBe(true);
      pod.priv.bo3State.delete("m1");
      release();
      await settle(pod.priv);
      expect(countOf(pod.sessions.get(1)!, "draft_bo3_play_draw_prompt")).toBe(0);
      expect(pod.priv.owed.has("seatMessage:1:playDraw:m1:2")).toBe(false);
      await pod.host.dispose();
    });

    it("delivers a game start whose persist met an overlap or failed, once, with the frozen first player", async () => {
      vi.useFakeTimers();
      const overlapped = bo3Pod();
      bo3Entry(overlapped, 1);
      const overlap = overlapOnNextSave(overlapped.priv);
      await inQueue(overlapped, () => overlapped.priv.resolvePlayDrawChoice("m1", true));
      expect(overlapped.priv.bo3State.has("m1")).toBe(false);
      for (const session of overlapped.sessions.values()) expect(countOf(session, "draft_bo3_game_start")).toBe(0);
      expect(eventCount(overlapped.events, "bo3GameStarted")).toBe(0);
      await overlap.release();
      await settle(overlapped.priv);
      for (const session of overlapped.sessions.values()) {
        const starts = session.sent.filter((m) => m.type === "draft_bo3_game_start");
        expect(starts).toHaveLength(1);
        expect(starts[0]).toMatchObject({ matchId: "m1", gameNumber: 2, firstPlayerSeat: 1 });
      }
      expect(eventCount(overlapped.events, "bo3GameStarted")).toBe(1);

      const failed = bo3Pod();
      bo3Entry(failed, 1);
      saveDraftHostSession.mockRejectedValueOnce(new Error("game start save failed"));
      await expect(inQueue(failed, () => failed.priv.resolvePlayDrawChoice("m1", true)))
        .rejects.toThrow("game start save failed");
      await settle(failed.priv);
      for (const session of failed.sessions.values()) expect(countOf(session, "draft_bo3_game_start")).toBe(0);
      await heal(failed);
      for (const session of failed.sessions.values()) expect(countOf(session, "draft_bo3_game_start")).toBe(1);
      expect(eventCount(failed.events, "bo3GameStarted")).toBe(1);
      await overlapped.host.dispose();
      await failed.host.dispose();
    });

    it("drops a recorded game start once its pairing is complete or a newer game state exists, and delivers it otherwise", async () => {
      vi.useFakeTimers();
      const run = async (change: ((pod: Bo3Pod) => void) | null) => {
        const pod = bo3Pod();
        bo3Entry(pod, 1);
        const overlap = overlapOnNextSave(pod.priv);
        await inQueue(pod, () => pod.priv.resolvePlayDrawChoice("m1", true));
        expect(pod.priv.owed.has("seatMessage:1:gameStart:m1:2")).toBe(true);
        change?.(pod);
        await overlap.release();
        await settle(pod.priv);
        return pod;
      };
      const complete = await run((pod) => {
        pod.shared.view = simpleDraftingView({ pairings: [bo3Pairing(1, 2, "Complete")] });
      });
      const newer = await run((pod) => { bo3Entry(pod, 1, 3); });
      const open = await run(null);
      for (const pod of [complete, newer]) {
        for (const session of pod.sessions.values()) expect(countOf(session, "draft_bo3_game_start")).toBe(0);
        expect(pod.priv.owed.has("seatMessage:1:gameStart:m1:2")).toBe(false);
      }
      expect(countOf(open.sessions.get(1)!, "draft_bo3_game_start")).toBe(1);
      for (const pod of [complete, newer, open]) await pod.host.dispose();
    });

    // ── Intergame authorizations ───────────────────────────────────────

    const sideboardCommand = (pod: Bo3Pod, seat: number, id: string): DraftIntergameCommand => ({
      commandId: id,
      matchId: "m1",
      gameNumber: 2,
      seat,
      payload: { type: "SubmitSideboard", main: [], sideboard: [] },
      launchPayload: pod.launchOf(seat) as never,
      launchDigest: draftIntergameDigest(pod.launchOf(seat)),
      payloadDigest: draftIntergameDigest({ type: "SubmitSideboard", main: [], sideboard: [] }),
      status: "Pending",
    });
    const playDrawCommand = (pod: Bo3Pod, seat: number, id: string): DraftIntergameCommand => ({
      commandId: id,
      matchId: "m1",
      gameNumber: 2,
      seat,
      payload: { type: "ChoosePlayDraw", playFirst: true },
      launchPayload: pod.launchOf(seat) as never,
      launchDigest: draftIntergameDigest(pod.launchOf(seat)),
      payloadDigest: draftIntergameDigest({ type: "ChoosePlayDraw", playFirst: true }),
      status: "Pending",
    });
    const authorizations = (pod: Bo3Pod, id: string) =>
      pod.events.filter((e) => e.type === "bo3AuthorizedCommand" && e.command.commandId === id);

    /** A two-seat pod, the host against guest seat 1, with the loser at seat 1. */
    function intergamePod(policy: "Competitive" | "Casual") {
      const pod = bo3Pod({ podPolicy: policy, seatA: 0, seatB: 1 });
      bo3Entry(pod, 1);
      return pod;
    }
    const settledAuthorizations = async (pod: Bo3Pod) => {
      await settle(pod.priv);
      await pod.priv.mutationQueue;
    };
    /** The host state the between-games heal rows read, beside the seat-message state. */
    type HealedHost = SeatHost & {
      resultState: { kind: string };
      timerContext: string | null;
      settlementOutbox: Map<string, unknown>;
      settlementReceipts: Map<string, unknown>;
      startSideboardTimer: (matchId: string, ms: number) => void;
    };
    const healedHost = (pod: { priv: OwedHost }) => pod.priv as unknown as HealedHost;
    /** The host's own durability retry, whose pre-flush is the heal. */
    const retryHeal = async (pod: Bo3Pod) => {
      await vi.advanceTimersByTimeAsync(1_000);
      await settledAuthorizations(pod);
    };
    /** Queues the outcomes of the next saves; every later save succeeds. */
    const saves = (...outcomes: Array<"ok" | "fail">) => {
      saveDraftHostSession.mockReset();
      for (const outcome of outcomes) {
        if (outcome === "ok") saveDraftHostSession.mockResolvedValueOnce(undefined);
        else saveDraftHostSession.mockRejectedValueOnce(new Error("save failed"));
      }
      saveDraftHostSession.mockResolvedValue(undefined);
    };
    const liveCommand = (pod: Bo3Pod, id: string) =>
      pod.priv.intergameCommands.snapshot().find((c) => c.commandId === id)!;
    const commandStatus = (pod: Bo3Pod, id: string) =>
      pod.priv.intergameCommands.snapshot().find((c) => c.commandId === id)?.status;
    const hostReceipt = (pod: Bo3Pod, id: string, receiptId: string) =>
      pod.host.submitAuthorized(0, { ...liveCommand(pod, id), status: "Receipted", receiptId });
    const guestReceipt = (pod: Bo3Pod, seat: number, id: string, receiptId: string) =>
      pod.priv.handleGuestSessionMessage(seat, {
        type: "draft_bo3_intergame_receipt", acknowledgement: commandAcknowledgement(liveCommand(pod, id)), receiptId,
      }, pod.priv.guestSessions.get(seat));
    /** Reopens the sideboard step of `m1`: neither side has submitted. */
    const unsubmitted = (pod: Bo3Pod) => {
      const state = pod.priv.bo3State.get("m1") as unknown as { submittedA: boolean; submittedB: boolean };
      state.submittedA = false;
      state.submittedB = false;
    };

    it("delivers a play/draw authorization that met an overlapping persist once, built from the live command", async () => {
      vi.useFakeTimers();
      const pod = intergamePod("Casual");
      const guest = pod.sessions.get(1)!;
      const overlap = overlapOnNextSave(pod.priv);
      pod.host.submitAuthorized(1, playDrawCommand(pod, 1, "pd-1"));
      await settledAuthorizations(pod);
      // Reach guard: the command is Executing and nothing was sent.
      expect(pod.priv.intergameCommands.snapshot().find((c) => c.commandId === "pd-1")?.status).toBe("Executing");
      expect(countOf(guest, "draft_bo3_intergame_authorized")).toBe(0);
      expect(pod.priv.dispatchedIntergameCommands.has("pd-1")).toBe(false);

      await overlap.release();
      await settledAuthorizations(pod);
      const sent = guest.sent.filter((m) => m.type === "draft_bo3_intergame_authorized");
      expect(sent).toHaveLength(1);
      const live = pod.priv.intergameCommands.snapshot().find((c) => c.commandId === "pd-1")!;
      expect(sent[0]).toMatchObject({
        command: { ...live, status: "Authorized" },
        acknowledgement: commandAcknowledgement(live),
      });
      expect(pod.priv.dispatchedIntergameCommands.has("pd-1")).toBe(true);
      await vi.advanceTimersByTimeAsync(120_000);
      expect(countOf(guest, "draft_bo3_intergame_authorized")).toBe(1);
      await pod.host.dispose();
    });

    it("sends exactly one authorization before the play/draw clock fires and none more at the tick", async () => {
      vi.useFakeTimers();
      const pod = intergamePod("Competitive");
      const guest = pod.sessions.get(1)!;
      (pod.priv as unknown as { startPlayDrawTimer: (m: string, ms: number) => void }).startPlayDrawTimer("m1", 1_000);
      const overlap = overlapOnNextSave(pod.priv);
      pod.host.submitAuthorized(1, playDrawCommand(pod, 1, "pd-1"));
      await settledAuthorizations(pod);
      expect(countOf(guest, "draft_bo3_intergame_authorized")).toBe(0);

      await overlap.release();
      await settledAuthorizations(pod);
      expect(countOf(guest, "draft_bo3_intergame_authorized")).toBe(1);
      expect(pod.priv.dispatchedIntergameCommands.has("pd-1")).toBe(true);
      await vi.advanceTimersByTimeAsync(1_000);
      await settledAuthorizations(pod);
      expect(countOf(guest, "draft_bo3_intergame_authorized")).toBe(1);
      await pod.host.dispose();
    });

    it("drops a recorded authorization whose command was receipted, and never sends the recorded copy", async () => {
      vi.useFakeTimers();
      const pod = intergamePod("Casual");
      const guest = pod.sessions.get(1)!;
      const overlap = overlapOnNextSave(pod.priv);
      pod.host.submitAuthorized(1, playDrawCommand(pod, 1, "pd-1"));
      await settledAuthorizations(pod);
      expect(pod.priv.owed.has("seatMessage:1:intergame:pd-1")).toBe(true);
      const live = pod.priv.intergameCommands.snapshot().find((c) => c.commandId === "pd-1")!;
      pod.priv.intergameCommands.receipt("pd-1", commandAcknowledgement(live), "receipt-1");
      await overlap.release();
      await settledAuthorizations(pod);
      expect(countOf(guest, "draft_bo3_intergame_authorized")).toBe(0);
      expect(pod.priv.owed.has("seatMessage:1:intergame:pd-1")).toBe(false);
      await pod.host.dispose();
    });

    /**
     * Two sideboard commands, the host's then the guest's; the third save (the first
     * authorization) fails, and the host's own durability retry heals storage.
     */
    async function failedSideboardAuthorization(policy: "Competitive" | "Casual") {
      const pod = intergamePod(policy);
      if (policy === "Competitive") healedHost(pod).startSideboardTimer("m1", 30_000);
      unsubmitted(pod);
      saves("ok", "ok", "fail");
      pod.host.submitAuthorized(0, sideboardCommand(pod, 0, "sb-0"));
      pod.host.submitAuthorized(1, sideboardCommand(pod, 1, "sb-1"));
      await settledAuthorizations(pod);
      // Reach guards: the first authorization's save failed and the guest's command is held.
      expect(healedHost(pod).resultState.kind).not.toBe("clean");
      expect(commandStatus(pod, "sb-1")).toBe("Pending");
      await retryHeal(pod);
      return pod;
    }

    it("resumes the held sideboard authorization after the first authorization's save heals, in a pod with no clock", async () => {
      vi.useFakeTimers();
      const pod = await failedSideboardAuthorization("Casual");
      const guest = pod.sessions.get(1)!;
      expect(authorizations(pod, "sb-0")).toHaveLength(1);
      expect(countOf(guest, "draft_bo3_intergame_authorized")).toBe(1);
      expect(eventCount(pod.events, "bo3BothSideboardsSubmitted")).toBe(1);
      hostReceipt(pod, "sb-0", "r0");
      guestReceipt(pod, 1, "sb-1", "r1");
      await settledAuthorizations(pod);
      expect(commandStatus(pod, "sb-0")).toBe("Receipted");
      expect(commandStatus(pod, "sb-1")).toBe("Receipted");
      expect(countOf(guest, "draft_bo3_play_draw_prompt")).toBe(1);
      expect(authorizations(pod, "sb-0")).toHaveLength(1);
      expect(countOf(guest, "draft_bo3_intergame_authorized")).toBe(1);
      await pod.host.dispose();
    });

    it("resumes the held sideboard authorization at the heal and leaves the sideboard clock nothing to do", async () => {
      vi.useFakeTimers();
      const pod = await failedSideboardAuthorization("Competitive");
      const guest = pod.sessions.get(1)!;
      expect(authorizations(pod, "sb-0")).toHaveLength(1);
      expect(countOf(guest, "draft_bo3_intergame_authorized")).toBe(1);
      expect(healedHost(pod).timerContext).toBeNull();
      await vi.advanceTimersByTimeAsync(40_000);
      await settledAuthorizations(pod);
      expect(pod.priv.intergameCommands.snapshot()).toHaveLength(2);
      expect(authorizations(pod, "sb-0")).toHaveLength(1);
      expect(countOf(guest, "draft_bo3_intergame_authorized")).toBe(1);
      hostReceipt(pod, "sb-0", "r0");
      guestReceipt(pod, 1, "sb-1", "r1");
      await settledAuthorizations(pod);
      expect(countOf(guest, "draft_bo3_play_draw_prompt")).toBe(1);
      expect(healedHost(pod).timerContext).toBe("playdraw");
      await pod.host.dispose();
    });

    it("does not send the drain's queued authorization again from the resumed walk, and executes it once", async () => {
      vi.useFakeTimers();
      const pod = intergamePod("Casual");
      unsubmitted(pod);
      const guest = pod.sessions.get(1)!;
      let release!: () => void;
      const gate = new Promise<void>((resolve) => { release = resolve; });
      let held = false;
      guest.send.mockImplementation(async (message: DraftP2PMessage) => {
        if (message.type === "draft_bo3_intergame_authorized" && !held) {
          held = true;
          await gate;
        }
        guest.sent.push(message);
      });
      const attempts = () => guest.send.mock.calls
        .filter(([message]) => (message as DraftP2PMessage).type === "draft_bo3_intergame_authorized").length;
      try {
        saves("ok", "ok", "fail");
        pod.host.submitAuthorized(1, sideboardCommand(pod, 1, "sb-1"));
        pod.host.submitAuthorized(0, sideboardCommand(pod, 0, "sb-0"));
        await settledAuthorizations(pod);
        // Reach guards: the guest's command is Executing and unsent; the host's is held.
        expect(commandStatus(pod, "sb-1")).toBe("Executing");
        expect(commandStatus(pod, "sb-0")).toBe("Pending");
        expect(attempts()).toBe(0);
        await retryHeal(pod);
        // The drain's send is still in flight when the walk reaches the Executing command.
        expect(held).toBe(true);
        expect(authorizations(pod, "sb-0")).toHaveLength(1);
        expect(attempts()).toBe(1);
        expect(pod.priv.dispatchedIntergameCommands.has("sb-1")).toBe(false);
        release();
        await settledAuthorizations(pod);
        expect(pod.priv.dispatchedIntergameCommands.has("sb-1")).toBe(true);
        guestReceipt(pod, 1, "sb-1", "r1");
        await settledAuthorizations(pod);
        expect(commandStatus(pod, "sb-1")).toBe("Receipted");
        expect(attempts()).toBe(1);
      } finally {
        release();
      }
      await pod.host.dispose();
    });

    it("heals a failed second sideboard save into both authorizations and the both-submitted event, once", async () => {
      vi.useFakeTimers();
      const pod = intergamePod("Casual");
      unsubmitted(pod);
      saves("ok", "fail");
      pod.host.submitAuthorized(0, sideboardCommand(pod, 0, "sb-0"));
      pod.host.submitAuthorized(1, sideboardCommand(pod, 1, "sb-1"));
      await settledAuthorizations(pod);
      // Reach guards: the second side's save failed with both commands held.
      expect(commandStatus(pod, "sb-0")).toBe("Pending");
      expect(commandStatus(pod, "sb-1")).toBe("Pending");
      await retryHeal(pod);
      expect(authorizations(pod, "sb-0")).toHaveLength(1);
      expect(countOf(pod.sessions.get(1)!, "draft_bo3_intergame_authorized")).toBe(1);
      expect(eventCount(pod.events, "bo3BothSideboardsSubmitted")).toBe(1);
      await pod.host.dispose();
    });

    it("heals the last authorization's failed save into the both-submitted event, once", async () => {
      vi.useFakeTimers();
      const pod = intergamePod("Casual");
      unsubmitted(pod);
      saves("ok", "ok", "ok", "fail");
      pod.host.submitAuthorized(0, sideboardCommand(pod, 0, "sb-0"));
      pod.host.submitAuthorized(1, sideboardCommand(pod, 1, "sb-1"));
      await settledAuthorizations(pod);
      // Reach guard: the last authorization was recorded before its save failed.
      expect(commandStatus(pod, "sb-1")).toBe("Executing");
      await retryHeal(pod);
      expect(countOf(pod.sessions.get(1)!, "draft_bo3_intergame_authorized")).toBe(1);
      expect(eventCount(pod.events, "bo3BothSideboardsSubmitted")).toBe(1);
      await pod.host.dispose();
    });

    it.each(["Casual", "Competitive"] as const)(
      "heals the completing sideboard receipt's failed save into one play/draw prompt (%s)",
      async (policy) => {
        vi.useFakeTimers();
        const pod = intergamePod(policy);
        unsubmitted(pod);
        pod.host.submitAuthorized(0, sideboardCommand(pod, 0, "sb-0"));
        pod.host.submitAuthorized(1, sideboardCommand(pod, 1, "sb-1"));
        await settledAuthorizations(pod);
        hostReceipt(pod, "sb-0", "r0");
        await settledAuthorizations(pod);
        saveDraftHostSession.mockRejectedValueOnce(new Error("receipt save failed"));
        guestReceipt(pod, 1, "sb-1", "r1");
        await settledAuthorizations(pod);
        const guest = pod.sessions.get(1)!;
        // Reach guards: the receipt is committed and no prompt went out.
        expect(commandStatus(pod, "sb-1")).toBe("Receipted");
        expect(countOf(guest, "draft_bo3_play_draw_prompt")).toBe(0);
        await retryHeal(pod);
        expect(countOf(guest, "draft_bo3_play_draw_prompt")).toBe(1);
        const prompt = guest.sent.find((m) => m.type === "draft_bo3_play_draw_prompt");
        expect(prompt).toMatchObject({ timerMs: policy === "Competitive" ? 10_000 : 0 });
        expect(healedHost(pod).timerContext).toBe(policy === "Competitive" ? "playdraw" : null);
        await retryHeal(pod);
        expect(countOf(guest, "draft_bo3_play_draw_prompt")).toBe(1);
        await pod.host.dispose();
      },
    );

    it("heals a drawn game's completing receipt save into one game start", async () => {
      vi.useFakeTimers();
      const pod = bo3Pod({ podPolicy: "Casual", seatA: 0, seatB: 1 });
      bo3Entry(pod, null);
      unsubmitted(pod);
      pod.host.submitAuthorized(0, sideboardCommand(pod, 0, "sb-0"));
      pod.host.submitAuthorized(1, sideboardCommand(pod, 1, "sb-1"));
      await settledAuthorizations(pod);
      hostReceipt(pod, "sb-0", "r0");
      await settledAuthorizations(pod);
      saveDraftHostSession.mockRejectedValueOnce(new Error("receipt save failed"));
      guestReceipt(pod, 1, "sb-1", "r1");
      await settledAuthorizations(pod);
      // Reach guard: the game state still stands after the failed receipt save.
      expect(pod.priv.bo3State.has("m1")).toBe(true);
      await retryHeal(pod);
      expect(countOf(pod.sessions.get(1)!, "draft_bo3_game_start")).toBe(1);
      expect(eventCount(pod.events, "bo3GameStart")).toBe(1);
      expect(pod.priv.bo3State.has("m1")).toBe(false);
      await pod.host.dispose();
    });

    it("heals the play/draw receipt's failed save into one game start with the chosen first player", async () => {
      vi.useFakeTimers();
      const pod = intergamePod("Casual");
      pod.host.submitAuthorized(1, playDrawCommand(pod, 1, "pd-1"));
      await settledAuthorizations(pod);
      saveDraftHostSession.mockRejectedValueOnce(new Error("receipt save failed"));
      guestReceipt(pod, 1, "pd-1", "r1");
      await settledAuthorizations(pod);
      // Reach guard: the receipt is committed.
      expect(commandStatus(pod, "pd-1")).toBe("Receipted");
      await retryHeal(pod);
      const starts = pod.sessions.get(1)!.sent.filter((m) => m.type === "draft_bo3_game_start");
      expect(starts).toHaveLength(1);
      const choice = liveCommand(pod, "pd-1").payload;
      const playFirst = choice.type === "ChoosePlayDraw" && choice.playFirst;
      // The loser, seat 1, made the choice: it plays first when it chose to.
      expect(starts[0]).toMatchObject({ firstPlayerSeat: playFirst ? 1 : 0 });
      await pod.host.dispose();
    });

    it("adds nothing at the heal of an unrelated failed save in the play/draw window", async () => {
      vi.useFakeTimers();
      const pod = intergamePod("Casual");
      unsubmitted(pod);
      pod.host.submitAuthorized(0, sideboardCommand(pod, 0, "sb-0"));
      pod.host.submitAuthorized(1, sideboardCommand(pod, 1, "sb-1"));
      await settledAuthorizations(pod);
      hostReceipt(pod, "sb-0", "r0");
      guestReceipt(pod, 1, "sb-1", "r1");
      await settledAuthorizations(pod);
      const guest = pod.sessions.get(1)!;
      expect(countOf(guest, "draft_bo3_play_draw_prompt")).toBe(1);
      saveDraftHostSession.mockRejectedValueOnce(new Error("unrelated save failed"));
      await expect(inQueue(pod, () => pod.priv.persistSessionStrict())).rejects.toThrow("unrelated save failed");
      await settledAuthorizations(pod);
      expect(healedHost(pod).resultState.kind).not.toBe("clean");
      await retryHeal(pod);
      expect(healedHost(pod).resultState.kind).toBe("clean");
      expect(countOf(guest, "draft_bo3_play_draw_prompt")).toBe(1);
      expect(countOf(guest, "draft_bo3_intergame_authorized")).toBe(1);
      expect(authorizations(pod, "sb-0")).toHaveLength(1);
      expect(eventCount(pod.events, "bo3BothSideboardsSubmitted")).toBe(1);
      await pod.host.dispose();
    });

    /** A four-seat pod with two matches between games: the host against seat 1, seat 2 against seat 3. */
    async function twoMatchPod(kind?: "Traditional") {
      const pod = owedPod({ podPolicy: "Casual", podSize: 4, kind });
      const priv = pod.priv as unknown as SeatHost;
      const launchOf = (matchId: string, seat: number) => ({
        type: seat === 0 ? "HumanHost" : "HumanGuest", matchId, localSeat: seat,
      });
      const emptyDeck = { main_deck: [], sideboard: [], commander: [] };
      for (const [matchId, seats] of [["m1", [0, 1]], ["m2", [2, 3]]] as const) {
        priv.matchLaunches.set(matchId, new Map(seats.map((seat) => [seat, launchOf(matchId, seat)])));
        priv.launchDigests.set(matchId, new Map(seats.map((seat) => [seat, draftIntergameDigest(launchOf(matchId, seat))])));
        priv.matchDecks.set(matchId, new Map(seats.map((seat) => [seat, emptyDeck])));
      }
      await inQueue({ priv }, () => priv.handleMatchBetweenGamesDurably("m1", 2, matchScore, 1, 0, 1));
      await inQueue({ priv }, () => priv.handleMatchBetweenGamesDurably("m2", 2, matchScore, 3, 2, 3));
      const command = (matchId: string, seat: number, id: string): DraftIntergameCommand => ({
        commandId: id,
        matchId,
        gameNumber: 2,
        seat,
        payload: { type: "SubmitSideboard", main: [], sideboard: [] },
        launchPayload: launchOf(matchId, seat) as never,
        launchDigest: draftIntergameDigest(launchOf(matchId, seat)),
        payloadDigest: draftIntergameDigest({ type: "SubmitSideboard", main: [], sideboard: [] }),
        status: "Pending",
      });
      return { ...pod, priv, command };
    }

    it("resumes only the owing match: a match with one sideboard submitted keeps its held command", async () => {
      vi.useFakeTimers();
      const pod = await twoMatchPod();
      const status = (id: string) => pod.priv.intergameCommands.snapshot().find((c) => c.commandId === id)?.status;
      saves("ok", "ok", "ok", "fail");
      pod.host.submitAuthorized(2, pod.command("m2", 2, "sb-2"));
      pod.host.submitAuthorized(0, pod.command("m1", 0, "sb-0"));
      pod.host.submitAuthorized(1, pod.command("m1", 1, "sb-1"));
      await settle(pod.priv);
      await pod.priv.mutationQueue;
      // Reach guards: m1's first authorization save failed with sb-1 held; m2 holds one submitted side.
      expect(healedHost(pod).resultState.kind).not.toBe("clean");
      expect(status("sb-1")).toBe("Pending");
      expect(status("sb-2")).toBe("Pending");
      expect(pod.priv.bo3State.get("m2")).toMatchObject({ submittedA: true, submittedB: false });
      await vi.advanceTimersByTimeAsync(1_000);
      await settle(pod.priv);
      await pod.priv.mutationQueue;
      expect(countOf(pod.sessions.get(1)!, "draft_bo3_intergame_authorized")).toBe(1);
      expect(status("sb-2")).toBe("Pending");
      expect(countOf(pod.sessions.get(2)!, "draft_bo3_intergame_authorized")).toBe(0);
      expect(pod.events.flatMap((e) => (e.type === "bo3BothSideboardsSubmitted" ? [e.matchId] : []))).toEqual(["m1"]);
      await pod.host.dispose();
    });

    /**
     * Two matches between games. The first match's completing receipt save
     * fails, so its play/draw step is owed to the heal; then the second
     * match's first authorization save fails, and the healed pass authorizes
     * the second match again. `duringSecond` runs inside the save of that
     * second authorization.
     */
    async function healTwoMatches(duringSecond: (pod: Awaited<ReturnType<typeof twoMatchPod>>) => void) {
      vi.useFakeTimers();
      const pod = await twoMatchPod("Traditional");
      const live = (id: string) => pod.priv.intergameCommands.snapshot().find((c) => c.commandId === id);
      const status = (id: string) => live(id)?.status;
      const receipt = (seat: number, id: string, receiptId: string) => pod.priv.handleGuestSessionMessage(seat, {
        type: "draft_bo3_intergame_receipt", acknowledgement: commandAcknowledgement(live(id)!), receiptId,
      }, pod.priv.guestSessions.get(seat));
      const prompts = (seat: number) => countOf(pod.sessions.get(seat)!, "draft_bo3_play_draw_prompt");
      const authorized = (seat: number) => countOf(pod.sessions.get(seat)!, "draft_bo3_intergame_authorized");
      pod.host.submitAuthorized(0, pod.command("m1", 0, "sb-0"));
      pod.host.submitAuthorized(1, pod.command("m1", 1, "sb-1"));
      pod.host.submitAuthorized(2, pod.command("m2", 2, "sb-2"));
      await settle(pod.priv);
      await pod.priv.mutationQueue;
      pod.host.submitAuthorized(0, { ...live("sb-0")!, status: "Receipted", receiptId: "r0" });
      await settle(pod.priv);
      saveDraftHostSession.mockRejectedValueOnce(new Error("receipt save failed"));
      receipt(1, "sb-1", "r1");
      await settle(pod.priv);
      let failedFirst = false;
      let reachedSecond = false;
      saveDraftHostSession.mockImplementation(async () => {
        if (!failedFirst && status("sb-2") === "Executing" && status("sb-3") === "Pending") {
          failedFirst = true;
          throw new Error("authorization save failed");
        }
        if (!reachedSecond && status("sb-3") === "Executing") {
          reachedSecond = true;
          duringSecond(pod);
        }
      });
      pod.host.submitAuthorized(3, pod.command("m2", 3, "sb-3"));
      await settle(pod.priv);
      await pod.priv.mutationQueue;
      // Reach guards: the first match's receipt is recorded and both injected saves were reached.
      expect(status("sb-1")).toBe("Receipted");
      expect(failedFirst).toBe(true);
      expect(reachedSecond).toBe(true);
      return { pod, receipt, prompts, authorized };
    }

    it("moves both matches on once when the host is replaced during a healed pass and the replacement is cancelled", async () => {
      let quiesced = null as Promise<void> | null;
      const { pod, receipt, prompts, authorized } = await healTwoMatches((p) => {
        quiesced = p.host.quiesceInstallation();
      });
      await quiesced;
      // Reach guard: the pass stopped at the quiesce before the first match moved on.
      expect(prompts(1)).toBe(0);
      // The replacement is cancelled: the predecessor resumes, as the install adapter does.
      pod.host.resumeInstallation(null, null);
      await settle(pod.priv);
      await pod.priv.mutationQueue;
      await vi.advanceTimersByTimeAsync(30_000);
      await settle(pod.priv);
      expect(healedHost(pod).resultState.kind).toBe("clean");
      expect(prompts(1)).toBe(1);
      expect([authorized(2), authorized(3)]).toEqual([1, 1]);
      receipt(2, "sb-2", "r2");
      receipt(3, "sb-3", "r3");
      await settle(pod.priv);
      await pod.priv.mutationQueue;
      expect([prompts(1), prompts(2), prompts(3)]).toEqual([1, 0, 1]);
      await pod.host.dispose();
    });

    it("moves both matches on once when a healed pass's own authorization save fails and the retry heals", async () => {
      const { pod, receipt, prompts, authorized } = await healTwoMatches(() => {
        throw new Error("authorization save failed again");
      });
      await vi.advanceTimersByTimeAsync(30_000);
      await settle(pod.priv);
      await pod.priv.mutationQueue;
      expect(healedHost(pod).resultState.kind).toBe("clean");
      expect(prompts(1)).toBe(1);
      expect([authorized(2), authorized(3)]).toEqual([1, 1]);
      receipt(2, "sb-2", "r2");
      receipt(3, "sb-3", "r3");
      await settle(pod.priv);
      await pod.priv.mutationQueue;
      expect([prompts(1), prompts(2), prompts(3)]).toEqual([1, 0, 1]);
      await pod.host.dispose();
    });

    /** A settlement pod whose engine admits a result as `match_result_admission` does. */
    function settlementPod(options: { podSize: number; authoritySeat: number; pairings: PairingView[] }) {
      const binding = {
        podId: "p", matchId: "m1", round: 0, sessionKey: "k", lease: "l", nonce: "n", revision: 1,
        matchAuthoritySeat: options.authoritySeat,
      };
      let podStatus = "MatchInProgress";
      let pairings = options.pairings;
      const view = () => simpleDraftingView({ status: podStatus, pairings, current_round: 0 });
      // A result is taken only while a match is in progress or the round is complete.
      const reportMatchResult = vi.fn(async (matchId: string, winnerSeat: number | null) => {
        if (podStatus !== "MatchInProgress" && podStatus !== "RoundComplete") {
          throw new Error(`InvalidTransition from ${podStatus}`);
        }
        pairings = pairings.map((p): PairingView => (
          p.match_id === matchId ? { ...p, status: "Complete", winner_seat: winnerSeat } : p
        ));
        if (pairings.every((p) => p.status === "Complete")) podStatus = "Complete";
        return view();
      });
      const pod = owedPod({
        podSize: options.podSize,
        adapter: { reportMatchResult, getViewForSeat: vi.fn(async () => view()) },
      });
      internals(pod).matchBindings.set("m1", binding);
      return { ...pod, binding, reportMatchResult };
    }
    const settlementPairing = (table: number, seatA: number, seatB: number, matchId: string): PairingView => ({
      round: 0, table, seat_a: seatA, name_a: "A", seat_b: seatB, name_b: "B", match_id: matchId,
      status: "Pending", winner_seat: null, score_a: null, score_b: null,
    });

    it.each([
      { final: true, kind: "final" },
      { final: false, kind: "non-final" },
    ])(
      "acknowledges a settlement retried after a failed result save from committed state, with one reducer call ($kind match)",
      async ({ final }) => {
        vi.useFakeTimers();
        const pod = settlementPod({
          podSize: 4,
          authoritySeat: 1,
          pairings: [settlementPairing(0, 1, 2, "m1"), ...(final ? [] : [settlementPairing(1, 0, 3, "m2")])],
        });
        const settlement = { binding: pod.binding, receiptId: "r1", winnerSeat: 1 };
        const submitter = pod.sessions.get(1)!;
        const errors: string[] = [];
        pod.host.onEvent((e) => { if (e.type === "error") errors.push(e.message); });
        saves("ok", "fail");
        pod.priv.handleGuestSessionMessage(1, { type: "draft_match_settlement", settlement }, submitter);
        await settle(pod.priv);
        // Reach guards: the reducer ran once and its save failed, leaving no acknowledgement.
        expect(pod.reportMatchResult).toHaveBeenCalledOnce();
        expect(countOf(submitter, "draft_match_settlement_ack")).toBe(0);
        await vi.advanceTimersByTimeAsync(1_000);
        await settle(pod.priv);
        expect(healedHost(pod).resultState.kind).toBe("clean");
        pod.priv.handleGuestSessionMessage(1, { type: "draft_match_settlement", settlement }, submitter);
        await settle(pod.priv);
        expect(pod.reportMatchResult).toHaveBeenCalledOnce();
        expect(countOf(submitter, "draft_match_settlement_ack")).toBe(1);
        expect(errors.filter((message) => message.includes("InvalidTransition"))).toEqual([]);
        expect(healedHost(pod).settlementOutbox.size).toBe(0);
        expect(healedHost(pod).settlementReceipts.get("m1")).toEqual({ receiptId: "r1", revision: 1 });
        pod.priv.handleGuestSessionMessage(1, { type: "draft_match_settlement", settlement }, submitter);
        await settle(pod.priv);
        expect(pod.reportMatchResult).toHaveBeenCalledOnce();
        expect(countOf(submitter, "draft_match_settlement_ack")).toBe(2);
        await pod.host.dispose();
      },
    );

    it("settles the host's own settlement retried after a failed result save once", async () => {
      vi.useFakeTimers();
      const pod = settlementPod({ podSize: 2, authoritySeat: 0, pairings: [settlementPairing(0, 0, 1, "m1")] });
      const settlement = { binding: pod.binding, receiptId: "r0", winnerSeat: 0 };
      saves("ok", "fail");
      await expect(pod.host.submitHostMatchSettlement(settlement)).rejects.toThrow("save failed");
      // Reach guard: the reducer ran before the failed save.
      expect(pod.reportMatchResult).toHaveBeenCalledOnce();
      await vi.advanceTimersByTimeAsync(1_000);
      await settle(pod.priv);
      await expect(pod.host.submitHostMatchSettlement(settlement)).resolves.toBeUndefined();
      expect(pod.reportMatchResult).toHaveBeenCalledOnce();
      expect(healedHost(pod).settlementReceipts.get("m1")).toEqual({ receiptId: "r0", revision: 1 });
      expect(healedHost(pod).settlementOutbox.size).toBe(0);
      await pod.host.dispose();
    });

    it("applies the result once on a settlement retried after a failed intent save", async () => {
      vi.useFakeTimers();
      const pod = settlementPod({ podSize: 3, authoritySeat: 1, pairings: [settlementPairing(0, 1, 2, "m1")] });
      const settlement = { binding: pod.binding, receiptId: "r1", winnerSeat: 1 };
      const submitter = pod.sessions.get(1)!;
      saves("fail");
      pod.priv.handleGuestSessionMessage(1, { type: "draft_match_settlement", settlement }, submitter);
      await settle(pod.priv);
      // Reach guard: the intent's save failed before the reducer ran.
      expect(pod.reportMatchResult).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(1_000);
      await settle(pod.priv);
      pod.priv.handleGuestSessionMessage(1, { type: "draft_match_settlement", settlement }, submitter);
      await settle(pod.priv);
      expect(pod.reportMatchResult).toHaveBeenCalledOnce();
      expect(countOf(submitter, "draft_match_settlement_ack")).toBe(1);
      await pod.host.dispose();
    });

    it("does not send a seat replaced by a bot while connected its authorization again at later heals once its match's step is settled", async () => {
      vi.useFakeTimers();
      const pod = intergamePod("Casual");
      unsubmitted(pod);
      const guest = pod.sessions.get(1)!;
      pod.priv.adapter.replaceSeatWithBot = vi.fn(async () => ({ ...pod.shared.view, status: "MatchInProgress" }));
      pod.host.submitAuthorized(1, sideboardCommand(pod, 1, "sb-1"));
      await settledAuthorizations(pod);
      await pod.host.replaceSeatWithBot(1);
      await settledAuthorizations(pod);
      pod.host.submitAuthorized(0, sideboardCommand(pod, 0, "sb-0"));
      await settledAuthorizations(pod);
      // Reach guards: the seat lost its token and kept its session; the walk sent its authorization once, unmarked.
      expect(pod.priv.seatTokens.has(1)).toBe(false);
      expect(pod.priv.guestSessions.has(1)).toBe(true);
      expect(commandStatus(pod, "sb-1")).toBe("Executing");
      expect(countOf(guest, "draft_bo3_intergame_authorized")).toBe(1);
      expect(pod.priv.dispatchedIntergameCommands.has("sb-1")).toBe(false);
      for (let heal = 1; heal <= 2; heal++) {
        saveDraftHostSession.mockRejectedValueOnce(new Error("unrelated save failed"));
        await expect(inQueue(pod, () => pod.priv.persistSessionStrict())).rejects.toThrow("unrelated save failed");
        await settledAuthorizations(pod);
        expect(healedHost(pod).resultState.kind).not.toBe("clean");
        await retryHeal(pod);
        expect(healedHost(pod).resultState.kind).toBe("clean");
      }
      expect(countOf(guest, "draft_bo3_intergame_authorized")).toBe(1);
      await pod.host.dispose();
    });

    // ── Match start ────────────────────────────────────────────────────

    const matchStarts = (session: OwedSession) => session.sent.filter((m) => m.type === "draft_match_start");

    it("delivers a match start that met an overlap or a failed save, as the launch remembered at delivery", async () => {
      vi.useFakeTimers();
      const overlapped = bo3Pod();
      const first = overlapped.launchOf(2);
      const overlap = overlapOnNextSave(overlapped.priv);
      await inQueue(overlapped, () => overlapped.priv.sendMatchLaunch(2, first));
      expect(matchStarts(overlapped.sessions.get(2)!)).toHaveLength(0);
      expect(overlapped.priv.owed.has("seatMessage:2:matchStart:m1")).toBe(true);
      const changed = { ...first, localSeat: 2, changed: true };
      overlapped.priv.matchLaunches.get("m1")!.set(2, changed);
      await overlap.release();
      await settle(overlapped.priv);
      expect(matchStarts(overlapped.sessions.get(2)!)).toEqual([{ type: "draft_match_start", launch: changed }]);

      const failed = bo3Pod();
      saveDraftHostSession.mockRejectedValueOnce(new Error("match start save failed"));
      await expect(inQueue(failed, () => failed.priv.sendMatchLaunch(2, failed.launchOf(2))))
        .rejects.toThrow("match start save failed");
      expect(matchStarts(failed.sessions.get(2)!)).toHaveLength(0);
      await heal(failed);
      expect(matchStarts(failed.sessions.get(2)!)).toHaveLength(1);
      await overlapped.host.dispose();
      await failed.host.dispose();
    });

    const frozenPairs = (pod: Bo3Pod) => ({
      pairing: bo3Pairing(pod.seatA, pod.seatB),
      view: simpleDraftingView({ status: "MatchInProgress", pairings: [bo3Pairing(pod.seatA, pod.seatB)] }),
    });

    it("rebuilds a held seat's match start at its reconnect and records none for it", async () => {
      vi.useFakeTimers();
      const pod = bo3Pod();
      const { pairing, view } = frozenPairs(pod);
      pod.shared.view = view;
      awaySeat(pod);
      await inQueue(pod, () => pod.priv.dispatchMatchLaunch(pairing, view));
      await settle(pod.priv);
      expect(matchStarts(pod.sessions.get(1)!)).toHaveLength(1);
      expect(pod.priv.owed.has("seatMessage:2:matchStart:m1")).toBe(false);

      const returning = await reconnectHeldSeat(pod);
      expect(matchStarts(returning)).toHaveLength(1);
      expect(pod.priv.owed.size).toBe(0);
      await pod.host.dispose();
    });

    it("discharges a recorded match start when the replay delivers it, leaving the other seat's entry owed", async () => {
      vi.useFakeTimers();
      const pod = bo3Pod();
      const { pairing, view } = frozenPairs(pod);
      pod.shared.view = view;
      const overlap = overlapOnNextSave(pod.priv);
      await inQueue(pod, () => pod.priv.dispatchMatchLaunch(pairing, view));
      expect(pod.priv.owed.has("seatMessage:1:matchStart:m1")).toBe(true);
      expect(pod.priv.owed.has("seatMessage:2:matchStart:m1")).toBe(true);
      const drain = disableDrain(pod.host);
      await overlap.release();
      await inQueue(pod, () => pod.priv.dispatchMatchLaunchesForSeat(view, 1));
      expect(matchStarts(pod.sessions.get(1)!)).toHaveLength(1);
      expect(pod.priv.owed.has("seatMessage:1:matchStart:m1")).toBe(false);
      expect(pod.priv.owed.has("seatMessage:2:matchStart:m1")).toBe(true);
      expect(matchStarts(pod.sessions.get(2)!)).toHaveLength(0);
      drain.mockRestore();
      pod.priv.requestOwedDrain();
      await settle(pod.priv);
      expect(matchStarts(pod.sessions.get(1)!)).toHaveLength(1);
      expect(matchStarts(pod.sessions.get(2)!)).toHaveLength(1);
      await pod.host.dispose();
    });

    it("drops a recorded match start whose pairing is complete and delivers it while the pairing is open", async () => {
      vi.useFakeTimers();
      const run = async (status: string) => {
        const pod = bo3Pod();
        const overlap = overlapOnNextSave(pod.priv);
        await inQueue(pod, () => pod.priv.sendMatchLaunch(2, pod.launchOf(2)));
        expect(pod.priv.owed.has("seatMessage:2:matchStart:m1")).toBe(true);
        pod.shared.view = simpleDraftingView({ pairings: [bo3Pairing(1, 2, status)] });
        await overlap.release();
        await settle(pod.priv);
        return pod;
      };
      const complete = await run("Complete");
      const pending = await run("Pending");
      expect(matchStarts(complete.sessions.get(2)!)).toHaveLength(0);
      expect(complete.priv.owed.has("seatMessage:2:matchStart:m1")).toBe(false);
      expect(matchStarts(pending.sessions.get(2)!)).toHaveLength(1);
      await complete.host.dispose();
      await pending.host.dispose();
    });

    it("emits the host's own match start once when the restore replay runs, and never again from the ledger", async () => {
      vi.useFakeTimers();
      const pod = bo3Pod({ seatA: 0, seatB: 1, ephemeral: true });
      const { view } = frozenPairs(pod);
      pod.shared.view = view;
      pod.priv.lifecycle = "provisional";
      await pod.priv.dispatchMatchLaunchesForSeat(view, 0);
      expect(pod.priv.preparedEvents.filter((e) => e.type === "matchStart")).toHaveLength(1);
      expect(pod.priv.owed.has("seatMessage:0:matchStart:m1")).toBe(false);
      pod.priv.lifecycle = "standalone";
      pod.priv.requestOwedDrain();
      await settle(pod.priv);
      expect(eventCount(pod.events, "matchStart")).toBe(0);
      expect(pod.priv.owed.size).toBe(0);
      await pod.host.dispose();
    });

    // ── Seats that change hands, and seats that never receive ──────────

    /** A held seat 2 with its prompt and score update owed, ready for a site that clears the seat. */
    async function heldPromptPod() {
      vi.useFakeTimers();
      const pod = bo3Pod({ podPolicy: "Competitive" });
      awaySeat(pod);
      await betweenGames(pod);
      await settle(pod.priv);
      expect(pod.priv.owed.has("seatMessage:2:sideboard:m1:2")).toBe(true);
      expect(pod.priv.owed.has("seatMessage:2:score:m1")).toBe(true);
      return pod;
    }
    /** A new occupant takes the seat once the site ran, with the drain held off until then. */
    async function newOccupant(pod: Bo3Pod, drain: ReturnType<typeof disableDrain>) {
      const occupant = fakeSession();
      pod.priv.seatTokens.set(2, "t2-new");
      pod.priv.guestSessions.set(2, occupant);
      pod.priv.disconnectedSeats.delete(2);
      pod.priv.expiredDisconnectedSeats.delete(2);
      drain.mockRestore();
      pod.priv.requestOwedDrain();
      await settle(pod.priv);
      return occupant;
    }
    const expectNoneOwedTo = (pod: Bo3Pod, occupant: OwedSession) => {
      expect(countOf(occupant, "draft_bo3_sideboard_prompt")).toBe(0);
      expect(countOf(occupant, "draft_bo3_score_update")).toBe(0);
      expect([...pod.priv.owed.keys()].filter((key) => key.startsWith("seatMessage:2:"))).toEqual([]);
    };

    it("keeps a held seat's prompt for the same token, as the positive guard of the seat-clearing rows", async () => {
      const pod = await heldPromptPod();
      const returning = await reconnectHeldSeat(pod);
      expect(countOf(returning, "draft_bo3_sideboard_prompt")).toBe(1);
      await pod.host.dispose();
    });

    it("gives a seat's owed messages to no new occupant after the seat left", async () => {
      vi.useFakeTimers();
      const pod = bo3Pod({ podPolicy: "Competitive" });
      const drain = disableDrain(pod.host);
      const overlap = overlapOnNextSave(pod.priv);
      await betweenGames(pod);
      expect(pod.priv.owed.has("seatMessage:2:sideboard:m1:2")).toBe(true);
      const leaving = inQueue(pod, () => pod.priv.handleGuestMessage(2, leaveMessage("t2"), pod.sessions.get(2)));
      await overlap.release();
      await leaving;
      await settle(pod.priv);
      expectNoneOwedTo(pod, await newOccupant(pod, drain));
      expect(countOf(pod.sessions.get(1)!, "draft_bo3_sideboard_prompt")).toBe(1);
      await pod.host.dispose();
    });

    it("gives a seat's owed messages to no new occupant after its grace expired", async () => {
      const pod = await heldPromptPod();
      const drain = disableDrain(pod.host);
      await inQueue(pod, () => pod.priv.expireReconnectGrace(2));
      expectNoneOwedTo(pod, await newOccupant(pod, drain));
      await pod.host.dispose();
    });

    it("gives a seat's owed messages to no new occupant after a bot replaced the seat", async () => {
      const pod = await heldPromptPod();
      const drain = disableDrain(pod.host);
      (pod.priv.adapter as Record<string, unknown>).replaceSeatWithBot = vi.fn(async () => pod.shared.view);
      await pod.host.replaceSeatWithBot(2);
      await settle(pod.priv);
      expectNoneOwedTo(pod, await newOccupant(pod, drain));
      await pod.host.dispose();
    });

    it("gives a seat's owed messages to no new occupant after the seat was kicked", async () => {
      const pod = await heldPromptPod();
      const drain = disableDrain(pod.host);
      pod.host.kickPlayer(2);
      await settle(pod.priv);
      expectNoneOwedTo(pod, await newOccupant(pod, drain));
      await pod.host.dispose();
    });

    it("records nothing for a bot seat or a kicked token, while the human seat of the same pairing is served", async () => {
      vi.useFakeTimers();
      const pod = bo3Pod();
      pod.priv.seatTokens.delete(2);
      pod.priv.guestSessions.delete(2);
      pod.priv.seatNames.delete(2);
      const overlap = overlapOnNextSave(pod.priv);
      await betweenGames(pod);
      expect(pod.priv.owed.has("seatMessage:1:sideboard:m1:2")).toBe(true);
      expect([...pod.priv.owed.keys()].filter((key) => key.startsWith("seatMessage:2:"))).toEqual([]);
      await overlap.release();
      await settle(pod.priv);
      expect(countOf(pod.sessions.get(1)!, "draft_bo3_sideboard_prompt")).toBe(1);
      expect(countOf(pod.sessions.get(1)!, "draft_bo3_score_update")).toBe(1);
      expect(pod.priv.owed.size).toBe(0);

      const kicked = bo3Pod();
      kicked.priv.kickedTokens.add("t2");
      const gate = overlapOnNextSave(kicked.priv);
      await betweenGames(kicked);
      expect([...kicked.priv.owed.keys()].filter((key) => key.startsWith("seatMessage:2:"))).toEqual([]);
      expect(kicked.priv.owed.has("seatMessage:1:sideboard:m1:2")).toBe(true);
      await gate.release();
      await settle(kicked.priv);

      // A seat whose grace expired keeps its token but is owed nothing.
      const expired = bo3Pod();
      expired.priv.guestSessions.delete(2);
      expired.priv.expiredDisconnectedSeats.add(2);
      expect(expired.priv.seatTokens.get(2)).toBe("t2");
      const hold = overlapOnNextSave(expired.priv);
      await betweenGames(expired);
      // Reach guard: the live seat's prompt is recorded while the gate is shut.
      expect(expired.priv.owed.has("seatMessage:1:sideboard:m1:2")).toBe(true);
      expect([...expired.priv.owed.keys()].filter((key) => key.startsWith("seatMessage:2:"))).toEqual([]);
      await hold.release();
      await settle(expired.priv);
      expect([...expired.priv.owed.keys()].filter((key) => key.startsWith("seatMessage:2:"))).toEqual([]);
      expect(countOf(expired.sessions.get(1)!, "draft_bo3_sideboard_prompt")).toBe(1);
      expect(countOf(expired.sessions.get(1)!, "draft_bo3_score_update")).toBe(1);
      expect(expired.priv.owed.size).toBe(0);
      await pod.host.dispose();
      await kicked.host.dispose();
      await expired.host.dispose();
    });

    // ── The ledger's other disciplines ─────────────────────────────────

    it("holds no draft error or commander launch, while the owed kinds are held", async () => {
      vi.useFakeTimers();
      const pod = bo3Pod();
      const overlap = overlapOnNextSave(pod.priv);
      await betweenGames(pod);
      pod.priv.sendToSeat(1, { type: "draft_error", reason: "refused" });
      pod.priv.sendToSeat(1, { type: "draft_commander_launch", launch: {} as never });
      expect([...pod.priv.owed.keys()].filter((key) => key.startsWith("seatMessage:1:")).sort())
        .toEqual(["seatMessage:1:score:m1", "seatMessage:1:sideboard:m1:2"]);
      await overlap.release();
      await settle(pod.priv);
      expect(countOf(pod.sessions.get(1)!, "draft_error")).toBe(0);
      expect(countOf(pod.sessions.get(1)!, "draft_commander_launch")).toBe(0);
      expect(countOf(pod.sessions.get(1)!, "draft_bo3_sideboard_prompt")).toBe(1);
      await pod.host.dispose();
    });

    it.each(["retire", "block", "dispose"] as const)("leaves the ledger empty with seat messages and a tail owed once the host ends by %s", async (end) => {
      vi.useFakeTimers();
      const pod = bo3Pod({ podPolicy: "Competitive" });
      const overlap = overlapOnNextSave(pod.priv);
      await betweenGames(pod);
      expect(pod.priv.owed.has("seatMessage:1:sideboard:m1:2")).toBe(true);
      expect([...pod.priv.owed.keys()].some((key) => key.startsWith("matchTail:"))).toBe(true);
      if (end === "retire") pod.host.retireInstallation();
      else if (end === "block") pod.host.blockInstallation();
      else void pod.host.dispose();
      expect(pod.priv.owed.size).toBe(0);
      // The overlapping save was never written: only a closed host's caller is not told.
      if (end === "dispose") await overlap.release();
      else await expect(overlap.release()).rejects.toThrow("draft host installation");
      await settle(pod.priv);
      for (const session of pod.sessions.values()) expect(countOf(session, "draft_bo3_sideboard_prompt")).toBe(0);
      expect(eventCount(pod.events, "bo3SideboardPromptSent")).toBe(0);
      if (end !== "dispose") await pod.host.dispose();
    });

    it("discards a seat message and a tail recorded under an earlier engine epoch, and delivers them under the live one", async () => {
      vi.useFakeTimers();
      const run = async (epochOffset: number) => {
        const pod = bo3Pod();
        bo3Entry(pod);
        const epoch = pod.priv.engineEpoch + epochOffset;
        pod.priv.recordOwed({
          kind: "seatMessage", epoch, seat: 1, token: "t1", key: "sideboard:m1:2",
          message: {
            type: "draft_bo3_sideboard_prompt", matchId: "m1", gameNumber: 2, score: matchScore, loserSeat: 1, timerMs: 0,
          },
          revision: 0, inFlight: new Map(), acceptedBy: null,
        });
        pod.priv.recordOwed({ kind: "matchTail", epoch, phase: "sideboard", matchId: "m1", gameNumber: 2, timerMs: 0 });
        pod.priv.requestOwedDrain();
        await settle(pod.priv);
        return pod;
      };
      const stale = await run(-1);
      const live = await run(0);
      expect(countOf(stale.sessions.get(1)!, "draft_bo3_sideboard_prompt")).toBe(0);
      expect(eventCount(stale.events, "bo3SideboardPromptSent")).toBe(0);
      expect(stale.priv.owed.size).toBe(0);
      expect(countOf(live.sessions.get(1)!, "draft_bo3_sideboard_prompt")).toBe(1);
      expect(eventCount(live.events, "bo3SideboardPromptSent")).toBe(1);
      await stale.host.dispose();
      await live.host.dispose();
    });

    /** Lets queued work run without waiting for the mutation queue, which a held read keeps busy. */
    const flush = async () => { for (let i = 0; i < 12; i++) await vi.advanceTimersByTimeAsync(0); };

    it("sends a message a live send already discharged once, and the next one owed by the same drain", async () => {
      vi.useFakeTimers();
      const pod = bo3Pod();
      const second = { ...bo3Pairing(1, 2), match_id: "m2" };
      pod.shared.view = simpleDraftingView({ pairings: [bo3Pairing(1, 2), second] });
      const scoreFor = (matchId: string): DraftP2PMessage => ({ type: "draft_bo3_score_update", matchId, scoreA: 1, scoreB: 0 });
      const releaseSave = holdNextSave();
      await inQueue(pod, async () => {
        void pod.priv.persistSessionStrict();
        pod.priv.sendToSeat(1, scoreFor("m1"));
        pod.priv.sendToSeat(1, scoreFor("m2"));
      });
      expect(pod.priv.owed.has("seatMessage:1:score:m1")).toBe(true);
      expect(pod.priv.owed.has("seatMessage:1:score:m2")).toBe(true);

      // Hold the drain's read of the view, then discharge the first entry by a live send.
      let releaseRead!: () => void;
      const held = new Promise<void>((resolve) => { releaseRead = resolve; });
      const view = pod.shared.view;
      (pod.priv.adapter.getViewForSeat as ReturnType<typeof vi.fn>).mockImplementationOnce(async () => {
        await held;
        return view;
      });
      releaseSave();
      await flush();
      expect(pod.priv.owed.has("seatMessage:1:score:m1")).toBe(true);
      expect(pod.sessions.get(1)!.sent).toHaveLength(0);
      pod.priv.sendToSeat(1, scoreFor("m1"));
      releaseRead();
      await settle(pod.priv);
      const scores = pod.sessions.get(1)!.sent.flatMap((m) => (m.type === "draft_bo3_score_update" ? [m.matchId] : []));
      expect(scores.filter((id) => id === "m1")).toHaveLength(1);
      expect(scores.filter((id) => id === "m2")).toHaveLength(1);
      expect(pod.priv.owed.size).toBe(0);
      await pod.host.dispose();
    });

    it("announces a tail once when a live path announced it while the drain's view read was open", async () => {
      vi.useFakeTimers();
      const pod = bo3Pod();
      const tail = { kind: "matchTail", epoch: pod.priv.engineEpoch, phase: "gameStart", matchId: "m1", gameNumber: 2, timerMs: 0 };
      pod.priv.recordOwed(tail);
      let releaseRead!: () => void;
      const held = new Promise<void>((resolve) => { releaseRead = resolve; });
      const view = pod.shared.view;
      (pod.priv.adapter.getViewForSeat as ReturnType<typeof vi.fn>).mockImplementationOnce(async () => {
        await held;
        return view;
      });
      pod.priv.requestOwedDrain();
      await flush();
      expect(eventCount(pod.events, "bo3GameStarted")).toBe(0);
      pod.priv.announceMatchTail(pod.priv.owed.get("matchTail:gameStart:m1:2"));
      expect(eventCount(pod.events, "bo3GameStarted")).toBe(1);
      releaseRead();
      await settle(pod.priv);
      expect(eventCount(pod.events, "bo3GameStarted")).toBe(1);
      await pod.host.dispose();
    });

    describe("a seat send is discharged only when the seat's session accepts it", () => {
      type Wire = { conn: FakeDraftDataConnection; session: DraftPeerSession };
      const wireMessages = async (conn: FakeDraftDataConnection) =>
        Promise.all(conn.sentRaw.map((bytes) => decodeDraftWireMessage(bytes)));
      const wireCount = async (conn: FakeDraftDataConnection, type: string) =>
        (await wireMessages(conn)).filter((m) => m.type === type).length;

      /** A production session over a fake connection whose end runs the host's own disconnect, as the host room wires it. */
      function productionSession(pod: Bo3Pod, seat: number): Wire {
        const conn = new FakeDraftDataConnection();
        const session = createDraftPeerSession(conn as never, {
          onSessionEnd: () => pod.priv.handleGuestDisconnect(seat),
        });
        return { conn, session };
      }
      /** Seats `seat` on a production session. */
      function productionSeat(pod: Bo3Pod, seat: number): Wire {
        const wire = productionSession(pod, seat);
        pod.priv.guestSessions.set(seat, wire.session);
        return wire;
      }
      /** A returning connection for `seat`, through the host's reconnect path. */
      async function productionReconnect(pod: Bo3Pod, seat: number, token: string): Promise<Wire> {
        const wire = productionSession(pod, seat);
        await inQueue(pod, () => pod.priv.handleReconnect(wire.session, token));
        await quiesce(pod);
        return wire;
      }

      // Every encode in these rows runs through one pass-through spy. A row may hold
      // or fail one encode through its hook, and can wait for the encodes in progress,
      // which compress large messages on streams the fake clock does not advance.
      type EncodeHook = (msg: DraftP2PMessage) => Promise<void> | undefined;
      const encoding = { hook: null as EncodeHook | null, pending: new Set<Promise<Uint8Array>>() };
      const spies: Array<{ mockRestore: () => void }> = [];
      beforeEach(() => {
        const real = draftProtocol.encodeDraftWireMessage;
        spies.push(vi.spyOn(draftProtocol, "encodeDraftWireMessage").mockImplementation(async (msg) => {
          const wait = encoding.hook?.(msg);
          if (wait) await wait;
          const encoded = real(msg);
          encoding.pending.add(encoded);
          try {
            return await encoded;
          } finally {
            encoding.pending.delete(encoded);
          }
        }));
      });
      afterEach(() => {
        encoding.hook = null;
        encoding.pending.clear();
        while (spies.length > 0) spies.pop()!.mockRestore();
      });

      /** Lets queued work, and every encode it starts, finish. */
      async function quiesce(pod: Bo3Pod): Promise<void> {
        for (let round = 0; round < 100; round++) {
          await settle(pod.priv);
          if (encoding.pending.size === 0) return;
          await Promise.allSettled([...encoding.pending]);
        }
      }

      /** Holds the first encode of a message of `type` until released; every other message encodes as usual. */
      function holdEncode(type: string) {
        const state = { started: false };
        let started!: () => void;
        const begun = new Promise<void>((resolve) => { started = resolve; });
        let release!: () => void;
        const gate = new Promise<void>((resolve) => { release = resolve; });
        encoding.hook = (msg) => {
          if (state.started || msg.type !== type) return undefined;
          state.started = true;
          started();
          return gate;
        };
        return { begun, release, restore: () => { encoding.hook = null; }, isStarted: () => state.started };
      }
      /** Fails the first encode of a message of `type` on an open session. */
      function failEncodeOnce(type: string) {
        const state = { failed: false };
        encoding.hook = (msg) => {
          if (state.failed || msg.type !== type) return undefined;
          state.failed = true;
          throw new Error("encode failed");
        };
        return state;
      }
      /** Closes the connection while the held send is queued, then lets the encode finish so the send rejects. */
      async function rejectHeld(wire: Wire, hold: ReturnType<typeof holdEncode>, pod: Bo3Pod) {
        await hold.begun;
        wire.conn.simulateClose();
        hold.release();
        await quiesce(pod);
      }

      it("a heal's resumed sideboard authorization rejected by a close reaches the reconnected seat once and executes once", async () => {
        vi.useFakeTimers();
        const pod = intergamePod("Casual");
        unsubmitted(pod);
        const first = productionSeat(pod, 1);
        saves("ok", "ok", "fail");
        pod.host.submitAuthorized(0, sideboardCommand(pod, 0, "sb-0"));
        pod.host.submitAuthorized(1, sideboardCommand(pod, 1, "sb-1"));
        await quiesce(pod);
        // Reach guard: the first authorization's save failed with the guest's command held.
        expect(commandStatus(pod, "sb-1")).toBe("Pending");
        const hold = holdEncode("draft_bo3_intergame_authorized");
        try {
          await vi.advanceTimersByTimeAsync(1_000);
          await quiesce(pod);
          // Reach guards: the heal's pass attempted the send, the close rejected it, and the seat is away.
          expect(hold.isStarted()).toBe(true);
          await rejectHeld(first, hold, pod);
        } finally {
          hold.release();
          hold.restore();
        }
        expect(pod.priv.disconnectedSeats.has(1)).toBe(true);
        expect(await wireCount(first.conn, "draft_bo3_intergame_authorized")).toBe(0);

        const second = await productionReconnect(pod, 1, "t1");
        expect(await wireCount(second.conn, "draft_bo3_intergame_authorized")).toBe(1);
        await second.conn.receiveRaw(await encodeDraftWireMessage({
          type: "draft_bo3_intergame_receipt",
          acknowledgement: commandAcknowledgement(liveCommand(pod, "sb-1")),
          receiptId: "receipt-1",
        }));
        await quiesce(pod);
        expect(commandStatus(pod, "sb-1")).toBe("Receipted");
        expect(await wireCount(second.conn, "draft_bo3_intergame_authorized")).toBe(1);
        await pod.host.dispose();
      });

      it("a queued authorization rejected by a close reaches the reconnected seat once and executes once", async () => {
        vi.useFakeTimers();
        const pod = intergamePod("Casual");
        const first = productionSeat(pod, 1);
        const hold = holdEncode("draft_bo3_intergame_authorized");
        pod.host.submitAuthorized(1, playDrawCommand(pod, 1, "pd-1"));
        await rejectHeld(first, hold, pod);
        hold.restore();
        // Reach guards: the command is Executing, the seat is away, the first connection carried nothing.
        expect(pod.priv.intergameCommands.snapshot().find((c) => c.commandId === "pd-1")?.status).toBe("Executing");
        expect(pod.priv.disconnectedSeats.has(1)).toBe(true);
        expect(await wireCount(first.conn, "draft_bo3_intergame_authorized")).toBe(0);

        const second = await productionReconnect(pod, 1, "t1");
        expect(await wireCount(second.conn, "draft_reconnect_ack")).toBe(1);
        expect(await wireCount(second.conn, "draft_bo3_intergame_authorized")).toBe(1);
        const live = pod.priv.intergameCommands.snapshot().find((c) => c.commandId === "pd-1")!;
        await second.conn.receiveRaw(await encodeDraftWireMessage({
          type: "draft_bo3_intergame_receipt", acknowledgement: commandAcknowledgement(live), receiptId: "receipt-1",
        }));
        await quiesce(pod);
        expect(pod.priv.intergameCommands.snapshot().find((c) => c.commandId === "pd-1")?.status).toBe("Receipted");
        expect(await wireCount(second.conn, "draft_bo3_game_start")).toBe(1);
        expect(eventCount(pod.events, "bo3GameStart")).toBe(1);
        expect(await wireCount(second.conn, "draft_bo3_intergame_authorized")).toBe(1);
        expect(pod.priv.owed.size).toBe(0);
        await pod.host.dispose();
      });

      it("a sideboard prompt rejected by a close reaches the reconnected seat once", async () => {
        vi.useFakeTimers();
        const pod = bo3Pod({ podPolicy: "Casual" });
        const wire = productionSeat(pod, 2);
        const hold = holdEncode("draft_bo3_sideboard_prompt");
        const running = betweenGames(pod);
        await rejectHeld(wire, hold, pod);
        await running;
        hold.restore();
        // Reach guards: nothing reached the first connection, and the seat is away.
        expect(await wireCount(wire.conn, "draft_bo3_sideboard_prompt")).toBe(0);
        expect(pod.priv.disconnectedSeats.has(2)).toBe(true);
        const back = await productionReconnect(pod, 2, "t2");
        expect(await wireCount(back.conn, "draft_bo3_sideboard_prompt")).toBe(1);
        expect(countOf(pod.sessions.get(1)!, "draft_bo3_sideboard_prompt")).toBe(1);
        await pod.host.dispose();
      });

      it("a Casual play/draw prompt rejected by a close reaches the reconnected seat once", async () => {
        vi.useFakeTimers();
        const pod = bo3Pod({ podPolicy: "Casual" });
        const state = bo3Entry(pod, 1);
        const wire = productionSeat(pod, 1);
        const hold = holdEncode("draft_bo3_play_draw_prompt");
        const running = inQueue(pod, () => pod.priv.transitionToPlayDraw("m1", state));
        await rejectHeld(wire, hold, pod);
        await running;
        hold.restore();
        // Reach guard: the send was attempted and nothing reached the first connection.
        expect(hold.isStarted()).toBe(true);
        expect(await wireCount(wire.conn, "draft_bo3_play_draw_prompt")).toBe(0);
        const back = await productionReconnect(pod, 1, "t1");
        expect(await wireCount(back.conn, "draft_bo3_play_draw_prompt")).toBe(1);
        await pod.host.dispose();
      });

      it("a game start rejected by a close reaches the reconnected seat once", async () => {
        vi.useFakeTimers();
        const pod = bo3Pod({ podPolicy: "Casual" });
        bo3Entry(pod, 1);
        const wire = productionSeat(pod, 2);
        const hold = holdEncode("draft_bo3_game_start");
        const running = inQueue(pod, () => pod.priv.resolvePlayDrawChoice("m1", true));
        await rejectHeld(wire, hold, pod);
        await running;
        hold.restore();
        // Reach guard: the send was attempted and nothing reached the first connection.
        expect(hold.isStarted()).toBe(true);
        expect(await wireCount(wire.conn, "draft_bo3_game_start")).toBe(0);
        const back = await productionReconnect(pod, 2, "t2");
        expect(await wireCount(back.conn, "draft_bo3_game_start")).toBe(1);
        expect(countOf(pod.sessions.get(1)!, "draft_bo3_game_start")).toBe(1);
        await pod.host.dispose();
      });

      it("a match start whose send fails on an open session is delivered once by the next drain", async () => {
        vi.useFakeTimers();
        const pod = bo3Pod();
        const { pairing, view } = frozenPairs(pod);
        pod.shared.view = view;
        const wire = productionSeat(pod, 2);
        const encode = failEncodeOnce("draft_match_start");
        await inQueue(pod, () => pod.priv.dispatchMatchLaunch(pairing, view));
        await quiesce(pod);
        // Reach guards: the send was attempted on the live session and failed; the session stays held.
        expect(encode.failed).toBe(true);
        expect(pod.priv.guestSessions.get(2)).toBe(wire.session);
        pod.priv.requestOwedDrain();
        await quiesce(pod);
        expect(await wireCount(wire.conn, "draft_match_start")).toBe(1);
        expect(pod.priv.owed.size).toBe(0);
        await pod.host.dispose();
      });

      it("a match start rejected by a close reaches the reconnected seat once, with the replay and the drain", async () => {
        const pod = bo3Pod();
        const { pairing, view } = frozenPairs(pod);
        pod.shared.view = view;
        const first = productionSeat(pod, 2);
        const hold = holdEncode("draft_match_start");
        await inQueue(pod, () => pod.priv.dispatchMatchLaunch(pairing, view));
        await rejectHeld(first, hold, pod);
        hold.restore();
        // Reach guards: the send was attempted and rejected; nothing reached the first connection.
        expect(hold.isStarted()).toBe(true);
        expect(await wireCount(first.conn, "draft_match_start")).toBe(0);
        const back = await productionReconnect(pod, 2, "t2");
        expect(await wireCount(back.conn, "draft_match_start")).toBe(1);
        expect(pod.priv.owed.size).toBe(0);
        await pod.host.dispose();
      });

      it("a match start reaches the reconnected seat once when the replay's send is also queued while the drain runs", async () => {
        const pod = bo3Pod();
        const { pairing, view } = frozenPairs(pod);
        pod.shared.view = view;
        const first = productionSeat(pod, 2);
        let release!: () => void;
        const gate = new Promise<void>((resolve) => { release = resolve; });
        let started = 0;
        encoding.hook = (msg) => {
          if (msg.type !== "draft_match_start" || started >= 2) return undefined;
          started++;
          return gate;
        };
        await inQueue(pod, () => pod.priv.dispatchMatchLaunch(pairing, view));
        await quiesce(pod);
        first.conn.simulateClose();
        await quiesce(pod);
        const back = productionSession(pod, 2);
        const reconnecting = inQueue(pod, () => pod.priv.handleReconnect(back.session, "t2"));
        for (let i = 0; i < 200 && started < 2; i++) await new Promise<void>((resolve) => setTimeout(resolve, 5));
        // Reach guard: the old send and the replay's send are both held.
        expect(started).toBe(2);
        release();
        await reconnecting;
        await quiesce(pod);
        encoding.hook = null;
        expect(await wireCount(back.conn, "draft_match_start")).toBe(1);
        expect(pod.priv.owed.size).toBe(0);
        await pod.host.dispose();
      });

      it("an authorization re-delivered from Executing with no owed entry, rejected by a close, reaches the reconnected seat once", async () => {
        vi.useFakeTimers();
        const pod = intergamePod("Competitive");
        const ledger = pod.priv.intergameCommands as unknown as {
          hold: (c: unknown) => DraftIntergameCommand;
          authorize: (id: string, ack: unknown) => DraftIntergameCommand | null;
          begin: (id: string, ack: unknown) => object | null;
        };
        const command = playDrawCommand(pod, 1, "pd-r");
        const held = ledger.hold(command);
        ledger.authorize("pd-r", commandAcknowledgement(held));
        ledger.begin("pd-r", commandAcknowledgement(held));
        // Reach guards: Executing, with no owed entry and no dispatched mark, as a restore leaves it.
        expect(pod.priv.intergameCommands.snapshot().find((c) => c.commandId === "pd-r")?.status).toBe("Executing");
        expect(pod.priv.owed.size).toBe(0);
        expect(pod.priv.dispatchedIntergameCommands.has("pd-r")).toBe(false);
        const wire = productionSeat(pod, 1);
        const hold = holdEncode("draft_bo3_intergame_authorized");
        (pod.priv as unknown as { startPlayDrawTimer: (m: string, ms: number) => void }).startPlayDrawTimer("m1", 1_000);
        await vi.advanceTimersByTimeAsync(1_000);
        await rejectHeld(wire, hold, pod);
        hold.restore();
        expect(await wireCount(wire.conn, "draft_bo3_intergame_authorized")).toBe(0);
        const back = await productionReconnect(pod, 1, "t1");
        expect(await wireCount(back.conn, "draft_bo3_intergame_authorized")).toBe(1);
        await pod.host.dispose();
      });

      it("an old session's send that settles after the reconnect does not hold back the new session's delivery", async () => {
        vi.useFakeTimers();
        const pod = intergamePod("Casual");
        const first = productionSeat(pod, 1);
        const hold = holdEncode("draft_bo3_intergame_authorized");
        pod.host.submitAuthorized(1, playDrawCommand(pod, 1, "pd-1"));
        await hold.begun;
        first.conn.simulateClose();
        await quiesce(pod);
        // Reach guard: the seat is away while its old send is still queued.
        expect(pod.priv.disconnectedSeats.has(1)).toBe(true);
        const second = await productionReconnect(pod, 1, "t1");
        hold.release();
        await quiesce(pod);
        hold.restore();
        expect(await wireCount(first.conn, "draft_bo3_intergame_authorized")).toBe(0);
        expect(await wireCount(second.conn, "draft_bo3_intergame_authorized")).toBe(1);
        expect(pod.priv.owed.has("seatMessage:1:intergame:pd-1")).toBe(false);
        expect(pod.priv.dispatchedIntergameCommands.has("pd-1")).toBe(true);
        await pod.host.dispose();
      });

      it("a send accepted while a failed leave held the seat's session aside is not sent again on that session", async () => {
        const pod = bo3Pod();
        const wire = productionSeat(pod, 2);
        const hold = holdEncode("draft_bo3_sideboard_prompt");
        await betweenGames(pod);
        await quiesce(pod);
        // Reach guard: the prompt's send is queued on the seat's session.
        expect(hold.isStarted()).toBe(true);
        let heldDuringSave: unknown = "unset";
        saveDraftHostSession.mockImplementationOnce(async () => {
          heldDuringSave = pod.priv.guestSessions.get(2);
          hold.release();
          await new Promise<void>((resolve) => setTimeout(resolve, 30));
          throw new Error("leave save failed");
        });
        await pod.priv
          .handleGuestMessage(2, { type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "t2" }, wire.session)
          .catch(() => undefined);
        hold.restore();
        // Reach guards: the seat held no session during the save; the same session is restored.
        expect(heldDuringSave).toBeUndefined();
        expect(pod.priv.guestSessions.get(2)).toBe(wire.session);
        expect(await wireCount(wire.conn, "draft_bo3_sideboard_prompt")).toBe(1);
        pod.priv.requestOwedDrain();
        await quiesce(pod);
        expect(await wireCount(wire.conn, "draft_bo3_sideboard_prompt")).toBe(1);
        expect(await wireCount(wire.conn, "draft_bo3_score_update")).toBe(1);
        expect([...pod.priv.owed.keys()].filter((k) => k.startsWith("seatMessage:2:"))).toEqual([]);
        await pod.host.dispose();
      });

      it("the play/draw clock reaching an authorization the reconnect drain has queued sends it once", async () => {
        vi.useFakeTimers();
        const pod = intergamePod("Competitive");
        const first = productionSeat(pod, 1);
        const hold = holdEncode("draft_bo3_intergame_authorized");
        pod.host.submitAuthorized(1, playDrawCommand(pod, 1, "pd-1"));
        await rejectHeld(first, hold, pod);
        hold.restore();
        // The reconnect-end drain's send is held queued while the clock fires.
        const second = holdEncode("draft_bo3_intergame_authorized");
        const back = productionSession(pod, 1);
        await inQueue(pod, () => pod.priv.handleReconnect(back.session, "t1"));
        await quiesce(pod);
        // Reach guard: the reconnect-end drain has an authorization send queued on the new session.
        expect(second.isStarted()).toBe(true);
        const clock = vi.spyOn(pod.priv as unknown as { autoChoosePlayDraw: (m: string) => Promise<void> }, "autoChoosePlayDraw");
        spies.push(clock);
        (pod.priv as unknown as { startPlayDrawTimer: (m: string, ms: number) => void }).startPlayDrawTimer("m1", 1_000);
        await vi.advanceTimersByTimeAsync(1_000);
        await quiesce(pod);
        // Reach guard: the clock fired while the first send was queued.
        expect(clock).toHaveBeenCalledTimes(1);
        second.release();
        await quiesce(pod);
        second.restore();
        expect(await wireCount(back.conn, "draft_bo3_intergame_authorized")).toBe(1);
        expect(pod.priv.owed.has("seatMessage:1:intergame:pd-1")).toBe(false);
        expect(pod.priv.dispatchedIntergameCommands.has("pd-1")).toBe(true);
        await pod.host.dispose();
      });

      it("a score refreshed while its send is queued is sent again with the newer content, once", async () => {
        vi.useFakeTimers();
        const pod = bo3Pod();
        const wire = productionSeat(pod, 1);
        const scoreFor = (scoreA: number): DraftP2PMessage => ({ type: "draft_bo3_score_update", matchId: "m1", scoreA, scoreB: 0 });
        const hold = holdEncode("draft_bo3_score_update");
        pod.priv.sendToSeat(1, scoreFor(1));
        await hold.begun;
        pod.priv.sendToSeat(1, scoreFor(2));
        hold.release();
        await quiesce(pod);
        hold.restore();
        const scores = (await wireMessages(wire.conn)).flatMap((m) => (m.type === "draft_bo3_score_update" ? [m.scoreA] : []));
        expect(scores[scores.length - 1]).toBe(2);
        expect(scores.filter((s) => s === 2)).toHaveLength(1);
        expect(pod.priv.owed.size).toBe(0);
        await pod.host.dispose();
      });

      it("a reconnecting seat whose pause send was rejected is told the standing pause once", async () => {
        vi.useFakeTimers();
        const pod = bo3Pod();
        const wire = productionSeat(pod, 1);
        const hold = holdEncode("draft_paused");
        pod.host.requestPause();
        await rejectHeld(wire, hold, pod);
        hold.restore();
        // Reach guards: the other seat got the pause; the rejected connection got none.
        expect(countOf(pod.sessions.get(2)!, "draft_paused")).toBe(1);
        expect(await wireCount(wire.conn, "draft_paused")).toBe(0);
        const back = await productionReconnect(pod, 1, "t1");
        expect((await wireMessages(back.conn)).filter((m) => m.type === "draft_paused" && m.reason === DraftPauseReason.PausedByHost)).toHaveLength(1);
        await pod.host.dispose();
      });

      it("a host resume before the away seat returns sends it no pause", async () => {
        const pod = bo3Pod();
        const wire = productionSeat(pod, 1);
        const hold = holdEncode("draft_paused");
        pod.host.requestPause();
        await rejectHeld(wire, hold, pod);
        hold.restore();
        pod.host.requestResume();
        await quiesce(pod);
        // Reach guard: the host resumed while the seat was away.
        expect((pod.priv as unknown as { manualPause: boolean }).manualPause).toBe(false);
        const back = await productionReconnect(pod, 1, "t1");
        expect(await wireCount(back.conn, "draft_paused")).toBe(0);
        expect(await wireCount(back.conn, "draft_resumed")).toBe(1);
        await pod.host.dispose();
      });

      it("a returning seat is told the pause's current reason, not the one it missed", async () => {
        const pod = bo3Pod();
        const wire = productionSeat(pod, 1);
        const other = productionSeat(pod, 2);
        const hold = holdEncode("draft_paused");
        pod.host.requestPause();
        await rejectHeld(wire, hold, pod);
        hold.restore();
        // Reach guard: the returning seat's pause send was the one rejected; the other seat got it.
        expect(await wireCount(wire.conn, "draft_paused")).toBe(0);
        expect(await wireCount(other.conn, "draft_paused")).toBe(1);
        // The other seat goes away through its own production session's end.
        other.conn.simulateClose();
        await quiesce(pod);
        pod.host.requestResume();
        await quiesce(pod);
        // Reach guards: the other seat is away, the host resumed, and the pod stays paused for the away seat.
        expect(pod.priv.disconnectedSeats.has(2)).toBe(true);
        expect((pod.priv as unknown as { manualPause: boolean }).manualPause).toBe(false);
        expect((pod.priv as unknown as { paused: boolean }).paused).toBe(true);
        const back = await productionReconnect(pod, 1, "t1");
        const pauses = (await wireMessages(back.conn)).filter((m) => m.type === "draft_paused");
        expect(pauses).toHaveLength(1);
        expect(pauses[0]).toMatchObject({ reason: DraftPauseReason.PlayerDisconnected });
        await pod.host.dispose();
      });

      it("a prompt whose send fails on an open session stays owed for the next drain", async () => {
        vi.useFakeTimers();
        const pod = bo3Pod({ podPolicy: "Casual" });
        const wire = productionSeat(pod, 2);
        const encode = failEncodeOnce("draft_bo3_sideboard_prompt");
        await betweenGames(pod);
        await quiesce(pod);
        // Reach guard: the send was attempted on the open session and failed.
        expect(encode.failed).toBe(true);
        pod.priv.requestOwedDrain();
        await quiesce(pod);
        expect(await wireCount(wire.conn, "draft_bo3_sideboard_prompt")).toBe(1);
        await pod.host.dispose();
      });
    });

    /**
     * A committed transition whose save failed: once storage heals, the host
     * performs the continuation the transition's success path would have
     * performed, exactly once, from the committed state.
     */
    describe("heal continuation", () => {
      type HealHost = OwedHost & {
        resultState: { kind: string };
        picksThisRound: Set<number>;
        timerContext: string | null;
        engineEpoch: number;
        enqueueAuthoritativeMutation: (operation: () => Promise<void>) => Promise<void>;
      };
      type HealPod = {
        host: P2PDraftHost;
        priv: HealHost;
        events: DraftHostEvent[];
        sessions: Map<number, OwedSession>;
      };

      beforeEach(() => {
        vi.useFakeTimers();
        saveDraftHostSession.mockReset();
        saveDraftHostSession.mockResolvedValue(undefined);
      });

      /**
       * A started persistent pod wired as `owedPod` wires one, for the kind,
       * policy and backup the row needs; only `guests` hold a recording session.
       */
      function healPod(options: {
        podSize: number;
        guests: number[];
        adapter: Record<string, ReturnType<typeof vi.fn>>;
        kind?: "Premier" | "Traditional";
        podPolicy?: "Casual" | "Competitive";
        backupEndpoint?: string;
      }): HealPod {
        const host = new P2PDraftHost(
          { id: "host-peer" } as never,
          () => () => {},
          { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } } as never,
          options.kind ?? "Premier", options.podSize, "Host", "Swiss", options.podPolicy ?? "Casual", 60_000,
          "heal-pod", "ABCDE", options.backupEndpoint,
        );
        const priv = host as unknown as HealHost;
        const events: DraftHostEvent[] = [];
        host.onEvent((event) => { events.push(event); });
        const sessions = new Map<number, OwedSession>();
        priv.draftStarted = true;
        priv.activePodSize = options.podSize;
        for (const seat of options.guests) {
          const session = fakeSession();
          sessions.set(seat, session);
          priv.guestSessions.set(seat, session);
          priv.seatTokens.set(seat, `t${seat}`);
          priv.seatNames.set(seat, `Guest ${seat}`);
        }
        priv.adapter = options.adapter;
        // The pick-clock arm reads the published projection; give the pod the
        // clock its policy implies so the timing tests exercise the same
        // authority the banner uses.
        Reflect.set(
          priv,
          "lobbyMetadata",
          draftLobbyMetadataFixture({
            pick_clock: options.podPolicy === "Competitive" ? "Timed" : "Untimed",
          }),
        );
        return { host, priv, events, sessions };
      }

      // The backup host the other backup suites use; `fetch` is replaced in every row that sets it.
      const BACKUP_URL = "https://backup.example";
      const everyGuest = (podSize: number) => Array.from({ length: podSize - 1 }, (_, index) => index + 1);

      /** Every queued mutation, the drain and the heal pass behind them included. */
      async function settleAll(priv: HealHost): Promise<void> {
        await settle(priv);
        await settle(priv);
      }

      /** The host's own durability retry, with no player action and no view read. */
      async function heal(priv: HealHost): Promise<void> {
        await vi.advanceTimersByTimeAsync(10_000);
        await settleAll(priv);
      }

      const startsOf = (pod: HealPod) => [...pod.sessions.values()]
        .map((session) => countOf(session, "draft_match_start"));
      const launchedMatchesOf = (pod: HealPod) => [...pod.sessions.values()].map((session) => session.sent
        .filter((message) => message.type === "draft_match_start")
        .map((message) => (message as { launch: { matchId: string } }).launch.matchId));
      const lastStatusOf = (session: OwedSession) => session.sent
        .filter((message) => message.type === "draft_state_update")
        .map((message) => (message as unknown as { view: { status: string } }).view.status)
        .at(-1);
      const pickedSeats = (events: DraftHostEvent[]) => events
        .filter((event) => event.type === "pickReceived")
        .map((event) => (event as { seatIndex: number }).seatIndex);
      const errorReasonsTo = (session: OwedSession) => session.sent
        .filter((message) => message.type === "draft_error")
        .map((message) => (message as { reason?: string }).reason);

      async function withBackupFetch<T>(body: (fetchMock: ReturnType<typeof vi.fn>) => Promise<T>): Promise<T> {
        const fetchMock = vi.fn(async () => new Response("", { status: 200 }));
        const originalFetch = globalThis.fetch;
        globalThis.fetch = fetchMock as unknown as typeof fetch;
        try {
          return await body(fetchMock);
        } finally {
          globalThis.fetch = originalFetch;
        }
      }
      const deletesOf = (fetchMock: ReturnType<typeof vi.fn>) => fetchMock.mock.calls
        .filter((call) => (call[1] as RequestInit | undefined)?.method === "DELETE").length;

      /**
       * Starts a quiesce at the k-th engine view read after `arm()`, the way a
       * replacement installation's quiesce of its predecessor lands at any await
       * of a running mutation. `fallback()` quiesces afterwards when that read
       * never came, so a host that makes fewer reads still reaches the row's
       * assertions.
       */
      function quiesceAtRead(host: P2PDraftHost, getView: ReturnType<typeof vi.fn>, k: number) {
        let armedAt = -1;
        let quiesce: Promise<void> | null = null;
        const read = getView.getMockImplementation()!;
        getView.mockImplementation(async (...args: unknown[]) => {
          if (armedAt >= 0 && quiesce === null && getView.mock.calls.length - armedAt === k) {
            quiesce = host.quiesceInstallation();
          }
          return (read as (...readArgs: unknown[]) => Promise<DraftPlayerView>)(...args);
        });
        return {
          arm: () => { if (armedAt < 0) armedAt = getView.mock.calls.length; },
          async fallback() {
            if (quiesce === null) quiesce = host.quiesceInstallation();
            await quiesce;
          },
        };
      }

      it("continues a round advance whose save failed when a view read heals it", async () => {
        const adapter = roundFlowEngine(8);
        const pod = healPod({ podSize: 8, guests: everyGuest(8), adapter });
        saveDraftHostSession.mockRejectedValueOnce(new Error("advance save failed"));
        await pod.host.advanceRound();
        await pod.host.getHostView();
        for (let i = 0; i < 20; i++) await pod.priv.mutationQueue;
        expect(adapter.generatePairings).toHaveBeenCalledOnce();
        expect(startsOf(pod)).toEqual([1, 1, 1, 1, 1, 1, 1]);
        expect(eventCount(pod.events, "matchStart")).toBe(1);
        await pod.host.dispose();
      });

      it("repeats nothing of a continued round advance when a later save fails and heals", async () => {
        const adapter = roundFlowEngine(8);
        const pod = healPod({ podSize: 8, guests: everyGuest(8), adapter });
        saveDraftHostSession.mockRejectedValueOnce(new Error("advance save failed"));
        await pod.host.advanceRound();
        await heal(pod.priv);
        expect(adapter.generatePairings).toHaveBeenCalledOnce();

        saveDraftHostSession.mockRejectedValueOnce(new Error("later save failed"));
        await expect(pod.priv.persistSessionStrict()).rejects.toThrow("later save failed");
        await heal(pod.priv);
        expect(pod.priv.resultState.kind).toBe("clean");
        expect(adapter.generatePairings).toHaveBeenCalledOnce();
        expect(startsOf(pod)).toEqual([1, 1, 1, 1, 1, 1, 1]);
        expect(eventCount(pod.events, "matchStart")).toBe(1);
        await pod.host.dispose();
      });

      it("keeps a continuation a quiesce refused while it was queued, and runs it once on the resume", async () => {
        const adapter = roundFlowEngine(8);
        const pod = healPod({ podSize: 8, guests: everyGuest(8), adapter });
        let quiesce: Promise<void> | null = null;
        // The heal's drain announces the advance while the continuation is still queued.
        pod.host.onEvent((event) => {
          if (event.type === "roundAdvanced" && quiesce === null) quiesce = pod.host.quiesceInstallation();
        });
        saveDraftHostSession.mockRejectedValueOnce(new Error("advance save failed"));
        await pod.host.advanceRound();
        expect(eventCount(pod.events, "roundAdvanced")).toBe(0);
        await heal(pod.priv);
        await quiesce;
        expect(quiesce).not.toBeNull();
        expect(pod.host.canResumeInstallation).toBe(true);
        expect(adapter.generatePairings).not.toHaveBeenCalled();

        pod.host.resumeInstallation(null, null);
        await settleAll(pod.priv);
        await vi.advanceTimersByTimeAsync(30_000);
        await settleAll(pod.priv);
        expect(pod.priv.resultState.kind).toBe("clean");
        expect(adapter.advanceRound).toHaveBeenCalledOnce();
        expect(eventCount(pod.events, "roundAdvanced")).toBe(1);
        expect(adapter.generatePairings).toHaveBeenCalledOnce();
        expect(startsOf(pod)).toEqual([1, 1, 1, 1, 1, 1, 1]);
        expect(eventCount(pod.events, "matchStart")).toBe(1);
        for (const session of pod.sessions.values()) expect(lastStatusOf(session)).toBe("MatchInProgress");
        await pod.host.dispose();
      });

      // Reads 1 to 3 precede the owing continuation, so the pass stops and the
      // pairings wait for the resume; read 4 is the owing continuation's own, so
      // it runs to its end under the quiesce and the resume repeats nothing.
      it.each([[1, 0], [2, 0], [3, 0], [4, 1]])(
        "runs a continued round advance once when a quiesce lands at heal read %i (%i generations before the resume)",
        async (read, generatedAtQuiesce) => {
          const adapter = roundFlowEngine(8);
          const pod = healPod({ podSize: 8, guests: everyGuest(8), adapter });
          const at = quiesceAtRead(pod.host, adapter.getViewForSeat, read);
          let sawAdvance = false;
          // Armed at the drain's last delivery of the heal.
          pod.host.onEvent((event) => {
            if (event.type === "roundAdvanced") sawAdvance = true;
            else if (event.type === "viewUpdated" && sawAdvance) at.arm();
          });
          saveDraftHostSession.mockRejectedValueOnce(new Error("advance save failed"));
          await pod.host.advanceRound();
          expect(eventCount(pod.events, "roundAdvanced")).toBe(0);
          await heal(pod.priv);
          await at.fallback();
          expect(pod.host.canResumeInstallation).toBe(true);
          expect(adapter.generatePairings).toHaveBeenCalledTimes(generatedAtQuiesce);

          pod.host.resumeInstallation(null, null);
          await settleAll(pod.priv);
          await vi.advanceTimersByTimeAsync(30_000);
          await settleAll(pod.priv);
          expect(pod.priv.resultState.kind).toBe("clean");
          expect(adapter.advanceRound).toHaveBeenCalledOnce();
          expect(eventCount(pod.events, "roundAdvanced")).toBe(1);
          expect(adapter.generatePairings).toHaveBeenCalledOnce();
          expect(startsOf(pod)).toEqual([1, 1, 1, 1, 1, 1, 1]);
          expect(eventCount(pod.events, "matchStart")).toBe(1);
          for (const session of pod.sessions.values()) expect(lastStatusOf(session)).toBe("MatchInProgress");
          await pod.host.dispose();
        },
      );

      it("finishes a pairing generation a quiesce lands in, and repeats nothing on the resume", async () => {
        const adapter = roundFlowEngine(8);
        const pod = healPod({ podSize: 8, guests: everyGuest(8), adapter });
        let quiesce: Promise<void> | null = null;
        const generate = adapter.generatePairings.getMockImplementation()!;
        adapter.generatePairings.mockImplementation(async () => {
          if (quiesce === null) quiesce = pod.host.quiesceInstallation();
          return (generate as () => Promise<DraftPlayerView>)();
        });
        saveDraftHostSession.mockRejectedValueOnce(new Error("advance save failed"));
        await pod.host.advanceRound();
        await heal(pod.priv);
        if (quiesce === null) quiesce = pod.host.quiesceInstallation();
        await quiesce;
        expect(pod.host.canResumeInstallation).toBe(true);

        pod.host.resumeInstallation(null, null);
        await settleAll(pod.priv);
        await vi.advanceTimersByTimeAsync(30_000);
        await settleAll(pod.priv);
        expect(pod.priv.resultState.kind).toBe("clean");
        expect(adapter.generatePairings).toHaveBeenCalledOnce();
        expect(startsOf(pod)).toEqual([1, 1, 1, 1, 1, 1, 1]);
        expect(eventCount(pod.events, "matchStart")).toBe(1);
        for (const session of pod.sessions.values()) expect(lastStatusOf(session)).toBe("MatchInProgress");
        await pod.host.dispose();
      });

      // Read 1 precedes the bot picks, so they wait for the resume; read 2 is
      // the owing continuation's own, so the bots pick under the quiesce.
      it.each([[1, [0]], [2, [0, 1, 2]]] as const)(
        "picks for each bot once after a failed pick save when a quiesce lands at heal read %i (picks %j before the resume)",
        async (read, picksAtQuiesce) => {
          const engine = pickFlowEngine([false, true, true]);
          const pod = healPod({ podSize: 3, guests: [], adapter: engine.adapter });
          const at = quiesceAtRead(pod.host, engine.adapter.getViewForSeat, read);
          saveDraftHostSession.mockRejectedValueOnce(new Error("pick save failed"));
          await expect(pod.host.submitHostPick(["p1-s0"])).rejects.toThrow("pick save failed");
          at.arm();
          await heal(pod.priv);
          await at.fallback();
          expect(pod.host.canResumeInstallation).toBe(true);
          expect(engine.log).toEqual([...picksAtQuiesce]);

          pod.host.resumeInstallation(null, null);
          await settleAll(pod.priv);
          await vi.advanceTimersByTimeAsync(30_000);
          await settleAll(pod.priv);
          expect(pod.priv.resultState.kind).toBe("clean");
          expect(engine.log).toEqual([0, 1, 2]);
          expect(engine.pickNumber()).toBe(2);
          await pod.host.dispose();
        },
      );

      it("finishes the bot picks a quiesce lands in under a pick clock, and repeats nothing on the resume", async () => {
        const engine = pickFlowEngine([false, true, true], "Competitive");
        const pod = healPod({ podSize: 3, guests: [], adapter: engine.adapter, podPolicy: "Competitive" });
        saveDraftHostSession.mockRejectedValueOnce(new Error("pick save failed"));
        await expect(pod.host.submitHostPick(["p1-s0"])).rejects.toThrow("pick save failed");
        let quiesce: Promise<void> | null = null;
        pod.host.onEvent((event) => {
          if (event.type === "pickReceived" && quiesce === null) quiesce = pod.host.quiesceInstallation();
        });
        await heal(pod.priv);
        if (quiesce === null) quiesce = pod.host.quiesceInstallation();
        await quiesce;
        expect(pod.host.canResumeInstallation).toBe(true);

        pod.host.resumeInstallation(null, null);
        await settleAll(pod.priv);
        expect(engine.log).toEqual([0, 1, 2]);
        expect(engine.pickNumber()).toBe(2);
        await pod.host.dispose();
      });

      it("launches the remaining pairings once when a launch save fails part-way", async () => {
        const adapter = roundFlowEngine(8);
        const pod = healPod({ podSize: 8, guests: everyGuest(8), adapter });
        // Saves: the advance, the pairings, the first table's launch, then the second's (fails).
        saveDraftHostSession
          .mockResolvedValueOnce(undefined)
          .mockResolvedValueOnce(undefined)
          .mockResolvedValueOnce(undefined)
          .mockRejectedValueOnce(new Error("launch save failed"));
        await pod.host.advanceRound();
        await heal(pod.priv);
        expect(pod.priv.resultState.kind).toBe("clean");
        expect([...pod.sessions.entries()].map(([seat, session]) => [seat, countOf(session, "draft_match_start")]))
          .toEqual([[1, 1], [2, 1], [3, 1], [4, 1], [5, 1], [6, 1], [7, 1]]);
        await pod.host.dispose();
      });

      it("keeps the heal owed when a launch save fails inside the healed pass, and launches the rest once at the retry", async () => {
        const adapter = roundFlowEngine(8);
        const pod = healPod({ podSize: 8, guests: everyGuest(8), adapter });
        // Saves: the advance, the pairings, the first launch, the second launch (fails), the
        // heal's flush, then the healed pass's next launch (fails).
        saveDraftHostSession
          .mockResolvedValueOnce(undefined)
          .mockResolvedValueOnce(undefined)
          .mockResolvedValueOnce(undefined)
          .mockRejectedValueOnce(new Error("launch save failed"))
          .mockResolvedValueOnce(undefined)
          .mockRejectedValueOnce(new Error("healed launch save failed"));
        await pod.host.advanceRound();
        await settleAll(pod.priv);
        // Reach guards: the healed pass's launches entry met its own failed save.
        expect(pod.events).toContainEqual({ type: "error", message: "Failed to launch matches: healed launch save failed" });
        expect(startsOf(pod)).toEqual([1, 1, 1, 0, 0, 0, 0]);
        await heal(pod.priv);
        await heal(pod.priv);
        expect(pod.priv.resultState.kind).toBe("clean");
        expect(startsOf(pod)).toEqual([1, 1, 1, 1, 1, 1, 1]);
        await pod.host.dispose();
      });

      it("sends the second of a pair's two launches once, and the first not again, when the second's save fails", async () => {
        const adapter = roundFlowEngine(4, { kind: "Traditional", matchType: "Bo3" });
        const pod = healPod({ podSize: 4, guests: everyGuest(4), adapter, kind: "Traditional" });
        // Saves: the advance, the pairings, both launches of the first table, then
        // the first launch of the second (fails).
        saveDraftHostSession
          .mockResolvedValueOnce(undefined)
          .mockResolvedValueOnce(undefined)
          .mockResolvedValueOnce(undefined)
          .mockResolvedValueOnce(undefined)
          .mockRejectedValueOnce(new Error("launch save failed"));
        await pod.host.advanceRound();
        await heal(pod.priv);
        expect([...pod.sessions.entries()].map(([seat, session]) => [seat, countOf(session, "draft_match_start")]))
          .toEqual([[1, 1], [2, 1], [3, 1]]);
        await pod.host.dispose();
      });

      it("generates the pairings once and launches them when the last deck's save fails and heals", async () => {
        const adapter = roundFlowEngine(2, { status: "Deckbuilding" });
        const pod = healPod({ podSize: 2, guests: [1], adapter });
        const guest = pod.sessions.get(1)!;
        saveDraftHostSession.mockRejectedValueOnce(new Error("deck save failed"));
        pod.priv.handleGuestSessionMessage(1, deckCommand("submission-1"), guest);
        await vi.waitFor(() => expect(countOf(guest, "draft_error")).toBe(1));
        await heal(pod.priv);
        expect(pod.priv.resultState.kind).toBe("clean");
        expect(adapter.generatePairings).toHaveBeenCalledOnce();
        expect(countOf(guest, "draft_match_start")).toBe(1);
        await pod.host.dispose();
      });

      it("picks for each bot once when a human pick's save fails in a pod with no clock", async () => {
        const engine = pickFlowEngine([false, true, true]);
        const pod = healPod({ podSize: 3, guests: [], adapter: engine.adapter });
        saveDraftHostSession.mockRejectedValueOnce(new Error("pick save failed"));
        await expect(pod.host.submitHostPick(["p1-s0"])).rejects.toThrow("pick save failed");
        await heal(pod.priv);
        expect(pod.priv.resultState.kind).toBe("clean");
        expect(engine.log).toEqual([0, 1, 2]);
        expect(engine.pickNumber()).toBe(2);
        await pod.host.dispose();
      });

      it("picks only for the bots still owing a pick when a bot's save fails part-way", async () => {
        const engine = pickFlowEngine([false, true, true]);
        const pod = healPod({ podSize: 3, guests: [], adapter: engine.adapter });
        saveDraftHostSession
          .mockResolvedValueOnce(undefined)
          .mockRejectedValueOnce(new Error("bot save failed"));
        await expect(pod.host.submitHostPick(["p1-s0"])).rejects.toThrow("bot save failed");
        expect(engine.log).toEqual([0, 1]);
        await heal(pod.priv);
        expect(engine.log).toEqual([0, 1, 2]);
        await pod.host.dispose();
      });

      it("does not pick again for a bot that already picked this step when a later human picks", async () => {
        const engine = pickFlowEngine([false, false, false, true]);
        const pod = healPod({ podSize: 4, guests: [1, 2], adapter: engine.adapter });
        const guest = pod.sessions.get(1)!;
        await pod.host.submitHostPick(["p1-s0"]);
        expect(engine.log).toEqual([0, 3]);
        pod.priv.handleGuestSessionMessage(1, { type: "draft_pick", cardInstanceIds: ["p1-s1"] }, guest);
        await settleAll(pod.priv);
        // Reach guard: the guest's pick was applied and acknowledged.
        expect(engine.log).toEqual([0, 3, 1]);
        expect(countOf(guest, "draft_pick_ack")).toBe(1);
        expect(errorReasonsTo(guest)).toEqual([]);
        expect(eventCount(pod.events, "error")).toBe(0);
        await pod.host.dispose();
      });

      it("deletes the backup once when a direct final result's save fails and heals", async () => {
        await withBackupFetch(async (fetchMock) => {
          const adapter = roundFlowEngine(2, { status: "MatchInProgress" });
          const pod = healPod({ podSize: 2, guests: [1], adapter, backupEndpoint: BACKUP_URL });
          saveDraftHostSession.mockRejectedValueOnce(new Error("result save failed"));
          await expect(pod.host.reportMatchResult("r1-t0", 0)).rejects.toThrow("result save failed");
          await heal(pod.priv);
          expect(pod.priv.resultState.kind).toBe("clean");
          expect(deletesOf(fetchMock)).toBe(1);
          await pod.host.dispose();
        });
      });

      it("reports nothing for a launched pairing whose two seats are replaced mid-match when a save heals", async () => {
        const adapter = roundFlowEngine(4);
        const pod = healPod({ podSize: 4, guests: everyGuest(4), adapter });
        await pod.host.advanceRound();
        await settleAll(pod.priv);
        expect(launchedMatchesOf(pod)).toEqual([["r2-t0"], ["r2-t1"], ["r2-t1"]]);
        await pod.host.replaceSeatWithBot(2);
        await settleAll(pod.priv);
        saveDraftHostSession.mockRejectedValueOnce(new Error("replacement save failed"));
        await pod.host.replaceSeatWithBot(3);
        await settleAll(pod.priv);
        expect(pod.priv.resultState.kind).not.toBe("clean");

        await heal(pod.priv);
        expect(pod.priv.resultState.kind).toBe("clean");
        expect(adapter.replaceSeatWithBot).toHaveBeenCalledTimes(2);
        expect(adapter.reportMatchResult).not.toHaveBeenCalled();
        expect(startsOf(pod)).toEqual([1, 1, 1]);
        await pod.host.dispose();
      });

      it("deletes a completed pod's backup once, and later heals delete nothing more", async () => {
        await withBackupFetch(async (fetchMock) => {
          const adapter = roundFlowEngine(2, { status: "MatchInProgress" });
          const pod = healPod({ podSize: 2, guests: [1], adapter, backupEndpoint: BACKUP_URL });
          await pod.host.overrideMatchResult("r1-t0", 0);
          await settleAll(pod.priv);
          expect((await adapter.getViewForSeat()).status).toBe("Complete");
          expect(deletesOf(fetchMock)).toBe(1);

          saveDraftHostSession.mockRejectedValueOnce(new Error("pause save failed"));
          pod.host.requestPause();
          await settleAll(pod.priv);
          await heal(pod.priv);
          expect(pod.priv.resultState.kind).toBe("clean");
          saveDraftHostSession.mockRejectedValueOnce(new Error("resume save failed"));
          pod.host.requestResume();
          await settleAll(pod.priv);
          await heal(pod.priv);
          expect(pod.priv.resultState.kind).toBe("clean");
          expect(deletesOf(fetchMock)).toBe(1);
          await pod.host.dispose();
        });
      });

      it("deletes the backup once when a queued final result's save fails and heals, and a later heal adds none", async () => {
        await withBackupFetch(async (fetchMock) => {
          const adapter = roundFlowEngine(2, { status: "MatchInProgress" });
          const pod = healPod({ podSize: 2, guests: [1], adapter, backupEndpoint: BACKUP_URL });
          saveDraftHostSession.mockRejectedValueOnce(new Error("result save failed"));
          await expect(pod.host.overrideMatchResult("r1-t0", 0)).rejects.toThrow("result save failed");
          expect(deletesOf(fetchMock)).toBe(0);
          await heal(pod.priv);
          expect(pod.priv.resultState.kind).toBe("clean");
          expect(deletesOf(fetchMock)).toBe(1);

          saveDraftHostSession.mockRejectedValueOnce(new Error("pause save failed"));
          pod.host.requestPause();
          await settleAll(pod.priv);
          await heal(pod.priv);
          expect(deletesOf(fetchMock)).toBe(1);
          await pod.host.dispose();
        });
      });

      it.each([["with no failure", false], ["healed", true]] as const)(
        "deletes no backup for a pod its last deck completes (%s)",
        async (_label, failedSave) => {
          await withBackupFetch(async (fetchMock) => {
            const adapter = roundFlowEngine(2, { status: "Deckbuilding", completeOnDeck: true });
            const pod = healPod({ podSize: 2, guests: [1], adapter, backupEndpoint: BACKUP_URL });
            if (failedSave) saveDraftHostSession.mockRejectedValueOnce(new Error("deck save failed"));
            pod.priv.handleGuestSessionMessage(1, deckCommand("submission-1"), pod.sessions.get(1)!);
            await settleAll(pod.priv);
            await heal(pod.priv);
            expect(pod.priv.resultState.kind).toBe("clean");
            expect((await adapter.getViewForSeat()).status).toBe("Complete");
            expect(deletesOf(fetchMock)).toBe(0);
            await pod.host.dispose();
          });
        },
      );

      it("picks for no bot while paused after a failed pick save heals, then once after the resume", async () => {
        const engine = pickFlowEngine([false, true, true]);
        const pod = healPod({ podSize: 3, guests: [], adapter: engine.adapter });
        saveDraftHostSession.mockRejectedValueOnce(new Error("pick save failed"));
        await expect(pod.host.submitHostPick(["p1-s0"])).rejects.toThrow("pick save failed");
        pod.host.requestPause();
        await settleAll(pod.priv);
        await heal(pod.priv);
        expect(pod.priv.resultState.kind).toBe("clean");
        expect(pod.host.isPaused).toBe(true);
        expect(engine.log).toEqual([0]);

        pod.host.requestResume();
        await settleAll(pod.priv);
        await heal(pod.priv);
        expect(pod.host.isPaused).toBe(false);
        expect(engine.log).toEqual([0, 1, 2]);
        expect(engine.pickNumber()).toBe(2);
        await pod.host.dispose();
      });

      it("continues nothing once the host's engine epoch moves before the queued pass runs", async () => {
        const adapter = roundFlowEngine(8);
        const pod = healPod({ podSize: 8, guests: everyGuest(8), adapter });
        saveDraftHostSession.mockRejectedValueOnce(new Error("advance save failed"));
        await pod.host.advanceRound();
        // Hold the pass behind a running mutation, then end this host's authority.
        let release!: () => void;
        const held = new Promise<void>((resolve) => { release = resolve; });
        const blocker = pod.priv.enqueueAuthoritativeMutation(async () => { await held; });
        await vi.advanceTimersByTimeAsync(1_000);
        expect(pod.priv.resultState.kind).toBe("clean");
        pod.priv.engineEpoch += 1;
        release();
        await blocker;
        await settleAll(pod.priv);
        expect(adapter.generatePairings).not.toHaveBeenCalled();
        await pod.host.dispose();
      });

      it("ends the pass when a continuation's own save fails, and finishes once at the next heal", async () => {
        const adapter = roundFlowEngine(8);
        const pod = healPod({ podSize: 8, guests: everyGuest(8), adapter });
        // Saves: the advance (fails), the retry's flush, the pairings (fails).
        saveDraftHostSession
          .mockRejectedValueOnce(new Error("advance save failed"))
          .mockResolvedValueOnce(undefined)
          .mockRejectedValueOnce(new Error("pairings save failed"));
        await pod.host.advanceRound();
        await vi.advanceTimersByTimeAsync(1_000);
        for (let i = 0; i < 20; i++) await pod.priv.mutationQueue;
        expect(adapter.generatePairings).toHaveBeenCalledOnce();
        expect(pod.priv.resultState.kind).not.toBe("clean");
        expect(startsOf(pod)).toEqual([0, 0, 0, 0, 0, 0, 0]);

        await heal(pod.priv);
        expect(pod.priv.resultState.kind).toBe("clean");
        expect(adapter.generatePairings).toHaveBeenCalledOnce();
        expect(startsOf(pod)).toEqual([1, 1, 1, 1, 1, 1, 1]);
        await pod.host.dispose();
      });

      it("ends a healed pass that an engine refusal stops, and later saves run it no more", async () => {
        const engine = pickFlowEngine([false, true, true]);
        const submit = engine.adapter.submitPickForSeat.getMockImplementation()!;
        engine.adapter.submitPickForSeat.mockImplementation(async (seat: number) => {
          if (seat === 1) throw new Error("bot pick refused");
          return (submit as (s: number) => Promise<DraftPlayerView>)(seat);
        });
        const pod = healPod({ podSize: 3, guests: [], adapter: engine.adapter });
        const refusals = () => engine.adapter.submitPickForSeat.mock.calls.filter(([seat]) => seat === 1).length;
        saveDraftHostSession.mockRejectedValueOnce(new Error("pick save failed"));
        await expect(pod.host.submitHostPick(["p1-s0"])).rejects.toThrow("pick save failed");
        await heal(pod.priv);
        // Reach guard: the healed pass reached the refused bot pick.
        expect(refusals()).toBeGreaterThan(0);
        const persist = (pod.priv as unknown as { persistSessionStrict: () => Promise<void> }).persistSessionStrict;
        for (let i = 0; i < 2; i++) {
          await pod.priv.enqueueAuthoritativeMutation(() => persist.call(pod.priv));
          await settleAll(pod.priv);
        }
        expect(refusals()).toBe(1);
        await pod.host.dispose();
      });

      it("keeps the heal owed when an engine refusal ends a healed pass a quiesce has stopped, and picks for each bot once on the resume", async () => {
        const engine = pickFlowEngine([false, true, true]);
        const submit = engine.adapter.submitPickForSeat.getMockImplementation()!;
        let refused = false;
        let quiesced = null as Promise<void> | null;
        // The healed pass's first bot pick meets a replacement's quiesce and a
        // one-off engine refusal, neither of them a failed save.
        engine.adapter.submitPickForSeat.mockImplementation(async (seat: number) => {
          if (seat === 1 && !refused && pod.priv.resultState.kind === "clean") {
            refused = true;
            quiesced = pod.host.quiesceInstallation();
            throw new Error("bot pick refused once");
          }
          return (submit as (s: number) => Promise<DraftPlayerView>)(seat);
        });
        const pod = healPod({ podSize: 3, guests: [], adapter: engine.adapter });
        saveDraftHostSession.mockRejectedValueOnce(new Error("pick save failed"));
        await expect(pod.host.submitHostPick(["p1-s0"])).rejects.toThrow("pick save failed");
        await heal(pod.priv);
        await quiesced;
        // Reach guards: the refusal ran inside the healed pass, and the host quiesced.
        expect(refused).toBe(true);
        expect(pod.host.canResumeInstallation).toBe(true);
        // The replacement is cancelled: the predecessor resumes, as the install adapter does.
        pod.host.resumeInstallation(null, null);
        await settleAll(pod.priv);
        await vi.advanceTimersByTimeAsync(30_000);
        await settleAll(pod.priv);
        expect(engine.log).toEqual([0, 1, 2]);
        await pod.host.dispose();
      });

      it("keeps the heal owed when a one-off view refusal ends a healed pass before any entry owes, so the pass runs again and picks for each bot once", async () => {
        const engine = pickFlowEngine([false, true, true]);
        const read = engine.adapter.getViewForSeat.getMockImplementation()!;
        let refusals = 0;
        let pickedAtRefusal: number[] = [];
        // The healed pass's first view read is refused once, before any entry owes.
        engine.adapter.getViewForSeat.mockImplementation(async (seat: number) => {
          const running = (pod.priv as unknown as { healPass: Promise<void> | null }).healPass !== null;
          if (seat === 0 && refusals === 0 && running && pod.priv.resultState.kind === "clean") {
            refusals += 1;
            pickedAtRefusal = [...engine.log];
            throw new Error("view read refused once");
          }
          return (read as (s: number) => Promise<DraftPlayerView>)(seat);
        });
        const pod = healPod({ podSize: 3, guests: [], adapter: engine.adapter });
        saveDraftHostSession.mockRejectedValueOnce(new Error("pick save failed"));
        await expect(pod.host.submitHostPick(["p1-s0"])).rejects.toThrow("pick save failed");
        await heal(pod.priv);
        // Reach guards: the refusal ended a healed pass once, before any bot had picked.
        expect(refusals).toBe(1);
        expect(pickedAtRefusal).toEqual([0]);
        expect(pod.events).toContainEqual({ type: "error", message: "heal continuation did not commit: view read refused once" });
        expect(engine.log).toEqual([0, 1, 2]);
        await pod.host.dispose();
      });

      /** A pod of the host and two bots whose first pick step finished on the success path. */
      async function secondStepPod() {
        const engine = pickFlowEngine([false, true, true]);
        const pod = healPod({ podSize: 3, guests: [], adapter: engine.adapter });
        await pod.host.submitHostPick(["p1-s0"]);
        await settleAll(pod.priv);
        expect(engine.log).toEqual([0, 1, 2]);
        expect(engine.pickNumber()).toBe(2);
        return { ...pod, engine };
      }

      it.each([["with no failure", false], ["after a failed pause save", true]] as const)(
        "picks for no bot before the human at a step start when the pod pauses and resumes (%s)",
        async (_label, failedSave) => {
          const pod = await secondStepPod();
          const picksBefore = pickedSeats(pod.events).length;
          if (failedSave) saveDraftHostSession.mockRejectedValueOnce(new Error("pause save failed"));
          pod.host.requestPause();
          await settleAll(pod.priv);
          await heal(pod.priv);
          expect(pod.host.isPaused).toBe(true);
          expect(pod.priv.resultState.kind).toBe("clean");
          pod.host.requestResume();
          await settleAll(pod.priv);
          await vi.advanceTimersByTimeAsync(30_000);
          await settleAll(pod.priv);
          expect(pod.host.isPaused).toBe(false);
          expect(pod.engine.log).toEqual([0, 1, 2]);
          expect(pickedSeats(pod.events).length - picksBefore).toBe(0);
          // Reach guard: the human's own pick still brings the bots, once.
          await pod.host.submitHostPick(["p2-s0"]);
          await settleAll(pod.priv);
          expect(pod.engine.log).toEqual([0, 1, 2, 0, 1, 2]);
          await pod.host.dispose();
        },
      );

      it.each([["with no failure", false], ["after a failed resume save", true]] as const)(
        "picks for no bot before the human at a step start when the pod resumes (%s)",
        async (_label, failedSave) => {
          const pod = await secondStepPod();
          pod.host.requestPause();
          await settleAll(pod.priv);
          expect(pod.host.isPaused).toBe(true);
          const picksBefore = pickedSeats(pod.events).length;
          if (failedSave) saveDraftHostSession.mockRejectedValueOnce(new Error("resume save failed"));
          pod.host.requestResume();
          await settleAll(pod.priv);
          await heal(pod.priv);
          await vi.advanceTimersByTimeAsync(30_000);
          await settleAll(pod.priv);
          expect(pod.host.isPaused).toBe(false);
          expect(pod.priv.resultState.kind).toBe("clean");
          expect(pod.engine.log).toEqual([0, 1, 2]);
          expect(pickedSeats(pod.events).length - picksBefore).toBe(0);
          await pod.host.submitHostPick(["p2-s0"]);
          await settleAll(pod.priv);
          expect(pod.engine.log).toEqual([0, 1, 2, 0, 1, 2]);
          await pod.host.dispose();
        },
      );

      it.each([["with no failure", false], ["after a failed replacement save", true]] as const)(
        "picks for the bots once, with no pick events, when a seat becomes a bot at a step start (%s)",
        async (_label, failedSave) => {
          const bots = [false, false, true];
          const engine = pickFlowEngine(bots);
          const adapter = {
            ...engine.adapter,
            draftProcedure: vi.fn(async () => draftProcedureFixture({ pod_size: 3 })),
      draftLobbyMetadata: vi.fn(async () => draftLobbyMetadataFixture()),
            replaceSeatWithBot: vi.fn(async (seat: number) => {
              bots[seat] = true;
              return engine.adapter.getViewForSeat(0);
            }),
          };
          const pod = healPod({ podSize: 3, guests: [1], adapter });
          if (failedSave) saveDraftHostSession.mockRejectedValueOnce(new Error("replacement save failed"));
          await pod.host.replaceSeatWithBot(1);
          await settleAll(pod.priv);
          await heal(pod.priv);
          expect(pod.priv.resultState.kind).toBe("clean");
          expect(adapter.replaceSeatWithBot).toHaveBeenCalledOnce();
          expect(engine.log).toEqual([1, 2]);
          expect(pickedSeats(pod.events)).toEqual([]);
          // Reach guard: the host's pick completes the step and brings the bots.
          await pod.host.submitHostPick(["p1-s0"]);
          await settleAll(pod.priv);
          expect(engine.log).toEqual([1, 2, 0, 1, 2]);
          expect(engine.pickNumber()).toBe(2);
          await pod.host.dispose();
        },
      );

      it.each([["with no failure", false], ["after a failed pause save", true]] as const)(
        "adds nothing mid-step, with one human still to pick, when the pod pauses and resumes (%s)",
        async (_label, failedSave) => {
          const engine = pickFlowEngine([false, false, true]);
          const pod = healPod({ podSize: 3, guests: [1], adapter: engine.adapter });
          await pod.host.submitHostPick(["p1-s0"]);
          await settleAll(pod.priv);
          expect(engine.log).toEqual([0, 2]);
          const eventsBefore = pod.events.length;
          if (failedSave) saveDraftHostSession.mockRejectedValueOnce(new Error("pause save failed"));
          pod.host.requestPause();
          await settleAll(pod.priv);
          await heal(pod.priv);
          pod.host.requestResume();
          await settleAll(pod.priv);
          await vi.advanceTimersByTimeAsync(30_000);
          await settleAll(pod.priv);
          expect(pod.priv.resultState.kind).toBe("clean");
          expect(engine.log).toEqual([0, 2]);
          expect(pod.events.slice(eventsBefore)
            .map((event) => event.type)
            .filter((type) => type === "pickReceived" || type === "roundComplete")).toEqual([]);
          // Reach guard: the second human's pick finishes the step.
          pod.priv.handleGuestSessionMessage(
            1, { type: "draft_pick", cardInstanceIds: ["p1-s1"] }, pod.sessions.get(1)!,
          );
          await settleAll(pod.priv);
          expect(engine.log).toEqual([0, 2, 1, 2]);
          expect(engine.pickNumber()).toBe(2);
          await pod.host.dispose();
        },
      );

      it.each([["with no failure", false], ["after the last bot's save fails", true]] as const)(
        "finishes the step and picks for no bot ahead of the human in the next one (%s)",
        async (_label, failedSave) => {
          const engine = pickFlowEngine([false, true, true]);
          const pod = healPod({ podSize: 3, guests: [], adapter: engine.adapter });
          if (failedSave) {
            saveDraftHostSession
              .mockResolvedValueOnce(undefined)
              .mockResolvedValueOnce(undefined)
              .mockRejectedValueOnce(new Error("bot save failed"));
          }
          await pod.host.submitHostPick(["p1-s0"]).catch(() => {});
          await settleAll(pod.priv);
          await heal(pod.priv);
          await vi.advanceTimersByTimeAsync(30_000);
          await settleAll(pod.priv);
          expect(pod.priv.resultState.kind).toBe("clean");
          expect(engine.log).toEqual([0, 1, 2]);
          expect(engine.pickNumber()).toBe(2);
          expect([...pod.priv.picksThisRound]).toEqual([]);
          // Reach guard: the human's next pick brings the bots, once.
          await pod.host.submitHostPick(["p2-s0"]);
          await settleAll(pod.priv);
          expect(engine.log).toEqual([0, 1, 2, 0, 1, 2]);
          expect(engine.pickNumber()).toBe(3);
          await pod.host.dispose();
        },
      );

      it.each([["with no failure", false], ["after the auto-pick's save fails", true]] as const)(
        "finishes the clock's auto-pick of the human with the bots' picks, once (%s)",
        async (_label, failedSave) => {
          const engine = pickFlowEngine([false, true, true], "Competitive");
          const pod = healPod({ podSize: 3, guests: [], adapter: engine.adapter, podPolicy: "Competitive" });
          await pod.host.submitHostPick(["p1-s0"]);
          await settleAll(pod.priv);
          expect(engine.log).toEqual([0, 1, 2]);
          expect(pod.priv.timerContext).toBe("pick");
          const picksBefore = pickedSeats(pod.events).length;
          if (failedSave) saveDraftHostSession.mockRejectedValueOnce(new Error("auto-pick save failed"));
          for (let second = 0; second < 400 && engine.log.length === 3; second++) {
            await vi.advanceTimersByTimeAsync(1_000);
            await settleAll(pod.priv);
          }
          await heal(pod.priv);
          await vi.advanceTimersByTimeAsync(2_000);
          await settleAll(pod.priv);
          expect(pod.priv.resultState.kind).toBe("clean");
          expect(engine.log).toEqual([0, 1, 2, 0, 1, 2, 1, 2]);
          // The failed save's own pick event is never emitted; every bot's is.
          expect(pickedSeats(pod.events).slice(picksBefore).filter((seat) => seat !== 0)).toEqual([1, 2, 1, 2]);
          expect(engine.pickNumber()).toBe(3);
          expect(pod.priv.timerContext).toBe("pick");
          await pod.host.dispose();
        },
      );
    });
  });
});

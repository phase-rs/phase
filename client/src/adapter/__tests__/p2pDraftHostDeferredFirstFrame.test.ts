import "fake-indexeddb/auto";
import { describe, expect, it, vi } from "vitest";
import { P2PDraftGuest } from "../p2p-draft-guest";
import type { DraftProcedure } from "../draft-adapter";
import { P2PDraftHost } from "../p2p-draft-host";
import { encodeDraftWireMessage, DRAFT_PROTOCOL_VERSION } from "../../network/draftProtocol";
import { FakeDataConnection } from "../../network/__tests__/fakeDataConnection";
import { FakeDraftDataConnection } from "../../network/__tests__/fakeDraftDataConnection";
import type { TransportConnection } from "../../network/transport";

// draft-core's workspace operations cannot load under vitest; contract-faithful
// fakes stand in for them (and for the preparation that loads them).
vi.mock("../draft-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../draft-adapter")>(),
  ...(await import("../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports,
}));

class LinkedDraftConnection extends FakeDataConnection {
  other?: LinkedDraftConnection;
  override send(bytes: unknown) {
    void this.other?.simulateData(bytes);
  }
}

function link() {
  const left = new LinkedDraftConnection();
  const right = new LinkedDraftConnection();
  left.other = right;
  right.other = left;
  return [left, right] as unknown as [TransportConnection & LinkedDraftConnection, TransportConnection];
}

interface HostRuntime {
  lifecycle: string;
  procedure: Pick<DraftProcedure, "launch_capability" | "distribution" | "commanders_required"
    | "pick_selection_mode" | "packs_per_player" | "min_deck_size" | "match_config">;
  seatTokens: Map<number, string>;
  guestSessions: Map<number, unknown>;
  disconnectedSeats: Map<number, { deadlineAt: number; timer: null }>;
  preparedConnections: unknown[];
  activeReads: Set<Promise<unknown>>;
  handleNewConnection(connection: TransportConnection, firstFrame?: { data: unknown; receivedAtMonotonic: number }): void;
}

function host() {
  const pod = new P2PDraftHost(
    { id: "phase2-ABCDE" } as never, () => () => {},
    { type: "Set", data: { pools: [{ code: "ISD" }], sequence: ["ISD"] } } as never,
    "Premier", 8, "Host", "Swiss", "Competitive",
  );
  const runtime = pod as unknown as HostRuntime;
  runtime.procedure = {
    launch_capability: "None", distribution: "PickAndPass", commanders_required: 0,
    pick_selection_mode: "Direct", packs_per_player: 3, min_deck_size: 40,
    match_config: { match_type: "Bo1" },
  };
  (runtime as unknown as { lobbyMetadata: unknown }).lobbyMetadata = {
    source: { type: "Set", data: { layout: { UniformByRound: { codes: ["ISD"] } } } },
    pack_count: 3,
    pack_set_codes: ["ISD", "ISD", "ISD"],
    pick_clock: "Timed",
  };
  return { pod, runtime };
}

function guest(connection: TransportConnection, reconnect: boolean) {
  return new P2PDraftGuest(
    {} as never, "phase2-ABCDE", connection,
    reconnect
      ? { kind: "reconnect", roomCode: "ABCDE", displayName: "Alice", draftToken: "old-token" }
      : { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
  );
}

const settle = () => new Promise<void>((resolve) => setTimeout(resolve, 25));

function joinFrame(): Promise<Uint8Array> {
  return encodeDraftWireMessage({
    type: "draft_join", displayName: "Alice", draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
  });
}

describe("a guest's first frame survives deferred admission", () => {
  it("answers a join sent while the host is provisional once the installation commits", async () => {
    const [hostConn, guestConn] = link();
    const { pod, runtime } = host();
    runtime.lifecycle = "provisional";
    runtime.handleNewConnection(hostConn);
    const joining = guest(guestConn, false);
    void joining.initialize(undefined, 1).catch(() => {});
    await settle();
    // Reach guard: the frame was sent and is being held, not refused.
    expect(hostConn.open).toBe(true);
    expect(joining.seat).toBeNull();
    expect(runtime.seatTokens.size).toBe(0);

    pod.activateInstallation(null);
    pod.publishInstallation();
    await vi.waitFor(() => expect(joining.seat).toBe(1));
    expect(runtime.guestSessions.has(1)).toBe(true);
    joining.dispose();
  });

  it("answers each of two connections held together on its own connection, once", async () => {
    const [firstHost, firstGuestConn] = link();
    const [secondHost, secondGuestConn] = link();
    const { pod, runtime } = host();
    runtime.lifecycle = "provisional";
    runtime.handleNewConnection(firstHost);
    runtime.handleNewConnection(secondHost);
    const first = guest(firstGuestConn, false);
    const second = guest(secondGuestConn, false);
    void first.initialize(undefined, 1).catch(() => {});
    void second.initialize(undefined, 1).catch(() => {});
    await settle();
    expect(runtime.preparedConnections).toHaveLength(2);
    expect(runtime.seatTokens.size).toBe(0);

    pod.activateInstallation(null);
    pod.publishInstallation();
    await vi.waitFor(() => {
      expect(first.seat).not.toBeNull();
      expect(second.seat).not.toBeNull();
    });
    expect(new Set([first.seat, second.seat]).size).toBe(2);
    expect(runtime.seatTokens.size).toBe(2);
    first.dispose();
    second.dispose();
  });

  it.each(["quiescing", "quiesced"] as const)("answers a reconnect sent while the host is %s once the predecessor resumes", async (window) => {
    const [hostConn, guestConn] = link();
    const { pod, runtime } = host();
    runtime.seatTokens.set(1, "old-token");
    runtime.disconnectedSeats.set(1, { deadlineAt: Date.now() + 60_000, timer: null });
    let releaseRead!: () => void;
    const read = new Promise<void>((resolve) => { releaseRead = resolve; });
    if (window === "quiescing") runtime.activeReads.add(read);
    const quiescing = pod.quiesceInstallation();
    expect(runtime.lifecycle).toBe("quiescing");
    if (window === "quiesced") {
      await quiescing;
      expect(runtime.lifecycle).toBe("quiesced");
    }
    runtime.handleNewConnection(hostConn);
    const reconnecting = guest(guestConn, true);
    void reconnecting.initialize(undefined, 1).catch(() => {});
    await settle();
    expect(hostConn.open).toBe(true);
    expect(reconnecting.seat).toBeNull();

    if (window === "quiescing") {
      runtime.activeReads.delete(read);
      releaseRead();
      await quiescing;
    }
    pod.resumeInstallation(null, null);
    await vi.waitFor(() => expect(reconnecting.seat).toBe(1));
    expect(runtime.guestSessions.has(1)).toBe(true);
    reconnecting.dispose();
  });

  it("starts a session at once, with its delivered frame, on an active host", async () => {
    const [hostConn, guestConn] = link();
    const { runtime } = host();
    const joining = guest(guestConn, false);
    const sent = vi.spyOn(guestConn as unknown as FakeDataConnection, "send");
    void joining.initialize(undefined, 1).catch(() => {});
    await vi.waitFor(() => expect(sent).toHaveBeenCalledOnce());
    // The guest's join is already on the wire before the host sees the connection.
    runtime.handleNewConnection(hostConn, {
      data: sent.mock.calls[0]![0], receivedAtMonotonic: 0,
    });
    await vi.waitFor(() => expect(joining.seat).toBe(1));
    expect(runtime.preparedConnections).toHaveLength(0);
    joining.dispose();
  });

  describe.each([
    ["retired", (pod: P2PDraftHost) => pod.retireInstallation()],
    ["blocked", (pod: P2PDraftHost) => pod.blockInstallation()],
    ["disposed", (pod: P2PDraftHost) => { void pod.dispose(); }],
  ] as const)("a %s host", (_name, end) => {
    it("closes a held connection and never admits its frame", async () => {
      const [hostConn, guestConn] = link();
      const { pod, runtime } = host();
      runtime.lifecycle = "provisional";
      runtime.handleNewConnection(hostConn);
      const joining = guest(guestConn, false);
      void joining.initialize(undefined, 1).catch(() => {});
      await settle();
      expect(hostConn.open).toBe(true);
      // Reach guard: the guest's frame is held, so the closes below drop a frame that exists.
      expect((runtime.preparedConnections[0] as { frame?: unknown }).frame).toBeDefined();

      end(pod);
      expect(hostConn.open).toBe(false);
      expect(runtime.preparedConnections).toHaveLength(0);
      await settle();
      expect(runtime.seatTokens.size).toBe(0);
      expect(runtime.guestSessions.size).toBe(0);
      expect((hostConn as unknown as FakeDataConnection).sentRaw).toHaveLength(0);
    });

    it("closes a connection delivered with a frame without allocating a seat or sending", async () => {
      const [hostConn] = link();
      const { pod, runtime } = host();
      const frame = { data: await joinFrame(), receivedAtMonotonic: 0 };
      // Reach guard: the same frame is admitted by a live host.
      const control = host();
      const [controlConn] = link();
      control.runtime.handleNewConnection(controlConn, frame);
      await vi.waitFor(() => expect(control.runtime.seatTokens.size).toBe(1));
      end(pod);
      runtime.handleNewConnection(hostConn, frame);
      await settle();
      expect(hostConn.open).toBe(false);
      expect(runtime.seatTokens.size).toBe(0);
      expect(runtime.guestSessions.size).toBe(0);
      expect((hostConn as unknown as FakeDataConnection).sentRaw).toHaveLength(0);
    });
  });

  describe("the hold is bounded", () => {
    function heldConnection(firstFrame?: { data: unknown; receivedAtMonotonic: number }) {
      const conn = new FakeDraftDataConnection();
      const { pod, runtime } = host();
      runtime.lifecycle = "provisional";
      runtime.handleNewConnection(conn as unknown as TransportConnection, firstFrame);
      return { conn, pod, runtime };
    }

    it("holds a binary frame within the byte cap and leaves the connection open", async () => {
      const { conn, runtime } = heldConnection();
      await conn.receiveRaw(await joinFrame());
      expect(conn.open).toBe(true);
      expect(runtime.preparedConnections).toHaveLength(1);
    });

    it.each<[string, unknown]>([
      ["an oversized frame", new Uint8Array(16 * 1024 + 1)],
      ["a non-binary frame", "draft_join"],
    ])("closes the connection on %s", async (_label, frame) => {
      const { conn, runtime } = heldConnection();
      await conn.receiveRaw(frame);
      expect(conn.open).toBe(false);
      expect(runtime.preparedConnections).toHaveLength(0);
    });

    it("closes the connection on a second frame within the hold", async () => {
      const { conn, runtime } = heldConnection();
      await conn.receiveRaw(await joinFrame());
      expect(conn.open).toBe(true);
      await conn.receiveRaw(await joinFrame());
      expect(conn.open).toBe(false);
      expect(runtime.preparedConnections).toHaveLength(0);
    });

    it("closes a connection whose delivered first frame is malformed", () => {
      const { conn, runtime } = heldConnection({ data: { not: "bytes" }, receivedAtMonotonic: 0 });
      expect(conn.open).toBe(false);
      expect(runtime.preparedConnections).toHaveLength(0);
    });

    it("leaves the connection open and admits nothing for a held frame that does not decode", async () => {
      const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
      try {
        const { conn, pod, runtime } = heldConnection();
        await conn.receiveRaw(new Uint8Array([0xff, 1, 2, 3]));
        // Reach guard: the frame is held, within the cap, and the connection is still held.
        expect((runtime.preparedConnections[0] as { frame?: unknown }).frame).toBeDefined();
        pod.activateInstallation(null);
        pod.publishInstallation();
        await settle();
        expect(warn).toHaveBeenCalledWith("[DraftPeerSession] decode error:", expect.anything());
        expect(conn.open).toBe(true);
        expect(runtime.seatTokens.size).toBe(0);
        expect(runtime.guestSessions.size).toBe(0);
        expect(conn.sentRaw).toHaveLength(0);
      } finally {
        warn.mockRestore();
      }
    });

    it("drops a connection that closes while held and admits nothing at resume", async () => {
      const { conn, pod, runtime } = heldConnection();
      await conn.receiveRaw(await joinFrame());
      // Reach guard: the frame is held, so the drop below discards a frame that exists.
      expect((runtime.preparedConnections[0] as { frame?: unknown }).frame).toBeDefined();
      conn.simulateClose();
      expect(runtime.preparedConnections).toHaveLength(0);
      pod.activateInstallation(null);
      pod.publishInstallation();
      await settle();
      expect(runtime.guestSessions.size).toBe(0);
      expect(runtime.seatTokens.size).toBe(0);
      expect(conn.sentRaw).toHaveLength(0);
    });
  });
});

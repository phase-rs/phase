import "fake-indexeddb/auto";
import { expect, it, vi } from "vitest";
import { P2PDraftGuest, type DraftGuestEvent } from "../p2p-draft-guest";
import type { DraftProcedure } from "../draft-adapter";
import { P2PDraftHost } from "../p2p-draft-host";
import { createDraftPeerSession } from "../../network/draftPeerSession";
import { DRAFT_PROTOCOL_VERSION, encodeDraftWireMessage, type DraftP2PMessage } from "../../network/draftProtocol";
import { FakeDataConnection } from "../../network/__tests__/fakeDataConnection";
import type { TransportConnection } from "../../network/transport";

// c09181dd8b: draft=34. The first-contact rejection and success frame shapes
// are from p2p-draft-host.ts at that revision, before acceptedDeckOwner.
const PREDECESSOR = 34;

class LinkedDraftConnection extends FakeDataConnection {
  other?: LinkedDraftConnection;
  override send(bytes: unknown) {
    expect(bytes).toBeInstanceOf(Uint8Array);
    void this.other?.simulateData(bytes);
  }
}

function link() {
  const left = new LinkedDraftConnection();
  const right = new LinkedDraftConnection();
  left.other = right;
  right.other = left;
  return [left, right] as unknown as [TransportConnection, TransportConnection];
}

type VersionedFrame = Extract<DraftP2PMessage, { draftProtocolVersion: number }>;
type HistoricalFrame<T = VersionedFrame> = T extends VersionedFrame
  ? Omit<T, "draftProtocolVersion"> & { draftProtocolVersion: typeof PREDECESSOR }
  : never;

function predecessorBytes(frame: HistoricalFrame): Promise<Uint8Array> {
  // The encoder serializes JSON; the historical version goes through the same
  // envelope formats even though its frame is outside the current union.
  return encodeDraftWireMessage(frame as unknown as DraftP2PMessage);
}

function host() {
  const pod = new P2PDraftHost(
    { id: "phase2-ABCDE" } as never, () => () => {},
    { type: "Set", data: { pools: [{ code: "ISD" }], sequence: ["ISD"] } } as never,
    "Premier", 8, "Host", "Swiss", "Competitive",
  );
  const runtime = pod as unknown as {
    procedure: Pick<DraftProcedure, "launch_capability" | "distribution" | "commanders_required"
      | "pick_selection_mode" | "packs_per_player" | "min_deck_size" | "match_config">;

    handleNewConnection(connection: TransportConnection): void;
    seatTokens: Map<number, string>;
    guestSessions: Map<number, unknown>;
    disconnectedSeats: Map<number, { deadlineAt: number; timer: null }>;
  };
  runtime.procedure = {
    launch_capability: "None", distribution: "PickAndPass", commanders_required: 0,
    pick_selection_mode: "Direct", packs_per_player: 3, min_deck_size: 40,
    match_config: { match_type: "Bo1" },
  };
  return runtime;
}

function guest(connection: TransportConnection, reconnect: boolean) {
  return new P2PDraftGuest(
    {} as never, "phase2-ABCDE", connection,
    reconnect
      ? { kind: "reconnect", roomCode: "ABCDE", displayName: "Alice", draftToken: "old-token" }
      : { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
  );
}

it.each(["join", "reconnect"] as const)("refuses a c09181dd8b %s at the current host", async (contact) => {
  const [hostConn, oldConn] = link();
  const pod = host();
  if (contact === "reconnect") {
    pod.seatTokens.set(1, "old-token");
    pod.disconnectedSeats.set(1, { deadlineAt: Date.now() + 60_000, timer: null });
  }
  pod.handleNewConnection(hostConn);
  const old = createDraftPeerSession(oldConn);
  const received = vi.fn();
  old.onMessage(received);
  oldConn.send(await predecessorBytes(contact === "join"
    ? { type: "draft_join", displayName: "Old", draftProtocolVersion: PREDECESSOR }
    : { type: "draft_reconnect", draftToken: "old-token", draftProtocolVersion: PREDECESSOR }));
  await vi.waitFor(() => expect(received).toHaveBeenCalledWith({
    type: "draft_reconnect_rejected", kind: "ProtocolMismatch",
    reason: `Draft protocol mismatch: host v${DRAFT_PROTOCOL_VERSION}, client v34. Refresh both windows.`,
  }));
  expect(pod.guestSessions.size).toBe(0);
  if (contact === "reconnect") {
    expect(pod.seatTokens.get(1)).toBe("old-token");
    expect(pod.disconnectedSeats.has(1)).toBe(true);
    const [currentHost, currentConn] = link();
    pod.handleNewConnection(currentHost);
    const current = guest(currentConn, true);
    await current.initialize(undefined, 1);
    expect(current.seat).toBe(1);
    expect(pod.guestSessions.has(1)).toBe(true);
    current.dispose();
    currentHost.close();
  } else {
    expect(pod.seatTokens.size).toBe(0);
  }
  old.close();
});

it.each(["join", "reconnect"] as const)("the c09181dd8b host rejects a current %s before acknowledgement", async (contact) => {
  const [oldConn, guestConn] = link();
  const old = createDraftPeerSession(oldConn);
  const client = guest(guestConn, contact === "reconnect");
  const events: DraftGuestEvent[] = [];
  client.onEvent((event) => events.push(event));
  const frames: DraftP2PMessage[] = [];
  old.onMessage(async (message) => {
    frames.push(message);
    if ((message.type === "draft_join" || message.type === "draft_reconnect")
      && Number(message.draftProtocolVersion) !== PREDECESSOR) {
      await old.send({
        type: "draft_reconnect_rejected", kind: "ProtocolMismatch",
        reason: `Draft protocol mismatch: host v34, client v${message.draftProtocolVersion}. Refresh both windows.`,
      });
      old.close("Draft protocol mismatch");
    }
  });
  await expect(client.initialize(undefined, 1)).rejects.toThrow("Draft protocol mismatch: host v34");
  expect(frames).toEqual([contact === "join"
    ? { type: "draft_join", displayName: "Alice", draftProtocolVersion: DRAFT_PROTOCOL_VERSION }
    : { type: "draft_reconnect", draftToken: "old-token", draftProtocolVersion: DRAFT_PROTOCOL_VERSION }]);
  expect(events.some(({ type }) => type === "joined" || type === "viewUpdated")).toBe(false);
});

it("installs a current welcome but refuses its independently delivered c09181dd8b sibling", async () => {
  const [hostConn, guestConn] = link();
  const pod = host();
  pod.handleNewConnection(hostConn);
  const current = guest(guestConn, false);
  const accepted = vi.fn();
  current.onEvent(accepted);
  await current.initialize();
  expect(accepted).toHaveBeenCalledWith(expect.objectContaining({ type: "joined", seatIndex: 1 }));
  expect(pod.guestSessions.has(1)).toBe(true);

  // Capture a valid welcome from the production host's codec, then reproduce
  // the v34 welcome envelope. A real v34 host rejects before sending this to
  // a v35 join, so deliberately deliver it on an independent connection.
  const recorded: DraftP2PMessage[] = [];
  const [secondHost, recorderConn] = link();
  const recorder = createDraftPeerSession(recorderConn);
  recorder.onMessage((message) => { recorded.push(message); });
  pod.handleNewConnection(secondHost);
  await recorder.send({ type: "draft_join", displayName: "Recorder", draftProtocolVersion: DRAFT_PROTOCOL_VERSION });
  await vi.waitFor(() => expect(recorded.some(({ type }) => type === "draft_welcome")).toBe(true));
  const welcome = recorded.find((message) => message.type === "draft_welcome")!;
  const [predecessorConn, receivingConn] = link();
  const predecessor = createDraftPeerSession(predecessorConn);
  const receiving = guest(receivingConn, false);
  const rejected = vi.fn();
  receiving.onEvent(rejected);
  predecessor.onMessage(async (message) => {
    expect(message.type).toBe("draft_join");
    const { acceptedDeckOwner: _owner, ...historical } = welcome;
    predecessorConn.send(await predecessorBytes({ ...historical, draftProtocolVersion: PREDECESSOR }));
  });
  await expect(receiving.initialize()).rejects.toThrow("Draft protocol mismatch: host v34");
  expect(rejected).toHaveBeenCalledWith(expect.objectContaining({
    type: "reconnectFailed", failure: expect.objectContaining({ kind: "incompatible" }),
  }));
  expect(rejected).not.toHaveBeenCalledWith(expect.objectContaining({ type: "joined" }));
  expect(rejected).not.toHaveBeenCalledWith(expect.objectContaining({ type: "viewUpdated" }));
  expect(receiving.seat).toBeNull();
  expect(receiving.view).toBeNull();
  expect(receiving.token).toBeNull();
  current.dispose();
  receiving.dispose();
  recorder.close();
  predecessor.close();
  hostConn.close();
  secondHost.close();
});

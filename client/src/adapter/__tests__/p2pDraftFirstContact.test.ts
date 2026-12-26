import "fake-indexeddb/auto";
import { expect, it, vi } from "vitest";
import { P2PDraftGuest, type DraftGuestEvent } from "../p2p-draft-guest";
import type { DraftProcedure } from "../draft-adapter";
import { P2PDraftHost } from "../p2p-draft-host";
import { createDraftPeerSession } from "../../network/draftPeerSession";
import { decodeDraftWireMessage, DRAFT_PROTOCOL_VERSION } from "../../network/draftProtocol";
import { FakeDataConnection } from "../../network/__tests__/fakeDataConnection";
import type { TransportConnection } from "../../network/transport";

import { draftFirstContactV34 } from "./fixtures/draftFirstContactV34";
// draft-core's workspace operations cannot load under vitest; contract-faithful
// fakes stand in for them (and for the preparation that loads them).
vi.mock("../draft-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../draft-adapter")>(),
  ...(await import("../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports,
}));

function capturedFrame(name: keyof typeof draftFirstContactV34): Uint8Array {
  return Uint8Array.from(Buffer.from(draftFirstContactV34[name], "base64"));
}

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
  (runtime as unknown as { lobbyMetadata: unknown }).lobbyMetadata = {
    source: { type: "Set", data: { layout: { UniformByRound: { codes: ["ISD"] } } } },
    pack_count: 3,
    pack_set_codes: ["ISD", "ISD", "ISD"],
    pick_clock: "Timed",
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
  oldConn.send(capturedFrame(`${contact}_request`));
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
  const refusal = capturedFrame(`${contact}_rejected`);
  expect(await decodeDraftWireMessage(refusal)).toMatchObject({
    type: "draft_reconnect_rejected", kind: "ProtocolMismatch",
  });
  const [oldConn, guestConn] = link();
  const old = createDraftPeerSession(oldConn);
  const client = guest(guestConn, contact === "reconnect");
  const send = vi.spyOn(guestConn, "send");
  const events: DraftGuestEvent[] = [];
  client.onEvent((event) => events.push(event));
  old.onMessage(() => {
    oldConn.send(refusal);
    old.close("Draft protocol mismatch");
  });
  await expect(client.initialize(undefined, 1)).rejects.toThrow("Draft protocol mismatch: host v34");
  // The captured request is the v35 guest's; a later guest sends the same
  // frame under its own draft protocol version, which the v34 host refuses
  // just the same.
  expect(send).toHaveBeenCalledOnce();
  const sent = await decodeDraftWireMessage(send.mock.calls[0]![0] as Uint8Array);
  const captured = await decodeDraftWireMessage(capturedFrame(`${contact}_current_request`));
  expect(sent).toEqual({ ...captured, draftProtocolVersion: DRAFT_PROTOCOL_VERSION });
  expect(events).toContainEqual(expect.objectContaining({
    type: "reconnectFailed", failure: expect.objectContaining({ kind: "incompatible" }),
  }));
  expect(events.some(({ type }) => type === "joined" || type === "viewUpdated")).toBe(false);
});

it.each(["join", "reconnect"] as const)("refuses an independently delivered v34 %s acknowledgement", async (contact) => {
  const reconnect = contact === "reconnect";
  const [hostConn, guestConn] = link();
  const pod = host();
  if (reconnect) {
    pod.seatTokens.set(1, "old-token");
    pod.disconnectedSeats.set(1, { deadlineAt: Date.now() + 60_000, timer: null });
  }
  pod.handleNewConnection(hostConn);
  const current = guest(guestConn, reconnect);
  await current.initialize(undefined, 1);
  expect(current.seat).toBe(1);
  expect(pod.guestSessions.has(1)).toBe(true);

  const [predecessorConn, receivingConn] = link();
  const predecessor = createDraftPeerSession(predecessorConn);
  const receiving = guest(receivingConn, reconnect);
  const rejected = vi.fn();
  receiving.onEvent(rejected);
  predecessor.onMessage((message) => {
    expect(message.type).toBe(reconnect ? "draft_reconnect" : "draft_join");
    predecessorConn.send(capturedFrame(`${contact}_accepted`));
  });
  await expect(receiving.initialize(undefined, 1)).rejects.toThrow("Draft protocol mismatch: host v34");
  expect(rejected).toHaveBeenCalledWith(expect.objectContaining({
    type: "reconnectFailed", failure: expect.objectContaining({ kind: "incompatible" }),
  }));
  expect(rejected).not.toHaveBeenCalledWith(expect.objectContaining({ type: "joined" }));
  expect(rejected).not.toHaveBeenCalledWith(expect.objectContaining({ type: "viewUpdated" }));
  expect(receiving.seat).toBeNull();
  expect(receiving.view).toBeNull();
  expect(receiving.token).toBe(reconnect ? "old-token" : null);
  current.dispose();
  receiving.dispose();
  predecessor.close();
  hostConn.close();
});

// The draft protocol moves whenever a guest decodes views more strictly (v36:
// bounded addition lists and card names), so a guest one version behind is
// refused at first contact, before any seat, view or token exists.
it.each(["join", "reconnect"] as const)("refuses a %s from the previous draft protocol at first contact", async (contact) => {
  const [hostConn, oldConn] = link();
  const pod = host();
  pod.handleNewConnection(hostConn);
  const old = createDraftPeerSession(oldConn);
  const received = vi.fn();
  old.onMessage(received);
  const previous = DRAFT_PROTOCOL_VERSION - 1;
  // A previous version's frame: the current type admits only the current version.
  old.send((contact === "join"
    ? { type: "draft_join", draftProtocolVersion: previous, displayName: "Alice" }
    : { type: "draft_reconnect", draftProtocolVersion: previous, draftToken: "old-token" }) as never);
  await vi.waitFor(() => expect(received).toHaveBeenCalledWith({
    type: "draft_reconnect_rejected", kind: "ProtocolMismatch",
    reason: `Draft protocol mismatch: host v${DRAFT_PROTOCOL_VERSION}, client v${previous}. Refresh both windows.`,
  }));
  expect(pod.guestSessions.size).toBe(0);
  expect(pod.seatTokens.size).toBe(0);
  old.close();
});

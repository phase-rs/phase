import "fake-indexeddb/auto";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, expect, it, vi } from "vitest";
import { P2PDraftGuest, type DraftGuestEvent } from "../p2p-draft-guest";
import type { DraftPlayerView, DraftProcedure } from "../draft-adapter";
import { P2PDraftHost } from "../p2p-draft-host";
import { createDraftPeerSession, type DraftPeerSession } from "../../network/draftPeerSession";
import {
  decodeDraftWireMessage,
  DRAFT_PROTOCOL_VERSION,
  FIFO_UNSUPPORTED_BY_RUNTIME,
  type DraftP2PMessage,
} from "../../network/draftProtocol";
import * as protocol from "../../network/draftProtocol";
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
    lifecycle: string;
    runDetachedMutation(label: string, operation: () => Promise<unknown>): void;
    enqueueAuthoritativeMutation(operation: () => Promise<unknown>): Promise<unknown>;
    handleGuestMessage(seat: number, msg: DraftP2PMessage, session?: unknown): Promise<void>;
    handleGuestSessionMessage(seat: number, msg: DraftP2PMessage, session: DraftPeerSession): void;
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

afterEach(() => {
  vi.restoreAllMocks();
});

/** draft-core's player view for a FIFO seat whose queue holds two packs. */
function queuedFifoView(): DraftPlayerView {
  const fixture = JSON.parse(readFileSync(resolve(
    dirname(fileURLToPath(import.meta.url)),
    "../../../../fixtures/draft-contract/fifo_legacy_admission.json",
  ), "utf8")) as { queued_view: DraftPlayerView };
  return fixture.queued_view;
}

const FIFO_FLOW_REFUSAL = "This draft uses FIFO delivery, which this connection cannot accept.";
const FIFO_PROMPT = { session_id: "incarnation-one", seat: 2, generation: 1 };

function fifoSelect(requestId: string): DraftP2PMessage {
  return {
    type: "draft_fifo_select",
    requestId,
    selection: {
      prompt_id: FIFO_PROMPT,
      picked_card_instance_ids: ["c1"],
      burned_card_instance_ids: [],
      effect_card_instance_ids: [],
    },
  };
}

function fifoRefusal(requestId: string) {
  return {
    type: "draft_fifo_selection_result",
    requestId,
    prompt_id: FIFO_PROMPT,
    outcome: { type: "Rejected", data: { reason: FIFO_UNSUPPORTED_BY_RUNTIME } },
  };
}

/** The indexes of the decodes of exactly the frames one peer sent, in order. */
function decodesOf(decode: { mock: { calls: unknown[][] } }, send: { mock: { calls: unknown[][] } }): number[] {
  const sent = new Set(send.mock.calls.map(([bytes]) => bytes));
  return decode.mock.calls.flatMap(([bytes], index) => (sent.has(bytes) ? [index] : []));
}

/** A raw guest session that has reconnected to seat 1 at the current draft protocol. */
async function reconnectedRawGuest() {
  const [hostConn, guestConn] = link();
  const pod = host();
  pod.seatTokens.set(1, "old-token");
  pod.disconnectedSeats.set(1, { deadlineAt: Date.now() + 60_000, timer: null });
  pod.handleNewConnection(hostConn);
  const raw = createDraftPeerSession(guestConn);
  const received = vi.fn();
  raw.onMessage(received);
  await raw.send({ type: "draft_reconnect", draftToken: "old-token", draftProtocolVersion: DRAFT_PROTOCOL_VERSION });
  await vi.waitFor(() => expect(received).toHaveBeenCalledWith(expect.objectContaining({ type: "draft_reconnect_ack" })));
  expect(pod.guestSessions.has(1)).toBe(true);
  return { pod, raw, received, hostConn, guestConn };
}

// An older draft protocol, from before the FIFO message families.
const DRAFT_PROTOCOL_BEFORE_MESSAGE_FAMILIES = 36;

it.each(["join", "reconnect"] as const)("refuses a %s from the draft protocol before message families", async (contact) => {
  const reconnect = contact === "reconnect";
  const [hostConn, oldConn] = link();
  const pod = host();
  if (reconnect) {
    pod.seatTokens.set(1, "old-token");
    pod.disconnectedSeats.set(1, { deadlineAt: Date.now() + 60_000, timer: null });
  }
  const admissions = vi.spyOn(pod, "runDetachedMutation");
  pod.handleNewConnection(hostConn);
  const old = createDraftPeerSession(oldConn);
  const received = vi.fn();
  old.onMessage(received);
  old.send((reconnect
    ? { type: "draft_reconnect", draftProtocolVersion: DRAFT_PROTOCOL_BEFORE_MESSAGE_FAMILIES, draftToken: "old-token" }
    : { type: "draft_join", draftProtocolVersion: DRAFT_PROTOCOL_BEFORE_MESSAGE_FAMILIES, displayName: "Alice" }) as never);
  await vi.waitFor(() => expect(received).toHaveBeenCalledWith({
    type: "draft_reconnect_rejected", kind: "ProtocolMismatch",
    reason: `Draft protocol mismatch: host v${DRAFT_PROTOCOL_VERSION}, client v${DRAFT_PROTOCOL_BEFORE_MESSAGE_FAMILIES}. Refresh both windows.`,
  }));
  // The refusal precedes queue entry: no seat, no token, no reconnect grace spent.
  expect(pod.guestSessions.size).toBe(0);
  expect(admissions).not.toHaveBeenCalled();
  if (reconnect) {
    expect(pod.seatTokens.get(1)).toBe("old-token");
    expect(pod.disconnectedSeats.has(1)).toBe(true);
  } else {
    expect(pod.seatTokens.size).toBe(0);
  }

  // Reach: a current guest on a new link is admitted to that seat.
  const [currentHost, currentConn] = link();
  pod.handleNewConnection(currentHost);
  const current = guest(currentConn, reconnect);
  await current.initialize(undefined, 1);
  expect(current.seat).toBe(1);
  expect(pod.guestSessions.has(1)).toBe(true);
  current.dispose();
  currentHost.close();
  old.close();
});

it.each(["join", "reconnect"] as const)("refuses a FIFO snapshot answering a %s, with one attempt", async (contact) => {
  const reconnect = contact === "reconnect";
  const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
  const decode = vi.spyOn(protocol, "decodeDraftWireMessage");
  const [hostConn, guestConn] = link();
  const raw = createDraftPeerSession(hostConn);
  const hostSend = vi.spyOn(hostConn, "send");
  raw.onMessage(() => {
    void raw.send({ type: "draft_fifo_snapshot", view: queuedFifoView() as never, hostNowMs: 1000 });
  });
  const client = guest(guestConn, reconnect);
  const send = vi.spyOn(guestConn, "send");
  const events: DraftGuestEvent[] = [];
  client.onEvent((event) => events.push(event));

  const initialized = reconnect ? client.initialize(undefined, 3) : client.initialize();
  initialized.catch(() => {});

  // Reach: the guest decoded the snapshot without a decode error.
  await vi.waitFor(() => expect(decodesOf(decode, hostSend).map((index) => decode.mock.settledResults[index]?.type))
    .toEqual(["fulfilled"]));
  expect(warn.mock.calls
    .filter(([label]) => label === "[DraftPeerSession] decode error:")
    .map(([, error]) => String(error))).toEqual([]);
  await vi.waitFor(() => expect(events).toContainEqual({
    type: "reconnectFailed",
    failure: { kind: "incompatible", message: FIFO_FLOW_REFUSAL, code: "fifo_flow" },
  }));
  await expect(initialized).rejects.toThrow(FIFO_FLOW_REFUSAL);
  expect(send).toHaveBeenCalledOnce();
  expect(events.some(({ type }) => type === "joined" || type === "viewUpdated" || type === "reconnecting")).toBe(false);
  expect(client.token).toBe(reconnect ? "old-token" : null);
  client.dispose();
  raw.close();
});

it("answers a FIFO selection with the runtime's refusal before the queue", async () => {
  const { pod, raw, received } = await reconnectedRawGuest();
  const handled = vi.spyOn(pod, "handleGuestMessage");
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  void pod.enqueueAuthoritativeMutation(() => held);

  await raw.send({ type: "draft_pick", cardInstanceIds: ["c1"] });
  await raw.send(fifoSelect("r-1"));
  await vi.waitFor(() => expect(received).toHaveBeenCalledWith(fifoRefusal("r-1")));
  // Reach: the queue is held, so the pick waits while the selection is answered.
  expect(handled).not.toHaveBeenCalled();

  release();
  await vi.waitFor(() => expect(handled).toHaveBeenCalledWith(1, expect.objectContaining({ type: "draft_pick" }), expect.anything()));
  expect(handled.mock.calls.some(([, msg]) => msg.type.startsWith("draft_fifo_"))).toBe(false);

  // A replaced session's late frame gets no answer; the current session's does.
  const current = pod.guestSessions.get(1) as DraftPeerSession;
  const stale = { send: vi.fn(async () => {}) } as unknown as DraftPeerSession;
  pod.handleGuestSessionMessage(1, fifoSelect("r-stale"), stale);
  expect(stale.send).not.toHaveBeenCalled();
  pod.handleGuestSessionMessage(1, fifoSelect("r-current"), current);
  await vi.waitFor(() => expect(received).toHaveBeenCalledWith(fifoRefusal("r-current")));

  // A host that is not running answers no guest frame, a FIFO one included.
  pod.lifecycle = "quiesced";
  pod.handleGuestSessionMessage(1, fifoSelect("r-quiesced"), current);
  pod.lifecycle = "standalone";
  pod.handleGuestSessionMessage(1, fifoSelect("r-standalone"), current);
  await vi.waitFor(() => expect(received).toHaveBeenCalledWith(fifoRefusal("r-standalone")));
  expect(received).not.toHaveBeenCalledWith(fifoRefusal("r-quiesced"));
  raw.close();
});

it("ignores a host-to-guest FIFO message sent by a guest", async () => {
  const decode = vi.spyOn(protocol, "decodeDraftWireMessage");
  const { pod, raw, received, guestConn } = await reconnectedRawGuest();
  const guestSend = vi.spyOn(guestConn, "send");
  const handled = vi.spyOn(pod, "handleGuestMessage");
  decode.mockClear();
  guestSend.mockClear();

  await raw.send({ type: "draft_fifo_snapshot", view: queuedFifoView() as never, hostNowMs: 1000 });
  await raw.send({
    type: "draft_fifo_selection_result",
    requestId: "r-2",
    prompt_id: FIFO_PROMPT,
    outcome: {
      type: "Accepted",
      data: {
        view: queuedFifoView() as never,
        selection: {
          prompt_id: FIFO_PROMPT,
          seat: 2,
          picked_card_instance_ids: ["c1"],
          burned_card_instance_ids: [],
          returned_card_instance_ids: [],
          discarded_card_instance_ids: [],
        },
        hostNowMs: 1000,
      },
    },
  });
  // Reach: the host decoded both frames without a decode error.
  await vi.waitFor(() => expect(decodesOf(decode, guestSend).map((index) => decode.mock.settledResults[index]?.type))
    .toEqual(["fulfilled", "fulfilled"]));

  await raw.send(fifoSelect("r-3"));
  await vi.waitFor(() => expect(received).toHaveBeenCalledWith(fifoRefusal("r-3")));
  // The host answers one session's frames in order, so an answer to "r-2" would precede this one.
  expect(received.mock.calls
    .filter(([message]) => message.type === "draft_fifo_selection_result")
    .map(([message]) => message.requestId)).toEqual(["r-3"]);
  expect(handled).not.toHaveBeenCalled();
  raw.close();
});

it.each(["draft_fifo_select", "draft_fifo_snapshot"] as const)("refuses a first frame of type %s before admission", async (type) => {
  const [hostConn, rawConn] = link();
  const pod = host();
  const admissions = vi.spyOn(pod, "runDetachedMutation");
  pod.handleNewConnection(hostConn);
  const raw = createDraftPeerSession(rawConn);
  const received = vi.fn();
  raw.onMessage(received);
  await raw.send(type === "draft_fifo_select"
    ? fifoSelect("r-1")
    : { type: "draft_fifo_snapshot", view: queuedFifoView() as never, hostNowMs: 1000 });
  await vi.waitFor(() => expect(received).toHaveBeenCalledWith({
    type: "draft_reconnect_rejected",
    kind: "ProtocolMismatch",
    reason: "Expected draft_join or draft_reconnect as first message",
  }));
  expect(pod.guestSessions.size).toBe(0);
  expect(admissions).not.toHaveBeenCalled();
  raw.close();
});

import { beforeEach, describe, expect, it, vi } from "vitest";
import type {
  ActiveDraftPointerTxn,
  clearDraftDeckSubmission,
  clearDraftGuestRecovery,
  DraftGuestCapability,
  loadDraftGuestCapability,
  saveDraftGuestSession,
  withActiveDraftPointer,
} from "../../services/draftPersistence";
import type { DraftGuestEvent } from "../p2p-draft-guest";

type SavedDeckSubmission = {
  hostPeerId: string;
  draftCode: string;
  roomCode: string;
  draftToken: string;
  submissionId: string;
  mainDeck: string[];
  commanders: string[];
  timestamp: number;
};

const sessionState = vi.hoisted(() => ({
  sessions: [] as Array<{
    handler: ((message: unknown) => void) | null;
    end: (() => void) | null;
    send: ReturnType<typeof vi.fn>;
    close: ReturnType<typeof vi.fn>;
  }>,
}));

const persistenceState = vi.hoisted(() => ({
  clearDraftGuestRecovery: vi.fn<typeof clearDraftGuestRecovery>(async () => {}),
  clearDraftDeckSubmission: vi.fn<typeof clearDraftDeckSubmission>(async () => {}),
  loadDraftDeckSubmission: vi.fn<
    (hostPeerId: string, identity?: { roomCode: string; draftToken: string }) => Promise<SavedDeckSubmission | null>
  >(async () => null),
  // No stored record owns this token unless a test answers otherwise.
  loadDraftGuestCapability: vi.fn<typeof loadDraftGuestCapability>(async () => null),
  saveDraftDeckSubmission: vi.fn(async () => {}),
  saveDraftGuestSession: vi.fn<typeof saveDraftGuestSession>(async () => {}),
  // With no lock manager the real transaction runs its body at the call.
  withActiveDraftPointer: vi.fn<typeof withActiveDraftPointer>(
    async (body) => ({ status: "committed", value: body({} as ActiveDraftPointerTxn) }),
  ),
  ActiveDraftPointerUnavailableError: class ActiveDraftPointerUnavailableError extends Error {
    constructor(reason: string) {
      super(`Recovery pointer unavailable: ${reason}`);
    }
  },
}));

vi.mock("../../network/draftPeerSession", () => ({
  createDraftPeerSession: vi.fn((_connection: unknown, options: { onSessionEnd: () => void }) => {
    const session = {
      handler: null as ((message: unknown) => void) | null,
      end: options.onSessionEnd,
      send: vi.fn(async () => {}),
      close: vi.fn(),
    };
    sessionState.sessions.push(session);
    return {
      onMessage: vi.fn((handler: (message: unknown) => void) => {
        session.handler = handler;
        return vi.fn();
      }),
      onDisconnect: vi.fn(() => vi.fn()),
      send: session.send,
      close: session.close,
    };
  }),
}));

vi.mock("../../services/draftPersistence", () => persistenceState);

import { P2PDraftGuest } from "../p2p-draft-guest";
import { P2PDraftHost } from "../p2p-draft-host";
import { PEER_CONNECT_OPTIONS } from "../../network/connection";
import { DRAFT_PROTOCOL_VERSION, validateDraftMessage } from "../../network/draftProtocol";

const reconnectAck = {
  type: "draft_reconnect_ack",
  draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
  seatIndex: 2,
  draftCode: "draft-xyz",
  view: { launch_capability: "None", status: "Deckbuilding", draft_effects: [], seats: [] },
};

/** The four fields that name which stored records a token owns. */
function ownerOf(draftToken: string) {
  return { hostPeerId: "phase2-ABCDE", draftToken, roomCode: "ABCDE", displayName: "Alice" };
}

/** The capability name the guest wrote with its first private record. */
function writtenCapabilityId(): string {
  const capabilityId = persistenceState.saveDraftGuestSession.mock.calls[0]![1].capabilityId;
  expect(capabilityId).toEqual(expect.any(String));
  expect(capabilityId.length).toBeGreaterThan(0);
  return capabilityId;
}

/** Asserts the terminal clears named exactly this capability and its outbox owner. */
function expectTerminalClears(draftToken: string, capabilityId: string): void {
  expect(persistenceState.clearDraftGuestRecovery).toHaveBeenCalledWith({ ...ownerOf(draftToken), capabilityId });
  expect(persistenceState.clearDraftDeckSubmission).toHaveBeenCalledWith(ownerOf(draftToken));
  expect(persistenceState.loadDraftGuestCapability).not.toHaveBeenCalled();
}

describe("P2P draft guest handshake attempts", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    sessionState.sessions.length = 0;
    persistenceState.loadDraftDeckSubmission.mockResolvedValue(null);
    // `clearAllMocks` clears calls, not queued once-answers.
    persistenceState.loadDraftGuestCapability.mockReset();
    persistenceState.loadDraftGuestCapability.mockResolvedValue(null);
  });

  it("keeps an ordered duplicate commander designation in the participant outbox until its matching receipt", async () => {
    sessionState.sessions.length = 0;
    persistenceState.loadDraftDeckSubmission.mockResolvedValue(null);
    const guest = new P2PDraftGuest(
      {} as never,
      "phase2-ABCDE",
      {} as never,
      { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
    );
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };
    const handshake = privateGuest.handshakeOn({} as never, undefined, false);
    await Promise.resolve();
    sessionState.sessions[0]!.handler!({
      type: "draft_welcome",
      draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: "opaque-token",
      seatIndex: 2,
      draftCode: "draft-xyz",
      view: { launch_capability: "None", status: "Deckbuilding", draft_effects: [], seats: [] },
    });
    await handshake;

    const commanders = ["The Prismatic Piper", "The Prismatic Piper"];
    const submitted = guest.submitDeck(["Island"], commanders);
    await vi.waitFor(() => expect(persistenceState.saveDraftDeckSubmission).toHaveBeenCalledOnce());
    expect(persistenceState.saveDraftDeckSubmission).toHaveBeenCalledWith(
      "phase2-ABCDE",
      expect.objectContaining({ mainDeck: ["Island"], commanders }),
    );
    const sent = sessionState.sessions[0]!.send.mock.calls.find(
      ([message]) => (message as { type?: string }).type === "draft_submit_deck",
    )?.[0] as { submissionId: string; mainDeck: string[]; commanders: string[] };
    expect(sent).toMatchObject({ mainDeck: ["Island"], commanders });
    const sendIndex = sessionState.sessions[0]!.send.mock.calls.findIndex(
      ([message]) => (message as { type?: string }).type === "draft_submit_deck",
    );
    expect(persistenceState.saveDraftDeckSubmission.mock.invocationCallOrder[
      persistenceState.saveDraftDeckSubmission.mock.invocationCallOrder.length - 1
    ]!)
      .toBeLessThan(sessionState.sessions[0]!.send.mock.invocationCallOrder[sendIndex]!);

    sessionState.sessions[0]!.handler!({
      type: "draft_deck_submit_ack",
      submissionId: sent.submissionId,
      view: { launch_capability: "None", status: "Deckbuilding", draft_effects: [], seats: [] },
    });
    await submitted;
    expect(persistenceState.clearDraftDeckSubmission).toHaveBeenCalledWith(
      ownerOf("opaque-token"),
      sent.submissionId,
    );
  });

  it("serializes two rapid deck submits into one outbox command and acknowledgement", async () => {
    sessionState.sessions.length = 0;
    persistenceState.loadDraftDeckSubmission.mockResolvedValue(null);
    const guest = new P2PDraftGuest(
      {} as never, "phase2-ABCDE", {} as never,
      { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
    );
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };
    const handshake = privateGuest.handshakeOn({} as never, undefined, false);
    await Promise.resolve();
    sessionState.sessions[0]!.handler!({
      type: "draft_welcome", draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: "opaque-token", seatIndex: 2, draftCode: "draft-xyz",
      view: { launch_capability: "None", status: "Deckbuilding", draft_effects: [], seats: [] },
    });
    await handshake;
    await Promise.resolve();

    let releaseLoad!: () => void;
    persistenceState.loadDraftDeckSubmission.mockClear();
    persistenceState.loadDraftDeckSubmission.mockImplementationOnce(() => new Promise<null>((resolve) => {
      releaseLoad = () => resolve(null);
    }));

    const first = guest.submitDeck(["Island"], []);
    const second = guest.submitDeck(["Island"], []);
    expect(second).toBe(first);
    expect(persistenceState.loadDraftDeckSubmission).toHaveBeenCalledTimes(1);
    releaseLoad();
    await vi.waitFor(() => expect(persistenceState.saveDraftDeckSubmission).toHaveBeenCalledOnce());
    await vi.waitFor(() => expect(sessionState.sessions[0]!.send.mock.calls.some(
      ([message]) => (message as { type?: string }).type === "draft_submit_deck",
    )).toBe(true));
    const commands = sessionState.sessions[0]!.send.mock.calls.filter(
      ([message]) => (message as { type?: string }).type === "draft_submit_deck",
    );
    expect(commands).toHaveLength(1);
    const command = commands[0]![0] as { submissionId: string };
    sessionState.sessions[0]!.handler!({
      type: "draft_deck_submit_ack", submissionId: command.submissionId,
      view: { launch_capability: "None", status: "Deckbuilding", draft_effects: [], seats: [] },
    });
    await expect(Promise.all([first, second])).resolves.toEqual([undefined, undefined]);
  });

  it("releases only the rejected deck command so a corrected deck gets a new id", async () => {
    sessionState.sessions.length = 0;
    persistenceState.loadDraftDeckSubmission.mockResolvedValue(null);
    const guest = new P2PDraftGuest(
      {} as never, "phase2-ABCDE", {} as never,
      { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
    );
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };
    const handshake = privateGuest.handshakeOn({} as never, undefined, false);
    await Promise.resolve();
    sessionState.sessions[0]!.handler!({
      type: "draft_welcome", draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: "opaque-token", seatIndex: 2, draftCode: "draft-xyz",
      view: { launch_capability: "None", status: "Deckbuilding", draft_effects: [], seats: [] },
    });
    await handshake;
    const first = guest.submitDeck(["Island"], []);
    await vi.waitFor(() => expect(sessionState.sessions[0]!.send.mock.calls.some(
      ([message]) => (message as { type?: string }).type === "draft_submit_deck",
    )).toBe(true));
    const firstCommand = sessionState.sessions[0]!.send.mock.calls.find(
      ([message]) => (message as { type?: string }).type === "draft_submit_deck",
    )?.[0] as { submissionId: string };
    sessionState.sessions[0]!.handler!({
      type: "draft_error", submissionId: firstCommand.submissionId, reason: "Deck too small",
      submissionDisposition: "Rejected",
    });
    await expect(first).rejects.toThrow("Deck too small");
    expect(persistenceState.clearDraftDeckSubmission).toHaveBeenCalledWith(
      ownerOf("opaque-token"), firstCommand.submissionId,
    );
  });

  it("retains a deck outbox when the host reports a retryable durable failure", async () => {
    sessionState.sessions.length = 0;
    persistenceState.loadDraftDeckSubmission.mockResolvedValue(null);
    persistenceState.clearDraftDeckSubmission.mockClear();
    const guest = new P2PDraftGuest(
      {} as never, "phase2-ABCDE", {} as never,
      { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
    );
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };
    const handshake = privateGuest.handshakeOn({} as never, undefined, false);
    await Promise.resolve();
    sessionState.sessions[0]!.handler!({
      type: "draft_welcome", draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: "opaque-token", seatIndex: 2, draftCode: "draft-xyz",
      view: { launch_capability: "None", status: "Deckbuilding", draft_effects: [], seats: [] },
    });
    await handshake;
    const submitted = guest.submitDeck(["Island"], []);
    await vi.waitFor(() => expect(sessionState.sessions[0]!.send.mock.calls.some(
      ([message]) => (message as { type?: string }).type === "draft_submit_deck",
    )).toBe(true));
    const command = sessionState.sessions[0]!.send.mock.calls.find(
      ([message]) => (message as { type?: string }).type === "draft_submit_deck",
    )?.[0] as { submissionId: string };
    sessionState.sessions[0]!.handler!({
      type: "draft_error", submissionId: command.submissionId, reason: "IDB unavailable",
      submissionDisposition: "Retryable",
    });
    await expect(submitted).rejects.toThrow("IDB unavailable");
    expect(persistenceState.clearDraftDeckSubmission).not.toHaveBeenCalled();
  });

  it("reconnect replay resolves the original deck submission promise", async () => {
    sessionState.sessions.length = 0;
    persistenceState.loadDraftDeckSubmission.mockResolvedValue(null);
    const guest = new P2PDraftGuest(
      {} as never, "phase2-ABCDE", {} as never,
      { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
    );
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };
    const initialHandshake = privateGuest.handshakeOn({} as never, undefined, false);
    await Promise.resolve();
    sessionState.sessions[0]!.handler!({
      type: "draft_welcome", draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: "opaque-token", seatIndex: 2, draftCode: "draft-xyz",
      view: { launch_capability: "None", status: "Deckbuilding", draft_effects: [], seats: [] },
    });
    await initialHandshake;
    const submitted = guest.submitDeck(["Island"], []);
    await vi.waitFor(() => expect(sessionState.sessions[0]!.send.mock.calls.some(
      ([message]) => (message as { type?: string }).type === "draft_submit_deck",
    )).toBe(true));
    const command = sessionState.sessions[0]!.send.mock.calls.find(
      ([message]) => (message as { type?: string }).type === "draft_submit_deck",
    )?.[0] as { submissionId: string };
    persistenceState.loadDraftDeckSubmission.mockResolvedValue({
      hostPeerId: "phase2-ABCDE", draftCode: "draft-xyz", roomCode: "ABCDE",
      draftToken: "opaque-token", submissionId: command.submissionId,
      mainDeck: ["Island"], commanders: [], timestamp: Date.now(),
    });

    const reconnect = privateGuest.handshakeOn({} as never, undefined, true);
    await Promise.resolve();
    sessionState.sessions[1]!.handler!(reconnectAck);
    await reconnect;
    await vi.waitFor(() => expect(sessionState.sessions[1]!.send).toHaveBeenCalledWith(
      expect.objectContaining({ type: "draft_submit_deck", submissionId: command.submissionId }),
    ));
    sessionState.sessions[1]!.handler!({
      type: "draft_deck_submit_ack", submissionId: command.submissionId,
      view: { launch_capability: "None", status: "Deckbuilding", draft_effects: [], seats: [] },
    });
    await submitted;
  });

  it("does not replay an outbox belonging to a different pod on the same host peer", async () => {
    sessionState.sessions.length = 0;
    persistenceState.loadDraftDeckSubmission.mockImplementation(async (_hostPeerId: string, identity?: {
      roomCode: string;
      draftToken: string;
    }) => {
      if (identity?.roomCode === "OLD12" && identity.draftToken === "old-token") {
        return {
          hostPeerId: "phase2-ABCDE",
          draftCode: "old-pod",
          roomCode: "OLD12",
          draftToken: "old-token",
          submissionId: "old-submission",
          mainDeck: ["Island"],
          commanders: [],
          timestamp: Date.now(),
        };
      }
      return null;
    });
    const guest = new P2PDraftGuest(
      {} as never, "phase2-ABCDE", {} as never,
      { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
    );
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };
    const handshake = privateGuest.handshakeOn({} as never, undefined, false);
    await Promise.resolve();
    sessionState.sessions[0]!.handler!({
      type: "draft_welcome", draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: "new-token", seatIndex: 2, draftCode: "new-pod",
      view: { launch_capability: "None", status: "Deckbuilding", draft_effects: [], seats: [] },
    });
    await handshake;
    await vi.waitFor(() => expect(persistenceState.loadDraftDeckSubmission).toHaveBeenCalledWith(
      "phase2-ABCDE", { roomCode: "ABCDE", draftToken: "new-token" },
    ));
    expect(sessionState.sessions[0]!.send).not.toHaveBeenCalledWith(expect.objectContaining({
      type: "draft_submit_deck",
    }));
  });

  it("hands the committed pointer to its owner only after the guest token has committed", async () => {
    sessionState.sessions.length = 0;
    persistenceState.saveDraftGuestSession.mockClear();
    let finishIdbWrite!: () => void;
    persistenceState.saveDraftGuestSession.mockImplementationOnce(() => new Promise<void>((resolve) => {
      finishIdbWrite = resolve;
    }));
    const guest = new P2PDraftGuest(
      {} as never,
      "phase2-ABCDE",
      {} as never,
      { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
    );
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };

    let settled = false;
    const emitted: Array<{ event: DraftGuestEvent; settled: boolean }> = [];
    guest.onEvent((event) => emitted.push({ event, settled }));
    const handshake = privateGuest.handshakeOn({} as never, undefined, false)
      .then(() => { settled = true; });
    await Promise.resolve();
    sessionState.sessions[0]!.handler!({
      type: "draft_welcome",
      draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: "opaque-token",
      seatIndex: 2,
      draftCode: "draft-xyz",
      view: { launch_capability: "None", status: "Deckbuilding", draft_effects: [], seats: [] },
    });
    await Promise.resolve();

    // A reload in this gap sees no pointer and therefore cannot attempt a
    // reconnect that lacks a committed token.
    expect(emitted.map(({ event }) => event.type)).not.toContain("recoveryCommitted");
    expect(settled).toBe(false);

    finishIdbWrite();
    await handshake;
    expect(emitted[0]).toEqual({
      event: {
        type: "recoveryCommitted",
        pointer: {
          roomCode: "ABCDE",
          displayName: "Alice",
          hostPeerId: "phase2-ABCDE",
          capabilityId: writtenCapabilityId(),
        },
        recovery: expect.anything(),
      },
      settled: false,
    });
    expect(persistenceState.loadDraftGuestCapability).not.toHaveBeenCalled();
  });

  it("clears recovery and the deck outbox only after the host acknowledges leave", async () => {
    const guest = new P2PDraftGuest(
      { destroy: vi.fn() } as never,
      "phase2-ABCDE",
      {} as never,
      { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
    );
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };
    const handshake = privateGuest.handshakeOn({} as never, undefined, false);
    await Promise.resolve();
    sessionState.sessions[0]!.handler!({
      type: "draft_welcome", draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: "leave-token", seatIndex: 2, draftCode: "draft-xyz",
      view: { launch_capability: "None", status: "Lobby", draft_effects: [], seats: [] }, workspaceState: null,
    });
    await handshake;

    const leave = guest.leave();
    await vi.waitFor(() => expect(sessionState.sessions[0]!.send).toHaveBeenCalledWith({
      type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
    }));
    expect(persistenceState.clearDraftGuestRecovery).not.toHaveBeenCalled();
    expect(persistenceState.clearDraftDeckSubmission).not.toHaveBeenCalled();

    sessionState.sessions[0]!.handler!({
      type: "draft_leave_ack", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
    });
    await leave;
    expectTerminalClears("leave-token", writtenCapabilityId());
  });

  it("keeps a dropped leave acknowledgement recoverable and permits a later leave", async () => {
    const events: unknown[] = [];
    const guest = new P2PDraftGuest(
      { destroy: vi.fn() } as never,
      "phase2-ABCDE",
      {} as never,
      { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
    );
    guest.onEvent((event) => events.push(event));
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };
    const handshake = privateGuest.handshakeOn({} as never, undefined, false);
    await Promise.resolve();
    sessionState.sessions[0]!.handler!({
      type: "draft_welcome", draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: "leave-token", seatIndex: 2, draftCode: "draft-xyz",
      view: { launch_capability: "None", status: "Lobby", draft_effects: [], seats: [] }, workspaceState: null,
    });
    await handshake;

    const abandonedLeave = guest.leave();
    await vi.waitFor(() => expect(sessionState.sessions[0]!.send).toHaveBeenCalledWith({
      type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
    }));
    sessionState.sessions[0]!.end!();

    await expect(abandonedLeave).rejects.toThrow("disconnected before acknowledging leave");
    expect(guest.token).toBe("leave-token");
    expect(events).toContainEqual({ type: "reconnecting", attempt: 1 });
    expect(persistenceState.clearDraftGuestRecovery).not.toHaveBeenCalled();

    const reconnect = privateGuest.handshakeOn({} as never, undefined, true);
    await Promise.resolve();
    sessionState.sessions[1]!.handler!(reconnectAck);
    await reconnect;

    const laterLeave = guest.leave();
    await vi.waitFor(() => expect(sessionState.sessions[1]!.send).toHaveBeenCalledWith({
      type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
    }));
    sessionState.sessions[1]!.handler!({
      type: "draft_leave_ack", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
    });
    await laterLeave;
    const capabilityId = writtenCapabilityId();
    // The reconnect acknowledgement reuses the name the welcome bound.
    expect(persistenceState.saveDraftGuestSession).toHaveBeenCalledTimes(2);
    expect(persistenceState.saveDraftGuestSession.mock.calls[1]![1].capabilityId).toBe(capabilityId);
    expectTerminalClears("leave-token", capabilityId);
  });

  it("clears recovery and the deck outbox when the host ends the draft", async () => {
    const guest = new P2PDraftGuest(
      {} as never,
      "phase2-ABCDE",
      {} as never,
      { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
    );
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };
    const handshake = privateGuest.handshakeOn({} as never, undefined, false);
    await Promise.resolve();
    sessionState.sessions[0]!.handler!({
      type: "draft_welcome", draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: "host-left-token", seatIndex: 2, draftCode: "draft-xyz",
      view: { launch_capability: "None", status: "Lobby", draft_effects: [], seats: [] }, workspaceState: null,
    });
    await handshake;
    persistenceState.clearDraftGuestRecovery.mockClear();
    persistenceState.clearDraftDeckSubmission.mockClear();

    sessionState.sessions[0]!.handler!({ type: "draft_host_left", reason: "Host left" });
    await vi.waitFor(() => expect(guest.isRecoveryRevoked).toBe(true));
    expectTerminalClears("host-left-token", writtenCapabilityId());
  });

  it.each([
    ["draft_kicked", { type: "draft_kicked", reason: "Removed from draft" }, { type: "kicked", reason: "Removed from draft" }],
    ["draft_host_left", { type: "draft_host_left", reason: "Host left" }, { type: "hostLeft", reason: "Host left" }],
  ])("settles a pending leave when the host sends %s", async (_messageType, message, terminalEvent) => {
    const events: unknown[] = [];
    const guest = new P2PDraftGuest(
      {} as never,
      "phase2-ABCDE",
      {} as never,
      { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
    );
    guest.onEvent((event) => events.push(event));
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };
    const handshake = privateGuest.handshakeOn({} as never, undefined, false);
    await Promise.resolve();
    sessionState.sessions[0]!.handler!({
      type: "draft_welcome", draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: "leave-token", seatIndex: 2, draftCode: "draft-xyz",
      view: { launch_capability: "None", status: "Lobby", draft_effects: [], seats: [] }, workspaceState: null,
    });
    await handshake;

    const leave = guest.leave();
    await vi.waitFor(() => expect(sessionState.sessions[0]!.send).toHaveBeenCalledWith({
      type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "leave-token",
    }));
    sessionState.sessions[0]!.handler!(message);

    await expect(leave).resolves.toBeUndefined();
    expect(events).toContainEqual(terminalEvent);
  });

  it("finishes terminal host handling when recovery cleanup fails", async () => {
    const events: unknown[] = [];
    const guest = new P2PDraftGuest(
      {} as never,
      "phase2-ABCDE",
      {} as never,
      { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
    );
    guest.onEvent((event) => events.push(event));
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };
    const handshake = privateGuest.handshakeOn({} as never, undefined, false);
    await Promise.resolve();
    sessionState.sessions[0]!.handler!({
      type: "draft_welcome", draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: "host-left-token", seatIndex: 2, draftCode: "draft-xyz",
      view: { launch_capability: "None", status: "Lobby", draft_effects: [], seats: [] }, workspaceState: null,
    });
    await handshake;
    persistenceState.clearDraftGuestRecovery.mockRejectedValueOnce(new Error("storage unavailable"));
    persistenceState.clearDraftDeckSubmission.mockRejectedValueOnce(new Error("outbox unavailable"));

    sessionState.sessions[0]!.handler!({ type: "draft_host_left", reason: "Host left" });

    await vi.waitFor(() => expect(guest.isRecoveryRevoked).toBe(true));
    expect(events).toContainEqual({ type: "hostLeft", reason: "Host left" });
    expectTerminalClears("host-left-token", writtenCapabilityId());
  });

  it("finishes terminal host handling when the capability read fails", async () => {
    const events: unknown[] = [];
    persistenceState.loadDraftGuestCapability.mockRejectedValueOnce(new Error("storage unavailable"));
    const guest = new P2PDraftGuest(
      {} as never,
      "phase2-ABCDE",
      {} as never,
      { kind: "reconnect", roomCode: "ABCDE", displayName: "Alice", draftToken: "opaque-token" },
    );
    guest.onEvent((event) => events.push(event));
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };
    const attempt = privateGuest.handshakeOn({} as never, undefined, true);
    await Promise.resolve();

    sessionState.sessions[0]!.handler!({ type: "draft_host_left", reason: "Host left" });

    await vi.waitFor(() => expect(guest.isRecoveryRevoked).toBe(true));
    expect(events).toContainEqual({ type: "hostLeft", reason: "Host left" });
    expect(persistenceState.loadDraftGuestCapability).toHaveBeenCalledExactlyOnceWith(ownerOf("opaque-token"));
    expect(persistenceState.clearDraftGuestRecovery).not.toHaveBeenCalled();
    expect(persistenceState.clearDraftDeckSubmission).toHaveBeenCalledWith(ownerOf("opaque-token"));

    sessionState.sessions[0]!.end!();
    await expect(attempt).rejects.toThrow("disconnected before acknowledging");
  });

  it("waits for token persistence before completing a reconnect acknowledgement", async () => {
    sessionState.sessions.length = 0;
    persistenceState.saveDraftGuestSession.mockClear();
    let finishIdbWrite!: () => void;
    persistenceState.saveDraftGuestSession.mockImplementationOnce(() => new Promise<void>((resolve) => {
      finishIdbWrite = resolve;
    }));
    const guest = new P2PDraftGuest(
      {} as never,
      "phase2-ABCDE",
      {} as never,
      { kind: "reconnect", roomCode: "ABCDE", displayName: "Alice", draftToken: "opaque-token" },
    );
    const events: DraftGuestEvent[] = [];
    guest.onEvent((event) => events.push(event));
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };

    persistenceState.loadDraftGuestCapability.mockResolvedValueOnce({
      ...ownerOf("opaque-token"),
      capabilityId: "stored-cap",
    });

    let settled = false;
    const handshake = privateGuest.handshakeOn({} as never, undefined, true)
      .then(() => { settled = true; });
    await Promise.resolve();
    sessionState.sessions[0]!.handler!(reconnectAck);
    // The capability read precedes the write, so one microtask no longer reaches it.
    await vi.waitFor(() => expect(persistenceState.saveDraftGuestSession).toHaveBeenCalledOnce());

    expect(events).toEqual([]);
    expect(settled).toBe(false);

    finishIdbWrite();
    await handshake;
    expect(persistenceState.loadDraftGuestCapability).toHaveBeenCalledExactlyOnceWith(ownerOf("opaque-token"));
    expect(persistenceState.loadDraftGuestCapability).toHaveBeenCalledBefore(
      persistenceState.saveDraftGuestSession,
    );
    expect(persistenceState.saveDraftGuestSession.mock.calls[0]![1].capabilityId).toBe("stored-cap");
    expect(events[0]).toEqual({
      type: "recoveryCommitted",
      pointer: {
        roomCode: "ABCDE",
        displayName: "Alice",
        hostPeerId: "phase2-ABCDE",
        capabilityId: "stored-cap",
      },
      recovery: expect.anything(),
    });
  });

  it.each<[string, DraftGuestCapability | null]>([
    ["an unnamed stored record", { ...ownerOf("opaque-token"), capabilityId: null }],
    ["no stored record", null],
  ])("names an unnamed capability at its first acknowledgement: %s", async (_label, stored) => {
    persistenceState.loadDraftGuestCapability.mockResolvedValueOnce(stored);
    const guest = new P2PDraftGuest(
      {} as never,
      "phase2-ABCDE",
      {} as never,
      { kind: "reconnect", roomCode: "ABCDE", displayName: "Alice", draftToken: "opaque-token" },
    );
    const events: DraftGuestEvent[] = [];
    guest.onEvent((event) => events.push(event));
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };

    const handshake = privateGuest.handshakeOn({} as never, undefined, true);
    await Promise.resolve();
    sessionState.sessions[0]!.handler!(reconnectAck);
    await handshake;

    expect(persistenceState.loadDraftGuestCapability).toHaveBeenCalledExactlyOnceWith(ownerOf("opaque-token"));
    const capabilityId = writtenCapabilityId();
    expect(capabilityId).not.toBe("stored-cap");
    expect(events).toContainEqual({
      type: "recoveryCommitted",
      pointer: expect.objectContaining({ capabilityId }),
      recovery: expect.anything(),
    });
  });

  it.each<[string, "UnknownToken" | "Kicked", DraftGuestCapability | null]>([
    ["UnknownToken, stored record", "UnknownToken", { ...ownerOf("opaque-token"), capabilityId: "stored-cap" }],
    ["Kicked, stored record", "Kicked", { ...ownerOf("opaque-token"), capabilityId: "stored-cap" }],
    ["UnknownToken, no stored record", "UnknownToken", null],
    ["Kicked, no stored record", "Kicked", null],
  ])("revokes exactly the capability its token owns when the host refuses it (%s)", async (_label, kind, stored) => {
    const events: unknown[] = [];
    persistenceState.loadDraftGuestCapability.mockResolvedValueOnce(stored);
    const guest = new P2PDraftGuest(
      {} as never,
      "phase2-ABCDE",
      {} as never,
      { kind: "reconnect", roomCode: "ABCDE", displayName: "Alice", draftToken: "opaque-token" },
    );
    guest.onEvent((event) => events.push(event));
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };

    const attempt = privateGuest.handshakeOn({} as never, undefined, true);
    await Promise.resolve();
    sessionState.sessions[0]!.handler!({ type: "draft_reconnect_rejected", kind, reason: "Refused" });

    await expect(attempt).rejects.toThrow("Refused");
    await vi.waitFor(() => expect(events).toContainEqual({
      type: "reconnectFailed",
      failure: { kind: "invalid", message: "Refused" },
    }));
    expect(guest.isRecoveryRevoked).toBe(true);
    expect(persistenceState.loadDraftGuestCapability).toHaveBeenCalledExactlyOnceWith(ownerOf("opaque-token"));
    if (stored) {
      expect(persistenceState.clearDraftGuestRecovery).toHaveBeenCalledExactlyOnceWith(stored);
    } else {
      expect(persistenceState.clearDraftGuestRecovery).not.toHaveBeenCalled();
    }
    expect(persistenceState.clearDraftDeckSubmission).toHaveBeenCalledExactlyOnceWith(ownerOf("opaque-token"));
  });

  it("hands no pointer to its owner when the token write fails", async () => {
    sessionState.sessions.length = 0;
    persistenceState.saveDraftGuestSession.mockRejectedValueOnce(new Error("IDB unavailable"));
    const guest = new P2PDraftGuest(
      {} as never,
      "phase2-ABCDE",
      {} as never,
      { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
    );
    const events: DraftGuestEvent[] = [];
    guest.onEvent((event) => events.push(event));
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };

    const handshake = privateGuest.handshakeOn({} as never, undefined, false);
    await Promise.resolve();
    sessionState.sessions[0]!.handler!({
      type: "draft_welcome",
      draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: "opaque-token",
      seatIndex: 2,
      draftCode: "draft-xyz",
      view: { launch_capability: "None", status: "Deckbuilding", draft_effects: [], seats: [] },
    });

    await expect(handshake).rejects.toThrow("IDB unavailable");
    expect(events).toEqual([{ type: "error", message: "Could not save draft recovery details" }]);
  });

  it("hands no pointer to its owner when the session ends during the token write", async () => {
    sessionState.sessions.length = 0;
    persistenceState.saveDraftGuestSession.mockClear();
    let finishIdbWrite!: () => void;
    persistenceState.saveDraftGuestSession.mockImplementationOnce(() => new Promise<void>((resolve) => {
      finishIdbWrite = resolve;
    }));
    const guest = new P2PDraftGuest(
      {} as never,
      "phase2-ABCDE",
      {} as never,
      { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
    );
    const events: DraftGuestEvent[] = [];
    guest.onEvent((event) => events.push(event));
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };

    const handshake = privateGuest.handshakeOn({} as never, undefined, false);
    await Promise.resolve();
    const handled = sessionState.sessions[0]!.handler!({
      type: "draft_welcome",
      draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: "opaque-token",
      seatIndex: 2,
      draftCode: "draft-xyz",
      view: { launch_capability: "None", status: "Deckbuilding", draft_effects: [], seats: [] },
    }) as unknown as Promise<void>;
    await vi.waitFor(() => expect(persistenceState.saveDraftGuestSession).toHaveBeenCalledOnce());

    sessionState.sessions[0]!.end!();
    await expect(handshake).rejects.toThrow("disconnected before acknowledging");

    finishIdbWrite();
    await handled;
    // Reach: the private write committed and its continuation ran to the end.
    expect(writtenCapabilityId()).toEqual(expect.any(String));
    expect(events.map((event) => event.type)).not.toContain("recoveryCommitted");
  });

  it("commits and hands over nothing when a guest without a token is acknowledged", async () => {
    sessionState.sessions.length = 0;
    persistenceState.saveDraftGuestSession.mockClear();
    const guest = new P2PDraftGuest(
      {} as never,
      "phase2-ABCDE",
      {} as never,
      { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
    );
    const events: DraftGuestEvent[] = [];
    guest.onEvent((event) => events.push(event));
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };

    const handshake = privateGuest.handshakeOn({} as never, undefined, false);
    await Promise.resolve();
    sessionState.sessions[0]!.handler!(reconnectAck);
    await handshake;

    expect(persistenceState.saveDraftGuestSession).not.toHaveBeenCalled();
    expect(events).toContainEqual({ type: "reconnected", seatIndex: 2 });
    expect(events.map((event) => event.type)).not.toContain("recoveryCommitted");
  });

  /** A guest at its admission: a new seat's welcome, or a resumed seat's reconnect acknowledgement. */
  function admit(reconnect: boolean) {
    sessionState.sessions.length = 0;
    const guest = new P2PDraftGuest(
      {} as never,
      "phase2-ABCDE",
      {} as never,
      reconnect
        ? { kind: "reconnect", roomCode: "ABCDE", displayName: "Alice", draftToken: "opaque-token" }
        : { kind: "new", roomCode: "ABCDE", displayName: "Alice" },
    );
    const events: DraftGuestEvent[] = [];
    guest.onEvent((event) => events.push(event));
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };
    const handshake = privateGuest.handshakeOn({} as never, undefined, reconnect);
    const acknowledge = () => sessionState.sessions[0]!.handler!(reconnect ? reconnectAck : {
      type: "draft_welcome",
      draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: "opaque-token",
      seatIndex: 2,
      draftCode: "draft-xyz",
      view: { launch_capability: "None", status: "Deckbuilding", draft_effects: [], seats: [] },
    }) as unknown as Promise<void>;
    return { events, handshake, acknowledge };
  }

  it.each([false, true])(
    "hands no pointer to its owner when the session ends while it waits for the recovery-pointer transaction (reconnect: %s)",
    async (reconnect) => {
      let grant!: () => void;
      const granted = new Promise<void>((resolve) => {
        grant = resolve;
      });
      const bodyResults: unknown[] = [];
      persistenceState.withActiveDraftPointer.mockImplementationOnce(async (body) => {
        await granted;
        const value = body({} as ActiveDraftPointerTxn);
        bodyResults.push(value);
        return { status: "committed", value };
      });
      const { events, handshake, acknowledge } = admit(reconnect);
      await Promise.resolve();
      const handled = acknowledge();
      await vi.waitFor(() => expect(persistenceState.withActiveDraftPointer).toHaveBeenCalledOnce());

      const rejected = expect(handshake).rejects.toThrow("disconnected before acknowledging");
      sessionState.sessions[0]!.end!();
      await rejected;

      grant();
      await handled;
      // Reach: the private write committed, and the transaction's body ran once and declined.
      expect(persistenceState.saveDraftGuestSession).toHaveBeenCalledOnce();
      expect(bodyResults).toEqual([false]);
      expect(events.map((event) => event.type)).not.toContain("recoveryCommitted");
    },
  );

  it.each([false, true])(
    "fails its admission with the save-error text when the recovery-pointer transaction cannot run (reconnect: %s)",
    async (reconnect) => {
      persistenceState.withActiveDraftPointer.mockResolvedValueOnce({ status: "skipped", reason: "lock-refused" });
      const { events, handshake, acknowledge } = admit(reconnect);
      await Promise.resolve();
      void acknowledge();

      await expect(handshake).rejects.toThrow("Recovery pointer unavailable: lock-refused");
      // Reach: the private write committed, then the transaction was requested once.
      expect(persistenceState.saveDraftGuestSession).toHaveBeenCalledOnce();
      expect(persistenceState.withActiveDraftPointer).toHaveBeenCalledOnce();
      expect(events).toEqual([{ type: "error", message: "Could not save draft recovery details" }]);
    },
  );

  it.each([DRAFT_PROTOCOL_VERSION, 33])(
    "admits an opened printing only after the draft v%s handshake",
    async (version) => {
      const events: DraftGuestEvent[] = [];
      const guest = new P2PDraftGuest(
        {} as never,
        "phase2-ABCDE",
        {} as never,
        { kind: "reconnect", roomCode: "ABCDE", displayName: "Alice", draftToken: "opaque-token" },
      );
      guest.onEvent((event) => events.push(event));
      const privateGuest = guest as unknown as {
        handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
      };
      const printing = {
        set_code: "DMR", collector_number: "388",
        finish: { foil: "retro" }, resolved_finish: { foil: "retro" },
      };
      const card = {
        instance_id: "DMR-2-0-0", name: "Tormod's Crypt", set_code: "DMR",
        collector_number: "388", rarity: "uncommon", colors: [], cmc: 0,
        type_line: "Artifact", printing,
      };

      const handshake = privateGuest.handshakeOn({} as never, undefined, true);
      await Promise.resolve();
      expect(sessionState.sessions[0]!.send).toHaveBeenCalledWith(
        expect.objectContaining({ type: "draft_reconnect", draftProtocolVersion: DRAFT_PROTOCOL_VERSION }),
      );
      sessionState.sessions[0]!.handler!({
        ...reconnectAck,
        // v33 is the deployed draft protocol before opened printing provenance.
        draftProtocolVersion: version,
        view: { ...reconnectAck.view, pool: [card] },
      });

      if (version === 33) {
        await expect(handshake).rejects.toThrow("Draft protocol mismatch");
        expect(events).toContainEqual(expect.objectContaining({
          type: "reconnectFailed",
          failure: expect.objectContaining({ kind: "incompatible" }),
        }));
        expect(events.some(({ type }) => type === "viewUpdated")).toBe(false);
        expect(persistenceState.saveDraftGuestSession).not.toHaveBeenCalled();
      } else {
        await handshake;
        expect(events).toContainEqual({
          type: "viewUpdated", view: expect.objectContaining({ pool: [card] }),
        });
      }
    },
  );

  it("refuses a v33 guest before admitting it to the current host", async () => {
    const host = new P2PDraftHost(
      {} as never, () => () => {}, {} as never, "Premier", 8, "Host", "Swiss", "Casual",
    );
    const privateHost = host as unknown as {
      handleNewConnection: (connection: unknown) => void;
      handleNewGuest: (session: unknown, displayName: string) => Promise<void>;
    };
    const admit = vi.spyOn(privateHost, "handleNewGuest").mockResolvedValue(undefined);
    privateHost.handleNewConnection({});
    const old = sessionState.sessions[0]!;
    old.handler!({ type: "draft_join", draftProtocolVersion: 33, displayName: "Old guest" });
    await vi.waitFor(() => expect(old.close).toHaveBeenCalledOnce());
    expect(old.send).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      type: "draft_reconnect_rejected", kind: "ProtocolMismatch",
    }));
    expect(admit).not.toHaveBeenCalled();

    privateHost.handleNewConnection({});
    sessionState.sessions[1]!.handler!({
      type: "draft_join", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, displayName: "Current guest",
    });
    await vi.waitFor(() => expect(admit).toHaveBeenCalledExactlyOnceWith(
      expect.anything(), "Current guest",
    ));
  });

  it("treats a v14 rejection as terminal without revoking recovery credentials", async () => {
    sessionState.sessions.length = 0;
    persistenceState.clearDraftGuestRecovery.mockClear();
    const guest = new P2PDraftGuest(
      {} as never,
      "phase2-ABCDE",
      {} as never,
      { kind: "reconnect", roomCode: "ABCDE", displayName: "Alice", draftToken: "opaque-token" },
    );
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
      terminated: boolean;
    };

    const attempt = privateGuest.handshakeOn({} as never, undefined, true);
    await Promise.resolve();
    sessionState.sessions[0]!.handler!(validateDraftMessage({
      type: "draft_reconnect_rejected",
      reason: "Refresh to reconnect",
    }));

    await expect(attempt).rejects.toThrow("Refresh to reconnect");
    expect(privateGuest.terminated).toBe(true);
    expect(persistenceState.clearDraftGuestRecovery).not.toHaveBeenCalled();
    expect(persistenceState.loadDraftGuestCapability).not.toHaveBeenCalled();
  });

  it("cannot let a delayed acknowledgement from a retired NoReconnectWindow attempt promote a newer attempt", async () => {
    sessionState.sessions.length = 0;
    const guest = new P2PDraftGuest(
      {} as never,
      "phase2-ABCDE",
      {} as never,
      { kind: "reconnect", roomCode: "ABCDE", displayName: "Alice", draftToken: "opaque-token" },
    );
    const privateGuest = guest as unknown as {
      handshakeOn: (connection: unknown, signal: AbortSignal | undefined, reconnect: boolean) => Promise<void>;
    };

    const first = privateGuest.handshakeOn({} as never, undefined, true);
    await Promise.resolve();
    sessionState.sessions[0]!.handler!({
      type: "draft_reconnect_rejected",
      kind: "NoReconnectWindow",
      reason: "Another connection still owns this seat",
    });
    await expect(first).rejects.toThrow("Another connection");
    expect(sessionState.sessions[0]!.close).toHaveBeenCalled();

    let secondSettled = false;
    const second = privateGuest.handshakeOn({} as never, undefined, true)
      .then(() => { secondSettled = true; });
    await Promise.resolve();

    // A late ack from the retired transport is ignored by the active-session
    // identity gate rather than resolving the newer handshake.
    sessionState.sessions[0]!.handler!(reconnectAck);
    await Promise.resolve();
    expect(secondSettled).toBe(false);

    sessionState.sessions[1]!.handler!(reconnectAck);
    await expect(second).resolves.toBeUndefined();
    expect(secondSettled).toBe(true);
  });

  it("dials the reconnect transport with the shared ordered-channel connect options", async () => {
    // Unlike every other test here, this one needs a real `guestPeer`: the dial
    // is `this.guestPeer.connect(...)`, which the shared `{} as never` peer
    // cannot answer.
    const connHandlers = new Map<string, (arg?: unknown) => void>();
    const reconnectConn = {
      on: vi.fn((event: string, handler: (arg?: unknown) => void) => {
        connHandlers.set(event, handler);
      }),
    };
    const connect = vi.fn(() => reconnectConn);
    const guest = new P2PDraftGuest(
      { connect } as never,
      "phase2-ABCDE",
      {} as never,
      { kind: "reconnect", roomCode: "ABCDE", displayName: "Alice", draftToken: "opaque-token" },
    );
    const privateGuest = guest as unknown as {
      openReconnectConnection: (signal?: AbortSignal) => Promise<unknown>;
    };

    const dial = privateGuest.openReconnectConnection();

    // `reliable: true` is what PeerJS maps to `createDataChannel(…, { ordered
    // }) `; an option-less dial silently yields an unordered channel that a
    // TURN relay will actually reorder.
    expect(connect).toHaveBeenCalledWith("phase2-ABCDE", PEER_CONNECT_OPTIONS);

    connHandlers.get("open")!();
    await expect(dial).resolves.toBe(reconnectConn);
  });
});

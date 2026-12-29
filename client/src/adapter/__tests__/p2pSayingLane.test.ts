import { describe, expect, it, vi } from "vitest";

import { FakeDataConnection } from "../../network/__tests__/fakeDataConnection.ts";
import type { PeerSession } from "../../network/peer.ts";
import { WIRE_PROTOCOL_VERSION, type P2PMessage } from "../../network/protocol.ts";
import type { TransportConnection, TransportPeer } from "../../network/transport.ts";
import type {
  InteractionChoiceId,
  InteractionId,
} from "../generated/interaction/index.ts";
import { NativeP2PBridge, P2PGuestAdapter, P2PHostAdapter, type P2PAdapterEvent } from "../p2p-adapter.ts";
import {
  AdapterError,
  AdapterErrorCode,
  actionRejectionError,
  EMPTY_LEGAL_ACTIONS,
  type ActionRejection,
  type GameAction,
  type GameEvent,
  type GameLogEntry,
  type GameState,
  type InteractionSubmission,
  type SayPhraseExpiryTarget,
  type SubmitResult,
} from "../types.ts";
import { SubmissionSlot, type PendingSubmission } from "../submissionSlot.ts";

type SayingAction = Extract<GameAction, { type: "SayPhrase" }>;
type SayingResult = {
  type: "saying_result";
  payment: number;
  seq: number;
  accepted: boolean;
  message?: string;
};
type PendingSaying = {
  resolve: (result: SubmitResult) => void;
  reject: (error: Error) => void;
  timer: ReturnType<typeof setTimeout>;
};

/**
 * The guest adapter's transport and reply slot, without a live PeerJS session.
 * These are exactly the fields `submitSaying` / `settleSaying` touch, so the
 * test exercises the real methods rather than a reimplementation of them.
 */
type GuestInternals = {
  assignedPlayerId: number | null;
  authenticatedSession: unknown;
  pendingSayings: Map<string, PendingSaying>;
  submissions: SubmissionSlot;
  pendingSubmissionTimer: ReturnType<typeof setTimeout> | null;
  send: (message: unknown) => Promise<boolean>;
  submitSaying: (action: SayingAction) => Promise<SubmitResult>;
  settleSaying: (result: SayingResult) => void;
  parkPendingSubmission: (
    resolve: (result: SubmitResult) => void,
    reject: (error: Error) => void,
  ) => PendingSubmission;
  settlePendingSubmission: (outcome: {
    kind: "resolve";
    result: SubmitResult;
  }, requestId?: unknown) => boolean;
};

const EMPTY: SubmitResult = { events: [], log_entries: [] };

type HostInternals = {
  disposed: boolean;
  ownsAuthority: () => boolean;
  nativeBridge: {
    sayPhraseExpiry: (lapse?: number) => Promise<SayPhraseExpiryTarget | null>;
  };
  applyBrowserMutation: <T>(run: () => Promise<T>) => Promise<T>;
  publishHostSnapshot: (result: SubmitResult) => Promise<boolean>;
  broadcastStateUpdate: (transition: unknown, terminalReason?: string, saying?: boolean) => Promise<void>;
  runAiLoop: () => Promise<void>;
  persistAuthoritativeState: () => void;
  scheduleSayPhraseExpiry: () => void;
  expireSayPhrase: (paymentId: number, timerGen?: number) => Promise<void>;
  listeners?: Set<unknown>;
  sayExpiryTimerGeneration?: number;
  gameRunState: string;
};

type HostGuestMessageInternals = {
  handlePendingTerminalReconnectFrame: (session: unknown, msg: unknown) => boolean;
  authenticatedGuestPlayerId: (session: unknown, msg: unknown) => number | null;
  concedingSeats: Set<number>;
  eliminatedSeats: Set<number>;
  gameRunState: string;
  guestSessions: Map<number, unknown>;
  applyBrowserMutation: <T>(run: () => Promise<T>) => Promise<{ result: T }>;
  nativeBridge?: {
    submitAction?: (action: GameAction, player: number) => Promise<{ result: SubmitResult }>;
    submitInteraction?: (submission: unknown, player: number, atMs?: number) => Promise<SubmitResult>;
    takeSettledCommandSettlement?: (player: number) => { kind: "publish" | "recovery"; revision: number } | undefined;
  };
  wasm?: {
    submitInteraction?: (submission: unknown, player: number, atMs?: number) => Promise<SubmitResult>;
  };
  publishHostSnapshot: (result: SubmitResult) => Promise<boolean>;
  broadcastStateUpdate: (
    transition: unknown,
    terminalReason?: string,
    saying?: boolean,
  ) => Promise<void>;
  runAiLoop: () => Promise<void>;
  persistAuthoritativeState: () => void;
  send: (session: unknown, msg: unknown) => Promise<boolean>;
  sendSayingFailure: (session: unknown, action: GameAction, error: unknown) => void;
  handleGuestMessage: (
    session: unknown,
    msg: P2PMessage,
    receivedAtMs: number,
  ) => Promise<void>;
};

function makeGuest(sendAccepted: boolean): GuestInternals {
  const adapter = Object.create(
    P2PGuestAdapter.prototype,
  ) as unknown as GuestInternals;
  adapter.assignedPlayerId = 0;
  adapter.authenticatedSession = {};
  adapter.pendingSayings = new Map();
  adapter.submissions = new SubmissionSlot();
  adapter.pendingSubmissionTimer = null;
  adapter.send = vi.fn(async () => sendAccepted);
  return adapter;
}

function saying(seq = 1): SayingAction {
  return {
    type: "SayPhrase",
    data: { payment: 7, seq, at_ms: 1, report: "Saying" },
  };
}

function remoteState(label: string): GameState {
  return {
    label,
    turn_number: 1,
    active_player: 0,
    priority_player: 1,
    phase: "PreCombatMain",
    players: [],
    objects: {},
    waiting_for: { type: "UnlessPayment", data: { player: 1 } },
  } as unknown as GameState;
}

function createFakePeer(): {
  peer: {
    on: () => void;
    off: () => void;
    connect: () => never;
    destroy: () => void;
  };
} {
  return {
    peer: {
      on() {},
      off() {},
      connect() {
        throw new Error("not used in tests");
      },
      destroy() {},
    },
  };
}

async function authenticatedGuest(conn: FakeDataConnection, playerId = 1): Promise<P2PGuestAdapter> {
  const { peer } = createFakePeer();
  const adapter = new P2PGuestAdapter(
    { player: { main_deck: [], sideboard: [] } },
    peer as unknown as TransportPeer,
    "host-peer",
    conn as unknown as TransportConnection,
  );
  await adapter.initialize();
  await conn.simulateData({
    type: "game_setup",
    wireProtocolVersion: WIRE_PROTOCOL_VERSION,
    assignedPlayerId: playerId,
    playerToken: `seat-token-${playerId}`,
    revision: 1,
    state: remoteState("initial"),
    events: [],
    legalActions: [],
  });
  return adapter;
}

describe("P2P saying reply lane", () => {
  it("rejects a saying whose bytes never left instead of counting it", async () => {
    const guest = makeGuest(false);

    await expect(guest.submitSaying(saying())).rejects.toMatchObject({
      code: AdapterErrorCode.ACTION_NOT_SENT,
    });
    expect(guest.pendingSayings.size).toBe(0);
  });

  it("settles a saying without consuming a parked ordinary command", async () => {
    const guest = makeGuest(true);
    const said = guest.submitSaying(saying());
    expect(guest.pendingSayings.size).toBe(1);

    // Stay Quiet parks an ordinary submission behind the saying.
    const ordinaryResolve = vi.fn();
    const ordinaryReject = vi.fn();
    const ordinary = guest.parkPendingSubmission(ordinaryResolve, ordinaryReject);

    guest.settleSaying({
      type: "saying_result",
      payment: 7,
      seq: 1,
      accepted: true,
    });

    await expect(said).resolves.toEqual(EMPTY);
    expect(ordinaryResolve).not.toHaveBeenCalled();
    expect(ordinaryReject).not.toHaveBeenCalled();

    guest.settlePendingSubmission({ kind: "resolve", result: EMPTY }, ordinary.commandId);
    expect(ordinaryResolve).toHaveBeenCalledWith(EMPTY);
  });

  it("does not settle a parked Stay Quiet submission when a saying's state_update or state_withheld arrives, and only settles it on its own result", async () => {
    const conn = new FakeDataConnection();
    const guest = await authenticatedGuest(conn);

    const stayQuietAction: GameAction = {
      type: "ChooseUnlessCostBranch",
      data: { choice: { type: "Decline" } },
    };
    const ordinary = guest.submitAction(stayQuietAction, 1);
    let ordinarySettled = false;
    void ordinary.then(
      () => {
        ordinarySettled = true;
      },
      () => {
        ordinarySettled = true;
      },
    );
    // The host echoes the parked command's request id on its own completion.
    const sentAction = (await vi.waitFor(async () => {
      const sent = (await conn.getSentMessages()).find(
        (m) => (m as { type?: string }).type === "action",
      );
      expect(sent).toBeDefined();
      return sent as { requestId?: number };
    }));
    const ordinaryRequestId = sentAction?.requestId;

    // A saying's fresh state_update broadcast without a matching receipt leaves
    // the parked ordinary command waiting and sends no completedRequestId ACK:
    await conn.simulateData({
      type: "state_update",
      saying: true,
      revision: 2,
      state: remoteState("saying-state"),
      events: [{ marker: "saying-applied" } as unknown as GameEvent],
      logEntries: [],
    });
    expect(ordinarySettled).toBe(false);

    // A duplicate/stale saying state_update without a matching receipt (or with
    // a foreign receipt id) upholds the same invariant:
    await conn.simulateData({
      type: "state_update",
      saying: true,
      revision: 2,
      state: remoteState("saying-state"),
      events: [{ marker: "saying-applied" } as unknown as GameEvent],
      logEntries: [],
      completedRequestId: (ordinaryRequestId ?? 0) + 999,
    });
    expect(ordinarySettled).toBe(false);

    // A saying's state_withheld broadcast without a matching receipt arrives:
    await conn.simulateData({
      type: "state_withheld",
      saying: true,
      revision: 3,
    });
    expect(ordinarySettled).toBe(false);

    // None of the unmatched saying publications settled the ordinary command,
    // and the unreceipted saying ACKs carry no completedRequestId:
    const unreceiptedAcks = (await conn.getSentMessages()).filter(
      (m): m is { type: "state_ack"; revision: number; completedRequestId?: number } =>
        typeof m === "object"
        && m !== null
        && (m as { type?: string }).type === "state_ack"
        && ((m as { revision?: number }).revision ?? 0) >= 2,
    );
    expect(unreceiptedAcks.length).toBeGreaterThanOrEqual(3);
    expect(unreceiptedAcks.some((ack) => ack.completedRequestId === ordinaryRequestId)).toBe(false);

    // A saying_result arrives:
    await conn.simulateData({
      type: "saying_result",
      payment: 7,
      seq: 1,
      accepted: true,
    });
    expect(ordinarySettled).toBe(false);

    // Now its own state_update arrives (without saying, echoing its request id):
    await conn.simulateData({
      type: "state_update",
      revision: 4,
      state: remoteState("quiet-state"),
      events: [{ marker: "quiet-applied" } as unknown as GameEvent],
      logEntries: [],
      requestId: ordinaryRequestId,
    });

    await expect(ordinary).resolves.toEqual({
      events: [{ marker: "quiet-applied" }],
      log_entries: [],
    });
    expect(ordinarySettled).toBe(true);
    guest.dispose();
  });

  it("settles a parked ordinary command once as advanced or withheld when its recovery receipt arrives on a saying frame", async () => {
    // 1. Fresh saying state_update carrying a matching completedRequestId settles
    //    the ordinary command once as `advanced`, keeps the saying frame's own
    //    events on `stateChanged`, and echoes completedRequestId on `state_ack`
    //    even if no later unmarked revision arrives.
    const updateConn = new FakeDataConnection();
    const updateGuest = await authenticatedGuest(updateConn);
    try {
      const stateChanges: Array<{ events: unknown[] }> = [];
      updateGuest.onEvent((event) => {
        if (event.type === "stateChanged") stateChanges.push({ events: event.events });
      });
      const prefPromise = updateGuest.submitAction(
        { type: "SetPhaseStops", data: { stops: [] } },
        1,
      );
      const resolved = vi.fn();
      void prefPromise.then(resolved);
      const sentAction = await vi.waitFor(async () => {
        const sent = (await updateConn.getSentMessages()).find(
          (m) => (m as { type?: string }).type === "action",
        );
        expect(sent).toBeDefined();
        return sent as { requestId: number };
      });
      const ordinaryRequestId = sentAction.requestId;

      const sayingEvent = { type: "PhraseSaid", phrase: "Toy Boat" } as unknown as GameEvent;
      await updateConn.simulateData({
        type: "state_update",
        saying: true,
        revision: 3,
        state: remoteState("saying-after-pref"),
        events: [sayingEvent],
        logEntries: [],
        completedRequestId: ordinaryRequestId,
      });
      await expect(prefPromise).resolves.toEqual({
        events: [],
        log_entries: [],
        delivery: "advanced",
      });
      expect(resolved).toHaveBeenCalledTimes(1);
      // Saying frame's events remain on the stateChanged publication.
      expect(stateChanges).toEqual([{ events: [sayingEvent] }]);
      expect(await updateConn.getSentMessages()).toContainEqual({
        type: "state_ack",
        revision: 3,
        completedRequestId: ordinaryRequestId,
      });

      // A redelivered duplicate saying frame with the same receipt does not double-settle
      // or replay events, and still ACKs the receipt.
      await updateConn.simulateData({
        type: "state_update",
        saying: true,
        revision: 3,
        state: remoteState("saying-after-pref"),
        events: [sayingEvent],
        logEntries: [],
        completedRequestId: ordinaryRequestId,
      });
      expect(resolved).toHaveBeenCalledTimes(1);
      expect(stateChanges).toHaveLength(1);

      // A duplicate/equal-revision saying state_update carrying a recovery receipt for
      // a second parked command also settles as `advanced` (never as delivered).
      const secondPref = updateGuest.submitAction(
        { type: "SetPhaseStops", data: { stops: [] } },
        1,
      );
      const secondId = await vi.waitFor(async () => {
        const actions = (await updateConn.getSentMessages()).filter(
          (m) => (m as { type?: string }).type === "action",
        ) as Array<{ requestId: number }>;
        expect(actions.length).toBeGreaterThanOrEqual(2);
        return actions[actions.length - 1].requestId;
      });
      await updateConn.simulateData({
        type: "state_update",
        saying: true,
        revision: 3,
        state: remoteState("saying-after-pref"),
        events: [],
        logEntries: [],
        completedRequestId: secondId,
      });
      await expect(secondPref).resolves.toEqual({
        events: [],
        log_entries: [],
        delivery: "advanced",
      });
      expect(await updateConn.getSentMessages()).toContainEqual({
        type: "state_ack",
        revision: 3,
        completedRequestId: secondId,
      });
    } finally {
      updateGuest.dispose();
    }

    // 2. Saying state_withheld carrying a matching completedRequestId settles the
    //    ordinary command once as `withheld` and echoes completedRequestId on `state_ack`.
    const withheldConn = new FakeDataConnection();
    const withheldGuest = await authenticatedGuest(withheldConn);
    try {
      const prefPromise = withheldGuest.submitAction(
        { type: "SetPhaseStops", data: { stops: [] } },
        1,
      );
      const resolved = vi.fn();
      void prefPromise.then(resolved);
      const sentAction = await vi.waitFor(async () => {
        const sent = (await withheldConn.getSentMessages()).find(
          (m) => (m as { type?: string }).type === "action",
        );
        expect(sent).toBeDefined();
        return sent as { requestId: number };
      });
      const ordinaryRequestId = sentAction.requestId;

      await withheldConn.simulateData({
        type: "state_withheld",
        saying: true,
        revision: 3,
        completedRequestId: ordinaryRequestId,
      });
      await expect(prefPromise).resolves.toEqual({
        events: [],
        log_entries: [],
        delivery: "withheld",
      });
      expect(resolved).toHaveBeenCalledTimes(1);
      expect(await withheldConn.getSentMessages()).toContainEqual({
        type: "state_ack",
        revision: 3,
        completedRequestId: ordinaryRequestId,
      });
    } finally {
      withheldGuest.dispose();
    }
  });

  it("forwards a native rejection through host to guest as a failed saying_result", async () => {
    const sentMessages: unknown[] = [];
    const session = {} as unknown as PeerSession;
    const rejection = new AdapterError(
      AdapterErrorCode.ACTION_REJECTED,
      "Payment already expired",
      false,
    );
    const submitAction = vi.fn(async () => {
      throw rejection;
    });

    const host = Object.create(
      P2PHostAdapter.prototype,
    ) as unknown as HostGuestMessageInternals;
    host.handlePendingTerminalReconnectFrame = () => false;
    host.authenticatedGuestPlayerId = () => 1;
    host.concedingSeats = new Set();
    host.eliminatedSeats = new Set();
    host.gameRunState = "running";
    host.guestSessions = new Map([[1, session]]);
    host.applyBrowserMutation = async (run) => ({ result: await run() });
    host.nativeBridge = { submitAction, takeSettledCommandSettlement: () => ({ kind: "publish", revision: 2 }) };
    host.send = vi.fn((_session: unknown, msg: unknown) => {
      sentMessages.push(msg);
      return Promise.resolve(true);
    });

    await host.handleGuestMessage(
      session,
      {
        type: "action",
        senderPlayerId: 1,
        action: saying(1),
      },
      Date.now(),
    );

    expect(sentMessages).toEqual([
      {
        type: "saying_result",
        payment: 7,
        seq: 1,
        accepted: false,
        message: "Payment already expired",
      },
    ]);
  });

  it("settles a guest saying from a real structured host refusal and preserves the retry", async () => {
    const conn = new FakeDataConnection();
    const guest = await authenticatedGuest(conn);
    const submitSaying = (guest as unknown as {
      submitSaying: (action: SayingAction) => Promise<SubmitResult>;
    }).submitSaying.bind(guest);

    const session = {} as unknown as PeerSession;
    const rejection: ActionRejection = {
      code: "action_not_allowed",
      disposition: "unavailable",
      message: "Payment already expired",
      related_object_ids: [],
    };
    const host = Object.create(
      P2PHostAdapter.prototype,
    ) as unknown as HostGuestMessageInternals;
    host.handlePendingTerminalReconnectFrame = () => false;
    host.authenticatedGuestPlayerId = () => 1;
    host.concedingSeats = new Set();
    host.eliminatedSeats = new Set();
    host.gameRunState = "running";
    host.guestSessions = new Map([[1, session]]);
    host.applyBrowserMutation = async (run) => ({ result: await run() });
    // A REAL host refusal: the engine rejected the payment, so nothing applied.
    host.nativeBridge = {
      submitAction: vi.fn(async () => {
        throw actionRejectionError(rejection);
      }),
      takeSettledCommandSettlement: () => ({ kind: "publish", revision: 2 }),
    };
    host.send = vi.fn(async (_session: unknown, msg: unknown) => {
      await conn.simulateData(msg as P2PMessage);
      return true;
    });

    const first = submitSaying(saying(1));
    const refusedFrame = await vi.waitFor(async () => {
      const sent = (await conn.getSentMessages()).find(
        (m) => (m as { type?: string }).type === "action",
      );
      expect(sent).toBeDefined();
      return sent as P2PMessage;
    });
    await host.handleGuestMessage(session, refusedFrame, Date.now());

    // The structured rejection reaches the guest definitively: the saying is
    // retired (no speculative deadline kept) and classified for the panel.
    await expect(first).rejects.toMatchObject({
      code: AdapterErrorCode.ACTION_REJECTED,
      message: "Payment already expired",
    });
    expect(
      (guest as unknown as { pendingSayings: Map<string, unknown> }).pendingSayings.size,
    ).toBe(0);

    // The guest can retry the same saying on a healthy engine:
    host.nativeBridge = {
      submitAction: vi.fn(async () => ({ result: EMPTY })),
      takeSettledCommandSettlement: () => ({ kind: "publish", revision: 2 }),
    };
    host.publishHostSnapshot = vi.fn(async () => true);
    host.broadcastStateUpdate = vi.fn(async () => {});
    host.runAiLoop = vi.fn(async () => {});
    host.persistAuthoritativeState = vi.fn();

    const second = submitSaying(saying(1));
    const retriedFrame = await vi.waitFor(async () => {
      const sent = (await conn.getSentMessages()).filter(
        (m) => (m as { type?: string }).type === "action",
      );
      expect(sent.length).toBeGreaterThan(1);
      return sent[sent.length - 1] as P2PMessage;
    });
    await host.handleGuestMessage(session, retriedFrame, Date.now());

    await expect(second).resolves.toEqual(EMPTY);
    guest.dispose();
  });

  it("restamps a guest's saying with the host's receipt clock", async () => {
    const sentMessages: unknown[] = [];
    const session = {} as unknown as PeerSession;
    const submitted: Array<{ action: GameAction; player: number }> = [];
    const submitAction = vi.fn(async (action: GameAction, player: number) => {
      submitted.push({ action, player });
      return { result: EMPTY };
    });

    const host = Object.create(
      P2PHostAdapter.prototype,
    ) as unknown as HostGuestMessageInternals;
    host.handlePendingTerminalReconnectFrame = () => false;
    host.authenticatedGuestPlayerId = () => 1;
    host.concedingSeats = new Set();
    host.eliminatedSeats = new Set();
    host.gameRunState = "running";
    host.guestSessions = new Map([[1, session]]);
    host.applyBrowserMutation = async (run) => ({ result: await run() });
    host.nativeBridge = { submitAction, takeSettledCommandSettlement: () => ({ kind: "publish", revision: 2 }) };
    host.send = vi.fn((_session: unknown, msg: unknown) => {
      sentMessages.push(msg);
      return Promise.resolve(true);
    });
    host.publishHostSnapshot = vi.fn(async () => true);
    host.broadcastStateUpdate = vi.fn(async () => {});
    host.runAiLoop = vi.fn(async () => {});
    host.persistAuthoritativeState = vi.fn();

    // The guest claims a stale instant and a sequence of its choosing. The
    // payment identity and sequence are the guest's observation; the instant
    // is the host's evidence and must be replaced at receipt.
    await host.handleGuestMessage(
      session,
      {
        type: "action",
        senderPlayerId: 1,
        action: saying(3),
      },
      1_730_000_000_123,
    );

    expect(submitted).toEqual([
      {
        action: {
          type: "SayPhrase",
          data: {
            payment: 7,
            seq: 3,
            at_ms: 1_730_000_000_123,
            report: "Saying",
          },
        },
        player: 1,
      },
    ]);
    expect(sentMessages).toEqual([
      {
        type: "saying_result",
        payment: 7,
        seq: 3,
        accepted: true,
      },
    ]);
  });

  it("hands every guest subscription the epoch receipt clock, not the monotonic one", async () => {
    // A peer session reports two receipt instants: `performance.now()` for
    // handoff cutoffs and the host's epoch clock, the domain a spoken
    // payment's deadline lives in. Every guest attach path (lobby, draft room,
    // reconnect, terminal handoff) subscribes through one helper, so none can
    // judge a saying against the wrong clock.
    let deliver!: (msg: P2PMessage, receivedAtMonotonic: number, receivedAtMs: number) => unknown;
    const session = {
      onMessage: vi.fn((handler: typeof deliver) => {
        deliver = handler;
        return () => {};
      }),
    } as unknown as PeerSession;
    const handled: Array<{ session: unknown; msg: P2PMessage; receivedAtMs: number }> = [];
    const host = Object.create(P2PHostAdapter.prototype) as unknown as {
      listenToGuest: (session: PeerSession) => void;
      handleGuestMessage: (session: unknown, msg: P2PMessage, receivedAtMs: number) => Promise<void>;
    };
    host.handleGuestMessage = vi.fn(async (s, msg, receivedAtMs) => {
      handled.push({ session: s, msg, receivedAtMs });
    });

    host.listenToGuest(session);
    const msg: P2PMessage = { type: "action", senderPlayerId: 1, action: saying(3) };
    await deliver(msg, 42.5, 1_730_000_000_123);

    expect(handled).toEqual([{ session, msg, receivedAtMs: 1_730_000_000_123 }]);
  });

  it("passes trusted host receipt timestamp through guest interaction submission in browser and native P2P", async () => {
    const session = {} as unknown as PeerSession;
    const submission = {
      interaction_id: "int-1",
      response: { type: "Choose", choice_id: "say-toy-boat" },
    };

    // 1. Native bridge P2P host
    const nativeSubmitted: Array<{ submission: unknown; player: number; atMs?: number }> = [];
    const nativeHost = Object.create(
      P2PHostAdapter.prototype,
    ) as unknown as HostGuestMessageInternals;
    nativeHost.handlePendingTerminalReconnectFrame = () => false;
    nativeHost.authenticatedGuestPlayerId = () => 1;
    nativeHost.concedingSeats = new Set();
    nativeHost.eliminatedSeats = new Set();
    nativeHost.gameRunState = "running";
    nativeHost.guestSessions = new Map([[1, session]]);
    nativeHost.applyBrowserMutation = async (run) => ({ result: await run() });
    nativeHost.nativeBridge = {
      takeSettledCommandSettlement: () => ({ kind: "publish", revision: 2 }),
      submitInteraction: vi.fn(async (sub, player, atMs) => {
        nativeSubmitted.push({ submission: sub, player, atMs });
        return EMPTY;
      }),
    };
    nativeHost.publishHostSnapshot = vi.fn(async () => true);
    nativeHost.broadcastStateUpdate = vi.fn(async () => {});
    nativeHost.runAiLoop = vi.fn(async () => {});
    nativeHost.persistAuthoritativeState = vi.fn();
    nativeHost.send = vi.fn(async () => true);

    await nativeHost.handleGuestMessage(
      session,
      {
        type: "interaction",
        senderPlayerId: 1,
        submission,
      } as unknown as P2PMessage,
      1_730_000_000_456,
    );

    expect(nativeSubmitted).toEqual([
      {
        submission,
        player: 1,
        atMs: 1_730_000_000_456,
      },
    ]);

    // 2. Browser WASM P2P host
    const wasmSubmitted: Array<{ submission: unknown; player: number; atMs?: number }> = [];
    const wasmHost = Object.create(
      P2PHostAdapter.prototype,
    ) as unknown as HostGuestMessageInternals;
    wasmHost.handlePendingTerminalReconnectFrame = () => false;
    wasmHost.authenticatedGuestPlayerId = () => 1;
    wasmHost.concedingSeats = new Set();
    wasmHost.eliminatedSeats = new Set();
    wasmHost.gameRunState = "running";
    wasmHost.guestSessions = new Map([[1, session]]);
    wasmHost.applyBrowserMutation = async (run) => ({ result: await run() });
    wasmHost.wasm = {
      submitInteraction: vi.fn(async (sub, player, atMs) => {
        wasmSubmitted.push({ submission: sub, player, atMs });
        return EMPTY;
      }),
    };
    wasmHost.publishHostSnapshot = vi.fn(async () => true);
    wasmHost.broadcastStateUpdate = vi.fn(async () => {});
    wasmHost.runAiLoop = vi.fn(async () => {});
    wasmHost.persistAuthoritativeState = vi.fn();
    wasmHost.send = vi.fn(async () => true);

    await wasmHost.handleGuestMessage(
      session,
      {
        type: "interaction",
        senderPlayerId: 1,
        submission,
      } as unknown as P2PMessage,
      1_730_000_000_789,
    );

    expect(wasmSubmitted).toEqual([
      {
        submission,
        player: 1,
        atMs: 1_730_000_000_789,
      },
    ]);
  });

  it("schedules expiry after a successful host-seat opaque saying", async () => {
    const submission = {
      interaction_id: "int-1",
      response: { type: "Choose", choice_id: "say-toy-boat" },
    };
    const host = Object.create(
      P2PHostAdapter.prototype,
    ) as unknown as Omit<HostInternals, "applyBrowserMutation"> & {
      applyBrowserMutation: <T>(run: () => Promise<T>) => Promise<{ result: T }>;
      concedingSeats: Set<number>;
      gameRunState: string;
      wasm: { submitInteraction: (sub: unknown, player: number) => Promise<SubmitResult> };
      submitInteraction: (sub: unknown, actor: number) => Promise<SubmitResult>;
    };
    host.disposed = false;
    host.ownsAuthority = () => true;
    host.concedingSeats = new Set();
    host.gameRunState = "running";
    host.applyBrowserMutation = async (run) => ({ result: await run() });
    host.wasm = {
      submitInteraction: vi.fn(async () => EMPTY),
    };
    host.scheduleSayPhraseExpiry = vi.fn();
    host.broadcastStateUpdate = vi.fn(async () => {});
    host.runAiLoop = vi.fn(async () => {});
    host.persistAuthoritativeState = vi.fn();

    await host.submitInteraction(submission, 0);

    expect(host.scheduleSayPhraseExpiry).toHaveBeenCalledTimes(1);
  });

  it("propagates definite no-send for untimed P2P payments and preserves retry", async () => {
    const currentConn = new FakeDataConnection();
    const { peer } = createFakePeer();
    const guest = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      peer as unknown as TransportPeer,
      "host-peer",
      currentConn as unknown as TransportConnection,
    );
    await guest.initialize();
    await currentConn.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      playerToken: "seat-token",
      revision: 1,
      state: remoteState("initial"),
      events: [],
      legalActions: [],
    });

    const guestInternals = guest as unknown as {
      parkPendingSubmission: (
        resolve: (result: SubmitResult) => void,
        reject: (error: Error) => void,
      ) => void;
      attachSession: (conn: TransportConnection) => void;
      attemptReconnect: () => Promise<void>;
      handleHostDisconnect: (session: unknown) => void;
      session: unknown;
    };
    guestInternals.attemptReconnect = vi.fn().mockResolvedValue(undefined);

    const untimedPayment: GameAction = {
      type: "ChooseUnlessCostBranch",
      data: { choice: { type: "Pay", data: { index: 0 } } },
    };

    // 1. Failed transport send rejects with ACTION_NOT_SENT:
    vi.spyOn(currentConn, "send").mockImplementation(() => {
      throw new Error("transport send failed");
    });

    await expect(guest.submitAction(untimedPayment, 1)).rejects.toMatchObject({
      code: AdapterErrorCode.ACTION_NOT_SENT,
    });
    vi.restoreAllMocks();

    // 2. Disconnect while parked and unsent also rejects with ACTION_NOT_SENT:
    guestInternals.attemptReconnect = vi.fn().mockResolvedValue(undefined);
    const unsentPromise = new Promise<SubmitResult>((resolve, reject) => {
      guestInternals.parkPendingSubmission(resolve, reject);
    });
    guestInternals.handleHostDisconnect(guestInternals.session);
    await expect(unsentPromise).rejects.toMatchObject({
      code: AdapterErrorCode.ACTION_NOT_SENT,
    });

    // 2b. A frame still queued in the session's FIFO when it is lost may yet
    // reach the host, so it is in doubt rather than retryable as unsent:
    const reattach = async () => {
      const conn = new FakeDataConnection();
      guestInternals.attachSession(conn as unknown as TransportConnection);
      await conn.simulateData({
        type: "reconnect_ack",
        wireProtocolVersion: WIRE_PROTOCOL_VERSION,
        assignedPlayerId: 1,
        revision: 1,
        state: remoteState("reattached"),
        events: [],
        playerNames: { 0: "Host", 1: "Guest" },
        legalActions: [],
      });
      return conn;
    };
    await reattach();
    const queued = guest.submitAction(untimedPayment, 1);
    guestInternals.handleHostDisconnect(guestInternals.session);
    await expect(queued).rejects.toMatchObject({ code: "ACTION_OUTCOME_UNKNOWN" });

    // 2c. A frame the transport accepted is in doubt too:
    const sentConn = await reattach();
    const sentAction = guest.submitAction(untimedPayment, 1);
    await vi.waitFor(async () =>
      expect((await sentConn.getSentMessages()).some(
        (m) => (m as { type?: string }).type === "action",
      )).toBe(true));
    guestInternals.handleHostDisconnect(guestInternals.session);
    await expect(sentAction).rejects.toMatchObject({ code: "ACTION_OUTCOME_UNKNOWN" });

    // 2d. A queued saying is in doubt for the same reason:
    await reattach();
    const queuedSaying = guest.submitAction(saying(1), 1);
    guestInternals.handleHostDisconnect(guestInternals.session);
    await expect(queuedSaying).rejects.toMatchObject({ code: "P2P_ERROR" });

    // 2e. A queued frame whose session closes before it is encoded never left:
    const closingConn = await reattach();
    const neverLeft = guest.submitAction(untimedPayment, 1);
    closingConn.open = false;
    guestInternals.handleHostDisconnect(guestInternals.session);
    await expect(neverLeft).rejects.toMatchObject({
      code: AdapterErrorCode.ACTION_NOT_SENT,
    });

    // 3. Reattach session with an open connection and acknowledge reconnect.
    const reconnectedConn = new FakeDataConnection();
    guestInternals.attachSession(reconnectedConn as unknown as TransportConnection);

    await reconnectedConn.simulateData({
      type: "reconnect_ack",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      revision: 2,
      state: remoteState("reconnected"),
      events: [],
      playerNames: { 0: "Host", 1: "Guest" },
      legalActions: [],
    });

    // Retry untimed payment through the restored session:
    const retried = guest.submitAction(untimedPayment, 1);

    // Host receives the action and broadcasts state update, echoing the
    // retried command's request id on its completion:
    const retriedRequestId = await vi.waitFor(async () => {
      const sent = (await reconnectedConn.getSentMessages()).filter(
        (m) => (m as { type?: string }).type === "action",
      );
      expect(sent.length).toBeGreaterThan(0);
      return (sent[sent.length - 1] as { requestId?: number }).requestId;
    });
    await reconnectedConn.simulateData({
      type: "state_update",
      revision: 3,
      state: remoteState("paid"),
      events: [{ marker: "paid" } as unknown as GameEvent],
      logEntries: [],
      requestId: retriedRequestId,
    });

    await expect(retried).resolves.toEqual({
      events: [{ marker: "paid" }],
      log_entries: [],
    });

    guest.dispose();
  });

  it("schedules expiry and marks saying revisions on the host submitAction path without settling an unrelated pending guest submission", async () => {
    const conn = new FakeDataConnection();
    const guest = await authenticatedGuest(conn);

    const host = Object.create(P2PHostAdapter.prototype) as unknown as HostInternals & {
      authoritativeRevision: number;
      sayingRevisions: Set<number>;
      guestSessions: Map<number, unknown>;
      disconnectedSeats: Map<number, unknown>;
      concedingSeats: Set<number>;
      gameRunState: string;
      submitAction: (action: GameAction, actor: number) => Promise<SubmitResult>;
      broadcastStateUpdate: (transition: unknown, terminalReason?: string, saying?: boolean) => Promise<void>;
      send: (session: unknown, msg: unknown) => Promise<boolean>;
      projectTransitionForViewer: (pid: number) => Promise<{ snapshot: { state: GameState }; events: GameEvent[]; fresh: boolean }>;
      scheduleSayPhraseExpiry: () => void;
      runAiLoop: () => Promise<void>;
      persistAuthoritativeState: () => void;
      terminalResult: null;
      pendingBrowserTerminalTransition: null;
      browserMutationGeneration: number;
      browserPublishedViews: Map<number, unknown>;
      settlementIngress: Map<number, unknown>;
      settlementEchoes: Map<number, unknown>;
      commitTerminalIfComplete: (snapshot: unknown, revision: number, reason?: string) => Promise<void>;
      wasm: {
        submitAction: (action: GameAction, actor: number) => Promise<{ result: SubmitResult; events: GameEvent[]; generation: number }>;
        getSnapshot: () => Promise<unknown>;
      };
    };
    host.disposed = false;
    host.ownsAuthority = () => true;
    host.concedingSeats = new Set();
    host.disconnectedSeats = new Map();
    host.listeners = new Set();
    host.gameRunState = "running";
    host.authoritativeRevision = 1;
    host.sayingRevisions = new Set();
    host.guestSessions = new Map([[1, guest]]);
    host.terminalResult = null;
    host.pendingBrowserTerminalTransition = null;
    host.browserMutationGeneration = 0;
    host.browserPublishedViews = new Map();
    host.settlementIngress = new Map();
    host.settlementEchoes = new Map();
    host.commitTerminalIfComplete = vi.fn(async () => {});
    host.scheduleSayPhraseExpiry = vi.fn();
    host.runAiLoop = vi.fn(async () => {});
    host.persistAuthoritativeState = vi.fn();
    host.applyBrowserMutation = (run) => run();
    host.wasm = {
      submitAction: vi.fn(async () => ({
        result: EMPTY,
        events: [],
        generation: 1,
      })),
      getSnapshot: vi.fn(async () => ({ snapshot: { state: remoteState("saying-state") } })),
    };

    const sentWireMessages: unknown[] = [];
    host.send = vi.fn(async (_session, msg) => {
      sentWireMessages.push(msg);
      await conn.simulateData(msg as P2PMessage);
      return true;
    });
    host.projectTransitionForViewer = vi.fn(async () => ({
      snapshot: { state: remoteState("saying-state") },
      events: [{ marker: "host-said" } as unknown as GameEvent],
      fresh: true,
    }));
    host.broadcastStateUpdate = P2PHostAdapter.prototype[
      "broadcastStateUpdate"
    ] as unknown as HostInternals["broadcastStateUpdate"];
    (host as unknown as { broadcastStateUpdateInner: unknown }).broadcastStateUpdateInner =
      P2PHostAdapter.prototype["broadcastStateUpdateInner"];
    (host as unknown as { enqueueDelivery: (fn: () => Promise<void>) => Promise<void> }).enqueueDelivery =
      (fn) => fn();

    // Guest has an unrelated submission pending:
    const guestAction: GameAction = {
      type: "ChooseUnlessCostBranch",
      data: { choice: { type: "Decline" } },
    };
    const ordinary = guest.submitAction(guestAction, 1);
    let ordinarySettled = false;
    void ordinary.then(
      () => {
        ordinarySettled = true;
      },
      () => {
        ordinarySettled = true;
      },
    );

    // Host submits host saying directly via host-seat submitAction:
    const hostResult = await host.submitAction(saying(1), 0);
    expect(hostResult).toEqual(EMPTY);

    // 1. scheduleSayPhraseExpiry was called on the host path (authority timer scheduled even with no UI panel/fallback):
    expect(host.scheduleSayPhraseExpiry).toHaveBeenCalledTimes(1);

    // 2. Host marked revision as saying:
    expect(host.sayingRevisions.has(2)).toBe(true);

    // 3. Guest received wire state_update with saying: true:
    expect(sentWireMessages).toContainEqual(
      expect.objectContaining({
        type: "state_update",
        revision: 2,
        saying: true,
      }),
    );

    // 4. Guest's unrelated submission is NOT settled:
    expect(ordinarySettled).toBe(false);

    guest.dispose();
  });

  it("prevents an older expiry callback from clearing a newer payment's timer or state", async () => {
    vi.useFakeTimers();
    try {
      const host = Object.create(P2PHostAdapter.prototype) as unknown as HostInternals & {
        sayExpiryGeneration: number;
        sayExpiryTimerGeneration: number;
        sayExpiryPayment: number | null;
        sayExpiryDeadline: number | null;
        sayExpiryTimer: ReturnType<typeof setTimeout> | null;
        clearSayExpiryTimer: () => void;
        disarmSayPhraseExpiry: (ownerGen?: number) => void;
        expireSayPhrase: (id: number, timerGen: number) => Promise<void>;
        refreshSayPhraseExpiry: (gen: number) => Promise<void>;
      };
      host.disposed = false;
      host.ownsAuthority = () => true;
      host.gameRunState = "running";
      host.sayExpiryGeneration = 1;
      host.sayExpiryTimerGeneration = 1;
      host.sayExpiryPayment = 7;
      host.sayExpiryDeadline = Date.now() - 1;
      host.sayExpiryTimer = setTimeout(() => {}, 1000);
      host.clearSayExpiryTimer = P2PHostAdapter.prototype["clearSayExpiryTimer"];
      host.disarmSayPhraseExpiry = P2PHostAdapter.prototype["disarmSayPhraseExpiry"];
      host.expireSayPhrase = P2PHostAdapter.prototype["expireSayPhrase"];
      host.applyBrowserMutation = (run) => run();

      let resolveRead: (value: SayPhraseExpiryTarget | null) => void;
      const readPromise = new Promise<SayPhraseExpiryTarget | null>((resolve) => {
        resolveRead = resolve;
      });
      const lapse = vi.fn(() => readPromise);
      host.nativeBridge = { sayPhraseExpiry: lapse };

      // Call expireSayPhrase with generation 1 (Payment 7):
      const expiryPromise = host.expireSayPhrase(7, 1);

      // While paused reading state, a rekeyed payment (Payment 8) arms a newer timer with generation 2:
      host.sayExpiryTimerGeneration = 2;
      host.sayExpiryPayment = 8;
      host.sayExpiryDeadline = Date.now() + 1000;
      const newerTimer = setTimeout(() => {}, 1000);
      host.sayExpiryTimer = newerTimer;

      // Now resolve the old authority read with the newer payment live:
      resolveRead!({ payer: 0, submitter: 0, payment: 8, deadline_ms: Date.now() + 1000 });

      await expiryPromise;
      // The superseded owner never asked the authority to lapse anything.
      expect(lapse.mock.calls).toEqual([[]]);

      // The older callback saw payment.id (8) !== paymentId (7).
      // Because timerGen (1) !== sayExpiryTimerGeneration (2), it MUST NOT disarm or clear the new timer:
      expect(host.sayExpiryPayment).toBe(8);
      expect(host.sayExpiryTimer).toBe(newerTimer);
      expect(host.sayExpiryTimerGeneration).toBe(2);
      clearTimeout(newerTimer);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps detached expiry AI revisions (both delivered and withheld) out of the guest reply lane with a parked guest action", async () => {
    const conn = new FakeDataConnection();
    const guest = await authenticatedGuest(conn);

    const sentWireMessages: unknown[] = [];
    const session = {} as unknown as PeerSession;

    const host = Object.create(P2PHostAdapter.prototype) as unknown as HostInternals & {
      authoritativeRevision: number;
      sayingRevisions: Set<number>;
      guestSessions: Map<number, unknown>;
      disconnectedSeats: Map<number, unknown>;
      concedingSeats: Set<number>;
      playerNamesForSeats: () => Record<number, string>;
      playerTokens: Map<number, string>;
      nativeInitialSetupPending: boolean;
      nativeWithheldSeats: Map<number, unknown>;
      recordNativeSeatOutcome: () => void;
      scheduleSayPhraseExpiry: () => void;
      handleNativeRevision: (
        revision: number,
        reports: Map<number, unknown>,
        sayingOrReason?: boolean | string,
        terminalReason?: string,
      ) => Promise<void>;
      send: (session: unknown, msg: unknown) => Promise<boolean>;
      settlementEchoes: Map<number, unknown>;
      settlementIngress: Map<number, unknown>;
      emit: () => void;
    };
    host.disposed = false;
    host.ownsAuthority = () => true;
    host.authoritativeRevision = 1;
    host.sayingRevisions = new Set();
    host.guestSessions = new Map([[1, session]]);
    host.disconnectedSeats = new Map();
    host.concedingSeats = new Set();
    host.nativeInitialSetupPending = false;
    host.nativeWithheldSeats = new Map();
    host.settlementEchoes = new Map();
    host.settlementIngress = new Map();
    host.playerNamesForSeats = () => ({ 0: "Host", 1: "Guest" });
    host.playerTokens = new Map([[1, "guest-token"]]);
    host.recordNativeSeatOutcome = vi.fn();
    host.scheduleSayPhraseExpiry = vi.fn();
    host.emit = vi.fn();
    host.handleNativeRevision = P2PHostAdapter.prototype["handleNativeRevision"] as unknown as typeof host.handleNativeRevision;

    class FakeSeatClient {
      listener: ((event: Record<string, unknown>) => void) | null = null;
      readonly dispose = vi.fn();
      readonly sayPhraseExpiry = vi.fn<() => Promise<SayPhraseExpiryTarget | null>>(async () => null);
      readonly submitAction = vi.fn<() => Promise<SubmitResult>>(async () => ({ events: [], log_entries: [] }));
      readonly exportPersistenceState = vi.fn(async () => { throw new Error("not used"); });
      constructor(readonly playerId: number, readonly state: GameState) {}
      onEvent(listener: (event: Record<string, unknown>) => void): () => void {
        this.listener = listener;
        return () => {};
      }
      async initializePregame() {
        return {
          gameCode: "TOYBOAT",
          playerId: this.playerId,
          playerToken: `token-${this.playerId}`,
          fullKey: { game_code: "TOYBOAT", generation: 1 },
        };
      }
      async getState(): Promise<GameState> {
        return this.state;
      }
      emit(event: Record<string, unknown>): void {
        this.listener?.(event);
      }
    }

    const hostSeat = new FakeSeatClient(0, remoteState("host-state"));
    const guestSeat = new FakeSeatClient(1, remoteState("guest-state"));
    const bridge = new NativeP2PBridge(
      { player: { main_deck: [], sideboard: [] } } as never,
      "Host",
      2,
      undefined,
      undefined,
      { expectedServerVersion: "test" } as never,
      (revision, reports, saying) => host.handleNativeRevision(revision, reports, saying),
      async () => {},
      async () => {},
      async () => {},
      () => undefined,
      () => {},
    );
    const bridgeInternals = bridge as unknown as { attachClient: (client: unknown) => Promise<unknown> };
    await bridgeInternals.attachClient(hostSeat);
    await bridgeInternals.attachClient(guestSeat);

    // Guest has a parked ordinary submission that arrived after ingress drain:
    const guestAction: GameAction = {
      type: "ChooseUnlessCostBranch",
      data: { choice: { type: "Decline" } },
    };
    const ordinary = guest.submitAction(guestAction, 1);
    let ordinarySettled = false;
    void ordinary.then(
      () => {
        ordinarySettled = true;
      },
      () => {
        ordinarySettled = true;
      },
    );

    // Wire up host.send to deliver to guest via fake connection
    host.send = vi.fn(async (_session, msg) => {
      sentWireMessages.push(msg as P2PMessage);
      await conn.simulateData(msg as P2PMessage);
      return true;
    });

    // 1. Detached expiry first publication (lapse) driven through the real publication boundary.
    // These seat events stand for what the real `WebSocketAdapter` emits for the
    // sidecar's marked frames; that the adapter produces them from the raw
    // publication is covered in ws-adapter.test.ts ("hands a native bridge the
    // sidecar's saying marker from a detached publication").
    hostSeat.emit({
      type: "stateChanged",
      saying: true,
      serverRevision: 2,
      snapshot: { state: remoteState("host-state"), legalResult: { actions: [] } },
      events: [],
      logEntries: [],
    });
    guestSeat.emit({
      type: "stateChanged",
      saying: true,
      serverRevision: 2,
      snapshot: { state: remoteState("lapse-applied"), legalResult: { actions: [] } },
      events: [{ marker: "lapse-events" } as unknown as GameEvent],
      logEntries: [],
    });

    await vi.waitFor(() =>
      expect(sentWireMessages).toContainEqual(
        expect.objectContaining({
          type: "state_update",
          revision: 2,
          saying: true,
        }),
      ),
    );

    // 2. Detached expiry follow-up AI publication (e.g. Blood Artist trigger target) withheld for guest:
    hostSeat.emit({
      type: "stateDelivery",
      saying: true,
      withheld: { revision: 3, reason: "ai" },
    });
    guestSeat.emit({
      type: "stateDelivery",
      saying: true,
      withheld: { revision: 3, reason: "ai" },
    });

    await vi.waitFor(() =>
      expect(sentWireMessages).toContainEqual(
        expect.objectContaining({
          type: "state_withheld",
          revision: 3,
          saying: true,
        }),
      ),
    );

    // Crucially: guest's ordinary parked submission was NOT settled by either frame!
    expect(ordinarySettled).toBe(false);

    // When guest's own ordinary completion arrives without saying, it settles.
    // The host claimed the guest command's settlement echo when its own action
    // handling settled the command, so revision 4's publication carries the
    // echoed request id; the earlier saying publications (revisions 2 and 3)
    // precede the echo and stay id-less.
    const guestCommandId = await vi.waitFor(async () => {
      const sent = (await conn.getSentMessages()).find(
        (m) => (m as { type?: string }).type === "action",
      );
      expect(sent).toBeDefined();
      return (sent as { requestId?: number }).requestId;
    });
    host.settlementEchoes.set(1, { pid: 1, requestId: guestCommandId, session, revision: 4 });
    hostSeat.emit({
      type: "stateChanged",
      saying: false,
      serverRevision: 4,
      snapshot: { state: remoteState("host-state"), legalResult: { actions: [] } },
      events: [],
      logEntries: [],
    });
    guestSeat.emit({
      type: "stateChanged",
      saying: false,
      serverRevision: 4,
      snapshot: { state: remoteState("ordinary-completed"), legalResult: { actions: [] } },
      events: [{ marker: "ordinary-done" } as unknown as GameEvent],
      logEntries: [],
    });

    await vi.waitFor(() => expect(ordinarySettled).toBe(true));
    await expect(ordinary).resolves.toEqual({
      events: [{ marker: "ordinary-done" }],
      log_entries: [],
    });

    bridge.dispose();
    guest.dispose();
  });

  it("carries saying classification through AI follow-ups for ordinary host and guest submissions", async () => {
    const conn = new FakeDataConnection();
    const guest = await authenticatedGuest(conn);
    const guestSession = {
      send: vi.fn(async () => true),
      drain: vi.fn(async () => {}),
      latencyMs: 10,
    } as unknown as PeerSession;

    // Guest has an unrelated parked submission:
    const guestParkedAction: GameAction = {
      type: "ChooseUnlessCostBranch",
      data: { choice: { type: "Decline" } },
    };
    const ordinary = guest.submitAction(guestParkedAction, 1);
    let ordinarySettled = false;
    void ordinary.then(
      () => { ordinarySettled = true; },
      () => { ordinarySettled = true; },
    );

    // Test Host submission of a saying with AI follow-up:
    const hostBroadcasts: Array<{ saying?: boolean }> = [];
    const host = Object.create(P2PHostAdapter.prototype) as unknown as {
      disposed: boolean;
      ownsAuthority: () => boolean;
      concedingSeats: Set<number>;
      gameRunState: string;
      wasm: {
        submitAction: (action: GameAction, actor: number) => Promise<{ events: GameEvent[]; log_entries: string[] }>;
        getState: () => Promise<GameState>;
        getAiActor: (seats: readonly number[]) => Promise<number | null>;
        getAiActionProposal: (difficulty: unknown, actor: number) => Promise<{ proposal: unknown } | null>;
        submitAiActionProposal: (p: unknown) => Promise<{ status: string; result: { events: GameEvent[]; log_entries: string[] } }>;
      };
      applyBrowserMutation: <T>(fn: () => Promise<T>) => Promise<{ result: T }>;
      stampBrowserMutation: <T>(result: T) => { result: T };
      scheduleSayPhraseExpiry: () => void;
      broadcastStateUpdate: (transition: unknown, terminalReason?: string, saying?: boolean) => Promise<void>;
      runAiLoop: (saying?: boolean) => Promise<void>;
      persistAuthoritativeState: () => void;
      submitAction: (action: GameAction, actor: number) => Promise<SubmitResult>;
      publishHostSnapshot: (result: SubmitResult) => Promise<boolean>;
      gameStarted: boolean;
      pregameSeatState: { seats: { type: string; data: { difficulty: string } }[] };
    };
    host.disposed = false;
    host.ownsAuthority = () => true;
    host.concedingSeats = new Set();
    host.gameRunState = "running";
    host.gameStarted = true;
    host.pregameSeatState = {
      seats: [
        { type: "HostHuman", data: { difficulty: "Medium" } },
        { type: "JoinedHuman", data: { difficulty: "Medium" } },
        { type: "Ai", data: { difficulty: "Medium" } },
      ],
    };
    host.scheduleSayPhraseExpiry = vi.fn();
    host.persistAuthoritativeState = vi.fn();
    host.publishHostSnapshot = vi.fn(async () => true);
    host.applyBrowserMutation = async (fn) => ({ result: await fn() });
    host.stampBrowserMutation = (r) => ({ result: r });
    host.broadcastStateUpdate = vi.fn(async (_transition, _terminalReason, saying) => {
      hostBroadcasts.push({ saying });
      // deliver to guest connection:
      await conn.simulateData({
        type: "state_update",
        revision: hostBroadcasts.length + 1,
        saying,
        state: remoteState("ai-state"),
        events: [],
        logEntries: [],
        ...EMPTY_LEGAL_ACTIONS,
      } as unknown as P2PMessage);
    });

    let aiRuns = 0;
    host.wasm = {
      submitAction: vi.fn(async () => ({ events: [], log_entries: [] })),
      getState: vi.fn(async () => {
        aiRuns += 1;
        if (aiRuns === 1) {
          // AI seat 2 is acting (e.g. Blood Artist trigger):
          return {
            ...remoteState("ai-turn"),
            waiting_for: { type: "TargetSelection", data: { player: 2 } },
            priority_player: 2,
          } as unknown as GameState;
        }
        return remoteState("done");
      }),
      getAiActor: vi.fn(async () => (aiRuns === 1 ? 2 : null)),
      getAiActionProposal: vi.fn(async () => ({ proposal: "target-opponent" })),
      submitAiActionProposal: vi.fn(async () => ({ status: "ok", result: { events: [], log_entries: [] } })),
    };

    // Host submits SayPhrase:
    const sayingAction: GameAction = {
      type: "SayPhrase",
      data: { payment: 7, seq: 1, at_ms: 100, report: "Saying" },
    };
    await host.submitAction(sayingAction, 0);

    // Both the initial saying broadcast and the AI follow-up broadcast carried saying: true!
    expect(hostBroadcasts.length).toBe(2);
    expect(hostBroadcasts[0].saying).toBe(true);
    expect(hostBroadcasts[1].saying).toBe(true);
    // Crucially: guest's ordinary parked submission was NOT settled by the AI follow-up!
    expect(ordinarySettled).toBe(false);

    // Now test guest submission of a saying with AI follow-up:
    hostBroadcasts.length = 0;
    aiRuns = 0;
    const hostWithGuest = host as unknown as {
      handlePendingTerminalReconnectFrame: () => boolean;
      authenticatedGuestPlayerId: () => number;
      guestPlayerIdForSession: () => number;
      guestSessions: Map<number, unknown>;
      concedingSeats: Set<number>;
      eliminatedSeats: Set<number>;
      sendSayingFailure: () => void;
      send: (s: unknown, m: unknown) => Promise<boolean>;
    };
    hostWithGuest.handlePendingTerminalReconnectFrame = () => false;
    hostWithGuest.authenticatedGuestPlayerId = () => 1;
    hostWithGuest.guestPlayerIdForSession = () => 1;
    hostWithGuest.guestSessions = new Map([[1, guestSession]]);
    hostWithGuest.concedingSeats = new Set();
    hostWithGuest.eliminatedSeats = new Set();
    hostWithGuest.sendSayingFailure = vi.fn();
    hostWithGuest.send = vi.fn(async () => true);
    await P2PHostAdapter.prototype["handleGuestMessage"].call(
      hostWithGuest,
      guestSession,
      {
        type: "action",
        action: sayingAction,
        senderPlayerId: 1,
      },
      100,
    );

    expect(hostBroadcasts.length).toBe(2);
    expect(hostBroadcasts[0].saying).toBe(true);
    expect(hostBroadcasts[1].saying).toBe(true);
    expect(ordinarySettled).toBe(false);

    // Now deliver ordinary reply without saying — echoing the parked command's
    // request id, it settles:
    const ordinaryRequestId = await vi.waitFor(async () => {
      const sent = (await conn.getSentMessages()).find(
        (m) => (m as { type?: string }).type === "action",
      );
      expect(sent).toBeDefined();
      return (sent as { requestId?: number }).requestId;
    });
    await conn.simulateData({
      type: "state_update",
      revision: 10,
      state: remoteState("guest-action-settled"),
      events: [{ marker: "guest-resolved" } as unknown as GameEvent],
      logEntries: [],
      requestId: ordinaryRequestId,
      ...EMPTY_LEGAL_ACTIONS,
    } as unknown as P2PMessage);

    await vi.waitFor(() => expect(ordinarySettled).toBe(true));
    guest.dispose();
  });

  it("correlates opaque saying in Browser P2P mode while another guest's preference command is parked", async () => {
    const conn1 = new FakeDataConnection();
    const conn2 = new FakeDataConnection();
    const guest1 = await authenticatedGuest(conn1, 1);
    const guest2 = await authenticatedGuest(conn2, 2);

    const guest1StateChanges: Array<{ events: unknown[] }> = [];
    guest1.onEvent((event) => {
      if (event.type === "stateChanged") guest1StateChanges.push({ events: event.events });
    });

    const session1 = {
      send: vi.fn(async (msg) => {
        await conn1.simulateData(msg as P2PMessage);
        return true;
      }),
      drain: vi.fn(async () => {}),
      latencyMs: 10,
    } as unknown as PeerSession;

    const session2 = {
      send: vi.fn(async (msg) => {
        await conn2.simulateData(msg as P2PMessage);
        return true;
      }),
      drain: vi.fn(async () => {}),
      latencyMs: 10,
    } as unknown as PeerSession;

    // Guest 2 has a preference command parked (e.g. SetPhaseStops):
    const setPhaseStopsAction: GameAction = {
      type: "SetPhaseStops",
      data: { stops: [] },
    };
    const guest2Promise = guest2.submitAction(setPhaseStopsAction, 2);
    let guest2Settled = false;
    void guest2Promise.then(
      () => { guest2Settled = true; },
      () => { guest2Settled = true; },
    );

    const hostBroadcasts: Array<{ saying?: boolean; revision: number }> = [];
    let dropNextGuest1Update = false;
    const host = Object.create(P2PHostAdapter.prototype) as unknown as {
      disposed: boolean;
      ownsAuthority: () => boolean;
      concedingSeats: Set<number>;
      eliminatedSeats: Set<number>;
      disconnectedSeats: Set<number>;
      gameRunState: string;
      guestSessions: Map<number, PeerSession>;
      guestAckedRevisions: Map<number, number>;
      browserPublishedViews: Map<number, unknown>;
      deliveryQueue: Promise<void>;
      pendingBrowserTerminalTransition: unknown;
      browserMutationGeneration: number;
      authoritativeRevision: number;
      sayingRevisions: Set<number>;
      wasm: {
        submitInteraction: (submission: unknown, player: number, atMs?: number) => Promise<SubmitResult>;
        getViewerTransitionSnapshot: (viewer: number, events: GameEvent[], logEntries: GameLogEntry[]) => Promise<{
          state: GameState;
          events: GameEvent[];
          logEntries: GameLogEntry[];
          actions: GameAction[];
          autoPassRecommended: boolean;
        }>;
        getViewerSnapshot: (viewer: number) => Promise<{
          state: GameState;
          actions: GameAction[];
          autoPassRecommended: boolean;
        }>;
        getSnapshot: () => Promise<{ state: GameState; legalResult: typeof EMPTY_LEGAL_ACTIONS; seq: number }>;
      };
      applyBrowserMutation: <T>(fn: () => Promise<T>) => Promise<{ result: T; generation: number }>;
      publishHostSnapshot: (result: SubmitResult) => Promise<boolean>;
      runAiLoop: (saying?: boolean) => Promise<boolean>;
      persistAuthoritativeState: () => void;
      send: (s: PeerSession, m: P2PMessage) => Promise<boolean>;
      settlementIngress: Map<number, unknown>;
      settlementEchoes: Map<number, unknown>;
      terminalResult: null;
      terminalResultReceipts: Set<number>;
      authenticatedGuestPlayerId: (s: unknown, m: unknown) => number | null;
      handlePendingTerminalReconnectFrame: (s: unknown, m: unknown) => boolean;
    };
    host.disposed = false;
    host.ownsAuthority = () => true;
    host.concedingSeats = new Set();
    host.eliminatedSeats = new Set();
    host.disconnectedSeats = new Set();
    host.gameRunState = "running";
    host.settlementIngress = new Map();
    host.settlementEchoes = new Map();
    host.terminalResult = null;
    host.terminalResultReceipts = new Set();
    host.authoritativeRevision = 1;
    host.sayingRevisions = new Set();
    host.guestAckedRevisions = new Map([[1, 1], [2, 1]]);
    host.browserPublishedViews = new Map();
    host.deliveryQueue = Promise.resolve();
    host.pendingBrowserTerminalTransition = null;
    host.browserMutationGeneration = 0;
    host.guestSessions = new Map([
      [1, session1],
      [2, session2],
    ]);
    host.authenticatedGuestPlayerId = (s, m: unknown) => {
      if (s === session1) return 1;
      if (s === session2) return 2;
      return (m as { senderPlayerId?: number }).senderPlayerId ?? null;
    };
    host.handlePendingTerminalReconnectFrame = () => false;
    host.applyBrowserMutation = async (fn) => ({
      result: await fn(),
      generation: ++host.browserMutationGeneration,
    });
    host.publishHostSnapshot = vi.fn(async () => true);
    host.persistAuthoritativeState = vi.fn();
    host.send = vi.fn(async (s: PeerSession, m: P2PMessage) => {
      if (s === session1 && m.type === "state_update" && m.revision !== undefined) {
        hostBroadcasts.push({ saying: m.saying, revision: m.revision });
      }
      if (s === session1 && dropNextGuest1Update && m.type === "state_update") {
        dropNextGuest1Update = false;
        return false;
      }
      return s.send(m);
    });

    const deliverGuestAcksToHost = async (conn: FakeDataConnection, session: PeerSession) => {
      const acks = (await conn.getSentMessages()).filter(
        (m): m is Extract<P2PMessage, { type: "state_ack" }> =>
          typeof m === "object" && m !== null && (m as { type?: string }).type === "state_ack",
      );
      for (const ack of acks) {
        P2PHostAdapter.prototype["handleGuestStateAck"].call(host, session, ack);
      }
    };

    const saidEvent = { type: "PhraseSaid", phrase: "Toy Boat" } as unknown as GameEvent;
    const ORDINARY_CHOICE = "ordinary-choice" as InteractionId;
    const ordinaryEvent = { marker: "ordinary-choice-made" } as unknown as GameEvent;
    let currentBoardLabel = "initial";
    let parkNextGuest1Projection = false;
    const guest1ProjectionGate: { onParked: (() => void) | null; release: (() => void) | null } = {
      onParked: null,
      release: null,
    };
    let aiShouldAdvance = true;
    host.wasm = {
      submitInteraction: vi.fn(async (sub, _player, _atMs) => {
        if ((sub as InteractionSubmission).interactionId === ORDINARY_CHOICE) {
          currentBoardLabel = `after-ordinary-${host.authoritativeRevision + 1}`;
          return { events: [ordinaryEvent], log_entries: [] };
        }
        currentBoardLabel = `after-saying-${host.authoritativeRevision + 1}`;
        return {
          events: [saidEvent],
          log_entries: [],
          is_saying: true,
        };
      }),
      getViewerTransitionSnapshot: vi.fn(async (viewer, events, logEntries) => {
        if (viewer === 1 && parkNextGuest1Projection) {
          parkNextGuest1Projection = false;
          await new Promise<void>((resolve) => {
            guest1ProjectionGate.release = resolve;
            guest1ProjectionGate.onParked?.();
          });
        }
        return {
          state: remoteState(currentBoardLabel),
          events,
          logEntries,
          ...EMPTY_LEGAL_ACTIONS,
        };
      }),
      getViewerSnapshot: vi.fn(async () => ({
        state: remoteState(currentBoardLabel),
        ...EMPTY_LEGAL_ACTIONS,
      })),
      getSnapshot: vi.fn(async () => ({
        state: remoteState(currentBoardLabel),
        legalResult: EMPTY_LEGAL_ACTIONS,
        seq: host.authoritativeRevision,
      })),
    };
    host.runAiLoop = vi.fn(async (saying) => {
      if (!aiShouldAdvance) return false;
      const nextRev = host.authoritativeRevision + 1;
      currentBoardLabel = `ai-followup-${nextRev}`;
      const generation = ++host.browserMutationGeneration;
      await P2PHostAdapter.prototype["broadcastStateUpdate"].call(
        host,
        {
          result: {
            events: [{ marker: `ai-${nextRev}` } as unknown as GameEvent],
            log_entries: [],
          },
          generation,
        },
        undefined,
        saying,
      );
      return true;
    });

    // 1. Delivered saying interaction: Guest 1 receives its own revision (with
    //    requestId) and settles as delivered (no `delivery: "no-op"`), with
    //    events presented once, then receives the AI follow-up on stateChanged.
    const submission: InteractionSubmission = {
      interactionId: "say-boat-1" as InteractionId,
      response: { type: "choose", data: { choiceId: "say-toy-boat" as InteractionChoiceId } },
    };
    const guest1Promise = guest1.submitInteraction(submission, 1);
    const guest1RequestId = await vi.waitFor(async () => {
      const sent = (await conn1.getSentMessages()).find(
        (m) => (m as { type?: string }).type === "interaction",
      );
      expect(sent).toBeDefined();
      return (sent as { requestId?: number }).requestId;
    });

    await P2PHostAdapter.prototype["handleGuestMessage"].call(
      host,
      session1,
      {
        type: "interaction",
        senderPlayerId: 1,
        submission,
        requestId: guest1RequestId,
      },
      1_730_000_000_100,
    );

    await expect(guest1Promise).resolves.toEqual({ events: [saidEvent], log_entries: [] });
    // Saying revision settled the promise (no duplicate stateChanged); AI follow-up emitted once.
    expect(guest1StateChanges).toEqual([{ events: [{ marker: "ai-3" }] }]);
    await deliverGuestAcksToHost(conn1, session1);
    expect(host.settlementIngress.has(1)).toBe(false);
    expect(host.settlementEchoes.has(1)).toBe(false);

    // Host updates carry saying: true
    expect(hostBroadcasts).toEqual([
      { saying: true, revision: 2 },
      { saying: true, revision: 3 },
    ]);

    // 2. Overtaken saying interaction (first reply misses delivery, later AI
    //    follow-up delivers completedRequestId): settles as `delivery: "advanced"`
    //    and keeps the AI follow-up's events on stateChanged.
    guest1StateChanges.length = 0;
    dropNextGuest1Update = true;
    const secondSubmission: InteractionSubmission = {
      interactionId: "say-boat-2" as InteractionId,
      response: { type: "choose", data: { choiceId: "say-toy-boat" as InteractionChoiceId } },
    };
    const overtakenPromise = guest1.submitInteraction(secondSubmission, 1);
    const secondRequestId = await vi.waitFor(async () => {
      const interactions = (await conn1.getSentMessages()).filter(
        (m) => (m as { type?: string }).type === "interaction",
      ) as Array<{ requestId: number }>;
      expect(interactions.length).toBeGreaterThanOrEqual(2);
      return interactions[interactions.length - 1].requestId;
    });

    await P2PHostAdapter.prototype["handleGuestMessage"].call(
      host,
      session1,
      {
        type: "interaction",
        senderPlayerId: 1,
        submission: secondSubmission,
        requestId: secondRequestId,
      },
      1_730_000_000_200,
    );

    await expect(overtakenPromise).resolves.toEqual({
      events: [],
      log_entries: [],
      delivery: "advanced",
    });
    expect(guest1StateChanges).toEqual([{ events: [{ marker: "ai-5" }] }]);
    await deliverGuestAcksToHost(conn1, session1);
    expect(host.settlementEchoes.has(1)).toBe(false);

    // 2b. Overtaken browser projection (all-human, no AI advance): while Guest 1's
    //     viewer projection is parked, another human mutates preferences
    //     (SetPhaseStops), advancing browserMutationGeneration. The host falls back
    //     to a newer replacement snapshot, drops the saying's sidecars, and attaches
    //     `completedRequestId` (recovery) instead of `requestId` so Guest 1 settles
    //     with `delivery: "advanced"`.
    guest1StateChanges.length = 0;
    aiShouldAdvance = false;
    parkNextGuest1Projection = true;
    let projectionParkedResolve!: () => void;
    const projectionParked = new Promise<void>((resolve) => {
      projectionParkedResolve = resolve;
    });
    guest1ProjectionGate.onParked = projectionParkedResolve;

    const thirdSubmission: InteractionSubmission = {
      interactionId: "say-boat-overtaken-projection" as InteractionId,
      response: { type: "choose", data: { choiceId: "say-toy-boat" as InteractionChoiceId } },
    };
    const overtakenProjectionPromise = guest1.submitInteraction(thirdSubmission, 1);
    const thirdRequestId = await vi.waitFor(async () => {
      const interactions = (await conn1.getSentMessages()).filter(
        (m) => (m as { type?: string }).type === "interaction",
      ) as Array<{ requestId: number }>;
      expect(interactions.length).toBeGreaterThanOrEqual(3);
      return interactions[interactions.length - 1].requestId;
    });

    const sentFramesBeforeOvertake = (session1.send as ReturnType<typeof vi.fn>).mock.calls.length;
    const handlingOvertakenProjection = P2PHostAdapter.prototype["handleGuestMessage"].call(
      host,
      session1,
      {
        type: "interaction",
        senderPlayerId: 1,
        submission: thirdSubmission,
        requestId: thirdRequestId,
      },
      1_730_000_000_250,
    );
    await projectionParked;

    // Another human's SetPhaseStops mutates the engine while Guest 1's projection is parked.
    currentBoardLabel = "after-human-set-phase-stops";
    host.browserMutationGeneration += 1;
    guest1ProjectionGate.release?.();
    await handlingOvertakenProjection;

    const sentForOvertakenProjection = (session1.send as ReturnType<typeof vi.fn>).mock.calls
      .slice(sentFramesBeforeOvertake)
      .map((call) => call[0] as P2PMessage);
    expect(sentForOvertakenProjection).toContainEqual(expect.objectContaining({
      type: "state_update",
      completedRequestId: thirdRequestId,
      events: [],
      state: remoteState("after-human-set-phase-stops"),
    }));
    expect(sentForOvertakenProjection).not.toContainEqual(expect.objectContaining({
      requestId: thirdRequestId,
    }));
    await expect(overtakenProjectionPromise).resolves.toEqual({
      events: [],
      log_entries: [],
      delivery: "advanced",
    });
    expect(await guest1.getState()).toEqual(remoteState("after-human-set-phase-stops"));
    await deliverGuestAcksToHost(conn1, session1);
    expect(host.settlementEchoes.has(1)).toBe(false);

    // 2c. An ordinary interaction overtaken the same way keeps `main`'s contract:
    //     its answer frame carries `requestId` on the replacement snapshot. Only a
    //     saying's receipt is turned into recovery.
    parkNextGuest1Projection = true;
    const ordinaryParked = new Promise<void>((resolve) => {
      guest1ProjectionGate.onParked = resolve;
    });
    const ordinarySubmission: InteractionSubmission = {
      interactionId: ORDINARY_CHOICE,
      response: { type: "choose", data: { choiceId: "ordinary" as InteractionChoiceId } },
    };
    const ordinaryPromise = guest1.submitInteraction(ordinarySubmission, 1);
    const ordinaryRequestId = await vi.waitFor(async () => {
      const interactions = (await conn1.getSentMessages()).filter(
        (m) => (m as { type?: string }).type === "interaction",
      ) as Array<{ requestId: number }>;
      expect(interactions.length).toBeGreaterThanOrEqual(4);
      return interactions[interactions.length - 1].requestId;
    });
    const sentFramesBeforeOrdinary = (session1.send as ReturnType<typeof vi.fn>).mock.calls.length;
    const handlingOrdinary = P2PHostAdapter.prototype["handleGuestMessage"].call(
      host,
      session1,
      {
        type: "interaction",
        senderPlayerId: 1,
        submission: ordinarySubmission,
        requestId: ordinaryRequestId,
      },
      1_730_000_000_275,
    );
    await ordinaryParked;
    currentBoardLabel = "after-second-human-set-phase-stops";
    host.browserMutationGeneration += 1;
    guest1ProjectionGate.release?.();
    await handlingOrdinary;

    const sentForOrdinary = (session1.send as ReturnType<typeof vi.fn>).mock.calls
      .slice(sentFramesBeforeOrdinary)
      .map((call) => call[0] as P2PMessage);
    expect(sentForOrdinary).toContainEqual(expect.objectContaining({
      type: "state_update",
      requestId: ordinaryRequestId,
      state: remoteState("after-second-human-set-phase-stops"),
    }));
    expect(sentForOrdinary).not.toContainEqual(expect.objectContaining({
      completedRequestId: ordinaryRequestId,
    }));
    expect(sentForOrdinary).not.toContainEqual(expect.objectContaining({ saying: true }));
    const ordinaryResult = await ordinaryPromise;
    expect(ordinaryResult.delivery).toBeUndefined();
    await deliverGuestAcksToHost(conn1, session1);
    expect(host.settlementEchoes.has(1)).toBe(false);

    // 3. Genuine `action_noop` remains distinct (`delivery: "no-op"`).
    const noopPromise = guest1.submitInteraction(secondSubmission, 1);
    const noopRequestId = await vi.waitFor(async () => {
      const interactions = (await conn1.getSentMessages()).filter(
        (m) => (m as { type?: string }).type === "interaction",
      ) as Array<{ requestId: number }>;
      expect(interactions.length).toBeGreaterThanOrEqual(5);
      return interactions[interactions.length - 1].requestId;
    });
    await conn1.simulateData({ type: "action_noop", requestId: noopRequestId });
    await expect(noopPromise).resolves.toEqual({
      events: [],
      log_entries: [],
      delivery: "no-op",
    });

    // Guest 2's parked command remains parked through every saying broadcast!
    expect(guest2Settled).toBe(false);

    // Deliver ordinary state update to Guest 2, echoing its parked command's
    // request id so only this frame settles it:
    const guest2RequestId = await vi.waitFor(async () => {
      const sent = (await conn2.getSentMessages()).find(
        (m) => (m as { type?: string }).type === "action",
      );
      expect(sent).toBeDefined();
      return (sent as { requestId?: number }).requestId;
    });
    await conn2.simulateData({
      type: "state_update",
      revision: 10,
      state: remoteState("settled"),
      events: [{ marker: "pref-saved" } as unknown as GameEvent],
      logEntries: [],
      requestId: guest2RequestId,
      ...EMPTY_LEGAL_ACTIONS,
    });
    await expect(guest2Promise).resolves.toEqual({
      events: [{ marker: "pref-saved" }],
      log_entries: [],
    });
    expect(guest2Settled).toBe(true);

    guest1.dispose();
    guest2.dispose();
  });

  it.each(["delivered", "delivered-then-ai", "advanced-ai", "advanced-human"] as const)(
    "binds browser P2P guest direct saying completion to its state publication (%s)",
    async (mode) => {
      const conn = new FakeDataConnection();
      const guest = await authenticatedGuest(conn, 1);
      const conn2 = mode === "advanced-human" ? new FakeDataConnection() : null;
      const guest2 = conn2 ? await authenticatedGuest(conn2, 2) : null;
      try {
        const guestEvents: P2PAdapterEvent[] = [];
        guest.onEvent((event) => guestEvents.push(event));

        let dropFirstStateUpdate = mode === "advanced-ai";
        const sentFrames: P2PMessage[] = [];
        const session = {
          send: vi.fn(async (msg: P2PMessage) => {
            sentFrames.push(msg);
            if (dropFirstStateUpdate && msg.type === "state_update") {
              dropFirstStateUpdate = false;
              return true;
            }
            await conn.simulateData(msg);
            return true;
          }),
          drain: vi.fn(async () => {}),
          latencyMs: 10,
        } as unknown as PeerSession;
        const session2 = conn2
          ? ({
            send: vi.fn(async (msg: P2PMessage) => {
              await conn2.simulateData(msg);
              return true;
            }),
            drain: vi.fn(async () => {}),
            latencyMs: 10,
          } as unknown as PeerSession)
          : null;

        const saidEvent = { type: "PhraseSaid", phrase: "Toy Boat" } as unknown as GameEvent;
        let currentBoardLabel = "initial";
        let parkNextGuest1Projection = mode === "advanced-human";
        const projectionGate: { onParked: (() => void) | null; release: (() => void) | null } = {
          onParked: null,
          release: null,
        };

        const host = Object.create(P2PHostAdapter.prototype) as unknown as {
          disposed: boolean;
          ownsAuthority: () => boolean;
          concedingSeats: Set<number>;
          eliminatedSeats: Set<number>;
          disconnectedSeats: Set<number>;
          gameRunState: string;
          guestSessions: Map<number, PeerSession>;
          guestAckedRevisions: Map<number, number>;
          browserPublishedViews: Map<number, unknown>;
          deliveryQueue: Promise<void>;
          pendingBrowserTerminalTransition: unknown;
          browserMutationGeneration: number;
          authoritativeRevision: number;
          sayingRevisions: Set<number>;
          settlementIngress: Map<number, unknown>;
          settlementEchoes: Map<number, unknown>;
          sayingIngress: Map<number, unknown>;
          sayingEchoes: Map<number, Map<string, unknown>>;
          terminalResult: null;
          terminalResultReceipts: Set<number>;
          wasm: {
            submitAction: (action: GameAction, player: number) => Promise<SubmitResult>;
            getViewerTransitionSnapshot: (viewer: number, events: GameEvent[], logEntries: GameLogEntry[]) => Promise<{
              state: GameState;
              events: GameEvent[];
              logEntries: GameLogEntry[];
              actions: GameAction[];
              autoPassRecommended: boolean;
            }>;
            getViewerSnapshot: (viewer: number) => Promise<{
              state: GameState;
              actions: GameAction[];
              autoPassRecommended: boolean;
            }>;
            getSnapshot: () => Promise<{ state: GameState; legalResult: typeof EMPTY_LEGAL_ACTIONS; seq: number }>;
          };
          applyBrowserAction: (action: GameAction, player: number) => Promise<{ result: SubmitResult; generation: number }>;
          publishHostSnapshot: (result: SubmitResult) => Promise<boolean>;
          runAiLoop: (saying?: boolean) => Promise<boolean>;
          persistAuthoritativeState: () => void;
          send: (s: PeerSession, m: P2PMessage) => Promise<boolean>;
          authenticatedGuestPlayerId: (s: unknown, m: unknown) => number | null;
          handlePendingTerminalReconnectFrame: (s: unknown, m: unknown) => boolean;
        };
        host.disposed = false;
        host.ownsAuthority = () => true;
        host.concedingSeats = new Set();
        host.eliminatedSeats = new Set();
        host.disconnectedSeats = new Set();
        host.gameRunState = "running";
        host.guestSessions = session2 ? new Map([[1, session], [2, session2]]) : new Map([[1, session]]);
        host.guestAckedRevisions = session2 ? new Map([[1, 1], [2, 1]]) : new Map([[1, 1]]);
        host.browserPublishedViews = new Map();
        host.deliveryQueue = Promise.resolve();
        host.pendingBrowserTerminalTransition = null;
        host.browserMutationGeneration = 0;
        host.authoritativeRevision = 1;
        host.sayingRevisions = new Set();
        host.settlementIngress = new Map();
        host.settlementEchoes = new Map();
        host.sayingIngress = new Map();
        host.sayingEchoes = new Map();
        host.terminalResult = null;
        host.terminalResultReceipts = new Set();
        host.authenticatedGuestPlayerId = (s) => (s === session2 ? 2 : 1);
        host.handlePendingTerminalReconnectFrame = () => false;
        host.publishHostSnapshot = vi.fn(async () => true);
        host.persistAuthoritativeState = vi.fn();
        host.send = vi.fn(async (s: PeerSession, m: P2PMessage) => s.send(m));
        host.wasm = {
          submitAction: vi.fn(async (action) => {
            if (action.type === "SetPhaseStops") {
              currentBoardLabel = "after-human-preference";
              return { events: [], log_entries: [] };
            }
            currentBoardLabel = "after-browser-saying";
            return { events: [saidEvent], log_entries: [] };
          }),
          getViewerTransitionSnapshot: vi.fn(async (viewer, events, logEntries) => {
            if (viewer === 1 && parkNextGuest1Projection) {
              parkNextGuest1Projection = false;
              await new Promise<void>((resolve) => {
                projectionGate.release = resolve;
                projectionGate.onParked?.();
              });
            }
            return {
              state: remoteState(currentBoardLabel),
              events,
              logEntries,
              ...EMPTY_LEGAL_ACTIONS,
            };
          }),
          getViewerSnapshot: vi.fn(async () => ({
            state: remoteState(currentBoardLabel),
            ...EMPTY_LEGAL_ACTIONS,
          })),
          getSnapshot: vi.fn(async () => ({
            state: remoteState(currentBoardLabel),
            legalResult: EMPTY_LEGAL_ACTIONS,
            seq: host.authoritativeRevision,
          })),
        };
        host.applyBrowserAction = async (action, player) => ({
          result: await host.wasm.submitAction(action, player),
          generation: ++host.browserMutationGeneration,
        });
        host.runAiLoop = vi.fn(async (saying) => {
          if (mode !== "advanced-ai" && mode !== "delivered-then-ai") return false;
          currentBoardLabel = "after-browser-ai";
          const generation = ++host.browserMutationGeneration;
          await P2PHostAdapter.prototype["broadcastStateUpdate"].call(
            host,
            {
              result: {
                events: [{ marker: "browser-ai" } as unknown as GameEvent],
                log_entries: [],
              },
              generation,
            },
            undefined,
            saying,
          );
          return true;
        });

        const saying: GameAction = {
          type: "SayPhrase",
          data: { payment: 11, seq: 1, at_ms: 100, report: "Saying" },
        };
        let boardAtSettlement: GameState | null = null;
        const submitPromise = guest.submitAction(saying, 1).then(async (result) => {
          boardAtSettlement = await guest.getState();
          return result;
        });
        const sentAction = await vi.waitFor(async () => {
          const sent = (await conn.getSentMessages()).find(
            (m) => (m as { type?: string }).type === "action",
          );
          expect(sent).toBeDefined();
          return sent as Extract<P2PMessage, { type: "action" }>;
        });

        let prefPromise: Promise<SubmitResult> | null = null;
        let handlingPref: Promise<void> | null = null;
        if (mode === "advanced-human" && conn2 && guest2 && session2) {
          let parkedResolve!: () => void;
          const parked = new Promise<void>((resolve) => {
            parkedResolve = resolve;
          });
          projectionGate.onParked = parkedResolve;

          const handlingSaying = P2PHostAdapter.prototype["handleGuestMessage"].call(
            host,
            session,
            sentAction,
            1_730_000_000_300,
          );
          await parked;

          // Another human guest changes phase stops while Guest 1's projection is parked.
          prefPromise = guest2.submitAction({ type: "SetPhaseStops", data: { stops: [] } }, 2);
          const prefFrame = await vi.waitFor(async () => {
            const sent = (await conn2.getSentMessages()).find(
              (m) => (m as { type?: string }).type === "action",
            );
            expect(sent).toBeDefined();
            return sent as Extract<P2PMessage, { type: "action" }>;
          });
          handlingPref = P2PHostAdapter.prototype["handleGuestMessage"].call(
            host,
            session2,
            prefFrame,
            1_730_000_000_350,
          );
          await vi.waitFor(() => expect(host.browserMutationGeneration).toBe(2));

          // Release Guest 1's parked projection so the host sends the later board.
          projectionGate.release?.();
          await handlingSaying;
          await handlingPref;
        } else {
          await P2PHostAdapter.prototype["handleGuestMessage"].call(
            host,
            session,
            sentAction,
            1_730_000_000_300,
          );
        }

        const expectedAdvanced = mode === "advanced-ai" || mode === "advanced-human";
        await expect(submitPromise).resolves.toEqual({
          events: [],
          log_entries: [],
          ...(expectedAdvanced ? { delivery: "advanced" } : {}),
        });
        // No out-of-band `saying_result`: completion rides on the recipient's `state_update`.
        expect(sentFrames.some((frame) => frame.type === "saying_result")).toBe(false);
        expect(sentFrames).toContainEqual(expect.objectContaining({
          type: "state_update",
          completedSayings: [{
            payment: 11,
            seq: 1,
            ...(expectedAdvanced ? { delivery: "advanced" } : {}),
          }],
        }));
        const acks = ((await conn.getSentMessages()) as P2PMessage[]).filter(
          (frame): frame is Extract<P2PMessage, { type: "state_ack" }> => frame.type === "state_ack",
        );
        for (const ack of acks) {
          P2PHostAdapter.prototype["handleGuestStateAck"].call(host, session, ack);
        }
        expect(host.sayingEchoes.has(1)).toBe(false);

        const stateChanges = guestEvents.filter((event) => event.type === "stateChanged");
        if (mode === "advanced-human") {
          expect(boardAtSettlement).toEqual(remoteState("after-human-preference"));
          expect(await guest.getState()).toEqual(remoteState("after-human-preference"));
          expect(stateChanges.map((event) => event.events)).toEqual([[], []]);
          await expect(prefPromise).resolves.toEqual({ events: [], log_entries: [] });
        } else if (mode === "advanced-ai") {
          expect(boardAtSettlement).toEqual(remoteState("after-browser-ai"));
          expect(stateChanges.map((event) => event.events)).toEqual([[{ marker: "browser-ai" }]]);
        } else if (mode === "delivered-then-ai") {
          expect(boardAtSettlement).toEqual(remoteState("after-browser-saying"));
          expect(stateChanges.map((event) => event.events)).toEqual([[saidEvent], [{ marker: "browser-ai" }]]);
        } else {
          expect(boardAtSettlement).toEqual(remoteState("after-browser-saying"));
          expect(stateChanges.map((event) => event.events)).toEqual([[saidEvent]]);
        }
      } finally {
        guest.dispose();
        guest2?.dispose();
      }
    },
  );

  it.each([
    ["projection-failure", "same-transition"],
    ["projection-failure", "later-human-transition"],
    ["failed-send", "same-transition"],
    ["failed-send", "later-human-transition"],
    ["dropped-frame", "same-transition"],
    ["dropped-frame", "later-human-transition"],
  ] as const)(
    "keeps a browser direct saying pending across %s until recovery applies (%s)",
    async (failureMode, recoveryMode) => {
      const conn = new FakeDataConnection();
      const guest = await authenticatedGuest(conn, 1);
      try {
        const preSayingBoard = await guest.getState();
        let failFirstProjection = failureMode === "projection-failure";
        let failFirstSend = failureMode === "failed-send";
        let dropFirstDecode = failureMode === "dropped-frame";

        const sentFrames: P2PMessage[] = [];
        const session = {
          send: vi.fn(async (msg: P2PMessage) => {
            sentFrames.push(msg);
            if (failFirstSend && msg.type === "state_update") {
              failFirstSend = false;
              return false;
            }
            if (dropFirstDecode && msg.type === "state_update") {
              dropFirstDecode = false;
              // Seated guest drops the first board frame during decode; session stays open.
              await conn.simulateData(new Uint8Array([0x00]));
              return true;
            }
            await conn.simulateData(msg);
            return true;
          }),
          drain: vi.fn(async () => {}),
          latencyMs: 10,
        } as unknown as PeerSession;

        const saidEvent = { type: "PhraseSaid", phrase: "Toy Boat" } as unknown as GameEvent;
        let currentBoardLabel = "initial";

        const host = Object.create(P2PHostAdapter.prototype) as unknown as {
          disposed: boolean;
          ownsAuthority: () => boolean;
          concedingSeats: Set<number>;
          eliminatedSeats: Set<number>;
          disconnectedSeats: Set<number>;
          gameRunState: string;
          guestSessions: Map<number, PeerSession>;
          guestAckedRevisions: Map<number, number>;
          browserPublishedViews: Map<number, unknown>;
          browserTerminalHandoffs: Map<number, unknown>;
          nativeDeliveredViews: Map<number, unknown>;
          nativeWithheldSeats: Map<number, unknown>;
          deliveryQueue: Promise<void>;
          pendingBrowserTerminalTransition: unknown;
          browserMutationGeneration: number;
          authoritativeRevision: number;
          sayingRevisions: Set<number>;
          settlementIngress: Map<number, unknown>;
          settlementEchoes: Map<number, unknown>;
          sayingIngress: Map<number, unknown>;
          sayingEchoes: Map<number, Map<string, unknown>>;
          terminalResult: null;
          terminalDisposal: null;
          terminalResultReceipts: Set<number>;
          wasm: {
            submitAction: (action: GameAction, player: number) => Promise<SubmitResult>;
            getViewerTransitionSnapshot: (viewer: number, events: GameEvent[], logEntries: GameLogEntry[]) => Promise<{
              state: GameState;
              events: GameEvent[];
              logEntries: GameLogEntry[];
              actions: GameAction[];
              autoPassRecommended: boolean;
            }>;
            getViewerSnapshot: (viewer: number) => Promise<{
              state: GameState;
              actions: GameAction[];
              autoPassRecommended: boolean;
            }>;
            getSnapshot: () => Promise<{ state: GameState; legalResult: typeof EMPTY_LEGAL_ACTIONS; seq: number }>;
          };
          applyBrowserAction: (action: GameAction, player: number) => Promise<{ result: SubmitResult; generation: number }>;
          publishHostSnapshot: (result: SubmitResult) => Promise<boolean>;
          runAiLoop: (saying?: boolean) => Promise<boolean>;
          persistAuthoritativeState: () => void;
          send: (s: PeerSession, m: P2PMessage) => Promise<boolean>;
          authenticatedGuestPlayerId: (s: unknown, m: unknown) => number | null;
          handlePendingTerminalReconnectFrame: (s: unknown, m: unknown) => boolean;
        };
        host.disposed = false;
        host.ownsAuthority = () => true;
        host.concedingSeats = new Set();
        host.eliminatedSeats = new Set();
        host.disconnectedSeats = new Set();
        host.gameRunState = "running";
        host.guestSessions = new Map([[1, session]]);
        host.guestAckedRevisions = new Map([[1, 1]]);
        host.browserPublishedViews = new Map();
        host.browserTerminalHandoffs = new Map();
        host.nativeDeliveredViews = new Map();
        host.nativeWithheldSeats = new Map();
        host.deliveryQueue = Promise.resolve();
        host.pendingBrowserTerminalTransition = null;
        host.browserMutationGeneration = 0;
        host.authoritativeRevision = 1;
        host.sayingRevisions = new Set();
        host.settlementIngress = new Map();
        host.settlementEchoes = new Map();
        host.sayingIngress = new Map();
        host.sayingEchoes = new Map();
        host.terminalResult = null;
        host.terminalDisposal = null;
        host.terminalResultReceipts = new Set();
        host.authenticatedGuestPlayerId = () => 1;
        host.handlePendingTerminalReconnectFrame = () => false;
        host.publishHostSnapshot = vi.fn(async () => true);
        host.runAiLoop = vi.fn(async () => false);
        host.persistAuthoritativeState = vi.fn();
        host.send = vi.fn(async (s: PeerSession, m: P2PMessage) => s.send(m));
        host.wasm = {
          submitAction: vi.fn(async () => {
            currentBoardLabel = "after-browser-saying";
            return { events: [saidEvent], log_entries: [] };
          }),
          getViewerTransitionSnapshot: vi.fn(async (viewer, events, logEntries) => {
            if (viewer === 1 && failFirstProjection) {
              failFirstProjection = false;
              throw new Error("one-shot viewer projection failure");
            }
            return {
              state: remoteState(currentBoardLabel),
              events,
              logEntries,
              ...EMPTY_LEGAL_ACTIONS,
            };
          }),
          getViewerSnapshot: vi.fn(async () => ({
            state: remoteState(currentBoardLabel),
            ...EMPTY_LEGAL_ACTIONS,
          })),
          getSnapshot: vi.fn(async () => ({
            state: remoteState(currentBoardLabel),
            legalResult: EMPTY_LEGAL_ACTIONS,
            seq: host.authoritativeRevision,
          })),
        };
        host.applyBrowserAction = async (action, player) => ({
          result: await host.wasm.submitAction(action, player),
          generation: ++host.browserMutationGeneration,
        });

        const saying: GameAction = {
          type: "SayPhrase",
          data: { payment: 15, seq: 1, at_ms: 100, report: "Saying" },
        };
        const resolved = vi.fn();
        const rejected = vi.fn();
        let boardAtSettlement: GameState | null = null;
        void guest.submitAction(saying, 1).then(async (result) => {
          boardAtSettlement = await guest.getState();
          resolved(result);
        }, rejected);

        const sentAction = await vi.waitFor(async () => {
          const sent = (await conn.getSentMessages()).find(
            (m) => (m as { type?: string }).type === "action",
          );
          expect(sent).toBeDefined();
          return sent as Extract<P2PMessage, { type: "action" }>;
        });

        await P2PHostAdapter.prototype["handleGuestMessage"].call(
          host,
          session,
          sentAction,
          1_730_000_000_400,
        );

        // Across a one-shot projection failure, failed send, or dropped decode,
        // no `saying_result` settles the payer early against the older board.
        await new Promise((r) => setTimeout(r, 10));
        expect(sentFrames.some((frame) => frame.type === "saying_result")).toBe(false);
        expect(resolved).not.toHaveBeenCalled();
        expect(rejected).not.toHaveBeenCalled();
        expect(await guest.getState()).toEqual(preSayingBoard);
        expect(conn.open).toBe(true);
        expect(P2PHostAdapter.prototype["shouldRedeliver"].call(host, 1)).toBe(true);

        if (recoveryMode === "later-human-transition") {
          // Another human mutation advances the board before recovery lands
          // (even before `authoritativeRevision` bumps, `browserMutationGeneration`
          // distinguishes the later transition!).
          currentBoardLabel = "after-later-human-transition";
          host.browserMutationGeneration += 1;
        }

        // The host's redelivery sweep recovers seat 1 with the current board and
        // attaches the unacked saying completion.
        await P2PHostAdapter.prototype["redeliverGuestState"].call(host, 1);

        const expectedAdvanced = recoveryMode === "later-human-transition";
        await vi.waitFor(() => expect(resolved).toHaveBeenCalledExactlyOnceWith({
          events: [],
          log_entries: [],
          ...(expectedAdvanced ? { delivery: "advanced" } : {}),
        }));
        expect(rejected).not.toHaveBeenCalled();
        expect(boardAtSettlement).toEqual(
          remoteState(expectedAdvanced ? "after-later-human-transition" : "after-browser-saying"),
        );

        // Guest's state_ack retires the saying echo on the host.
        const acks = ((await conn.getSentMessages()) as P2PMessage[]).filter(
          (frame): frame is Extract<P2PMessage, { type: "state_ack" }> =>
            frame.type === "state_ack" && Boolean(frame.ackedSayings?.length),
        );
        expect(acks).toContainEqual(expect.objectContaining({
          type: "state_ack",
          revision: 2,
          ackedSayings: [{ payment: 15, seq: 1 }],
        }));
        for (const ack of acks) {
          P2PHostAdapter.prototype["handleGuestStateAck"].call(host, session, ack);
        }
        expect(host.sayingEchoes.has(1)).toBe(false);
        expect(P2PHostAdapter.prototype["shouldRedeliver"].call(host, 1)).toBe(false);
      } finally {
        guest.dispose();
      }
    },
  );

  it("preserves browserMutationGeneration in dispose() terminal handoffs so recovered sayings stay classified as advanced", async () => {
    const conn = new FakeDataConnection();
    const guest = await authenticatedGuest(conn, 1);
    try {
      const sentFrames: P2PMessage[] = [];
      const session = {
        send: vi.fn(async (msg: P2PMessage) => {
          sentFrames.push(msg);
          await conn.simulateData(msg);
          return true;
        }),
        drain: vi.fn(async () => {}),
        latencyMs: 10,
      } as unknown as PeerSession;

      const host = Object.create(P2PHostAdapter.prototype) as unknown as {
        disposed: boolean;
        nativeBridge: null;
        ownsAuthority: () => boolean;
        disconnectedSeats: Set<number>;
        guestSessions: Map<number, PeerSession>;
        pendingReconnectSessions: Map<number, PeerSession>;
        pendingTerminalReconnectAcks: Map<number, unknown>;
        playerTokens: Map<number, string>;
        guestAckedRevisions: Map<number, number>;
        browserPublishedViews: Map<number, unknown>;
        browserTerminalHandoffs: Map<number, Promise<{ revision: number; snapshot: unknown; generation?: number }>>;
        nativeDeliveredViews: Map<number, unknown>;
        nativeWithheldSeats: Map<number, unknown>;
        sayingRevisions: Set<number>;
        settlementIngress: Map<number, unknown>;
        settlementEchoes: Map<number, unknown>;
        sayingIngress: Map<number, unknown>;
        sayingEchoes: Map<number, Map<string, { pid: number; payment: number; seq: number; session: PeerSession; revision: number; overtaken: boolean; browserGeneration?: number }>>;
        authoritativeRevision: number;
        browserMutationGeneration: number;
        terminalResult: {
          revision: number;
          terminalId: string;
          display: { winner: number | null; reason: string };
        };
        terminalDisposal: { recipients: Set<number>; timer: ReturnType<typeof setTimeout> } | null;
        terminalResultReceipts: Set<number>;
        wasmHostOwner: null;
        engineClaim: symbol;
        listeners: unknown[];
        wasm: {
          getViewerSnapshot: (viewer: number) => Promise<{
            state: GameState;
            actions: GameAction[];
            autoPassRecommended: boolean;
          }>;
          releaseHostSession: () => Promise<void>;
        };
        disarmSayPhraseExpiry: () => void;
        unsubscribeHostConnections: () => void;
        disarmHostPublicationRetry: () => void;
        send: (s: PeerSession, m: P2PMessage) => Promise<boolean>;
        terminalResultForRecipient: () => Promise<unknown>;
        sendTerminalResult: () => Promise<boolean>;
      };
      host.disposed = false;
      host.nativeBridge = null;
      host.ownsAuthority = () => true;
      host.disconnectedSeats = new Set();
      host.guestSessions = new Map([[1, session]]);
      host.pendingReconnectSessions = new Map();
      host.pendingTerminalReconnectAcks = new Map();
      host.playerTokens = new Map([[1, "tok-1"]]);
      host.guestAckedRevisions = new Map([[1, 1]]);
      host.browserPublishedViews = new Map();
      host.browserTerminalHandoffs = new Map();
      host.nativeDeliveredViews = new Map();
      host.nativeWithheldSeats = new Map();
      host.sayingRevisions = new Set([2]);
      host.settlementIngress = new Map();
      host.settlementEchoes = new Map();
      host.sayingIngress = new Map();
      host.sayingEchoes = new Map([[1, new Map([["19:1", {
        pid: 1,
        payment: 19,
        seq: 1,
        session,
        revision: 2,
        overtaken: false,
        browserGeneration: 1,
      }]])]]);
      host.authoritativeRevision = 2;
      // Another mutation bumped generation to 2 before dispose() captured the terminal handoff.
      host.browserMutationGeneration = 2;
      host.terminalResult = {
        revision: 2,
        terminalId: "term-1",
        display: { winner: 0, reason: "Game complete" },
      };
      host.terminalDisposal = null;
      host.terminalResultReceipts = new Set();
      host.wasmHostOwner = null;
      host.engineClaim = Symbol("test-claim");
      host.listeners = [];
      host.disarmSayPhraseExpiry = vi.fn();
      host.unsubscribeHostConnections = vi.fn();
      host.disarmHostPublicationRetry = vi.fn();
      host.send = vi.fn(async (s: PeerSession, m: P2PMessage) => s.send(m));
      host.terminalResultForRecipient = vi.fn(async () => ({}));
      host.sendTerminalResult = vi.fn(async () => false);
      host.wasm = {
        getViewerSnapshot: vi.fn(async () => ({
          state: remoteState("terminal-gen-2"),
          ...EMPTY_LEGAL_ACTIONS,
        })),
        releaseHostSession: vi.fn(async () => {}),
      };

      const sayingPromise = guest.submitAction(
        { type: "SayPhrase", data: { payment: 19, seq: 1, at_ms: 100, report: "Saying" } },
        1,
      );

      P2PHostAdapter.prototype.dispose.call(host);
      try {
        await P2PHostAdapter.prototype["redeliverGuestState"].call(host, 1);
        await expect(sayingPromise).resolves.toEqual({
          events: [],
          log_entries: [],
          delivery: "advanced",
        });
        expect(sentFrames).toContainEqual(expect.objectContaining({
          type: "state_update",
          revision: 2,
          completedSayings: [{ payment: 19, seq: 1, delivery: "advanced" }],
        }));
      } finally {
        const disposal = (host as { terminalDisposal: { timer: ReturnType<typeof setTimeout> } | null }).terminalDisposal;
        if (disposal) clearTimeout(disposal.timer);
      }
    } finally {
      guest.dispose();
    }
  });

  // A saying is classified against every later board; an ordinary command keeps
  // `main`'s AI-only contract, so the saying lane never reclassifies it.
  it.each(["saying", "ordinary"] as const)(
    "classifies a browser host's direct %s overtaken by a human guest mutation",
    async (kind) => {
    const saidEvent = kind === "saying"
      ? { type: "PhraseSaid", phrase: "Toy Boat" } as unknown as GameEvent
      : { marker: "passed" } as unknown as GameEvent;
    let releaseBroadcast!: () => void;
    let onBroadcastEntered!: () => void;
    const broadcastEntered = new Promise<void>((resolve) => {
      onBroadcastEntered = resolve;
    });

    const host = Object.create(P2PHostAdapter.prototype) as unknown as {
      disposed: boolean;
      nativeBridge: null;
      ownsAuthority: () => boolean;
      concedingSeats: Set<number>;
      gameRunState: string;
      browserMutationGeneration: number;
      applyBrowserAction: (action: GameAction, actor: number) => Promise<{ result: SubmitResult; generation: number }>;
      scheduleSayPhraseExpiry: () => void;
      broadcastStateUpdate: () => Promise<void>;
      runAiLoop: () => Promise<boolean>;
      persistAuthoritativeState: () => void;
    };
    host.disposed = false;
    host.nativeBridge = null;
    host.ownsAuthority = () => true;
    host.concedingSeats = new Set();
    host.gameRunState = "running";
    host.browserMutationGeneration = 0;
    host.scheduleSayPhraseExpiry = vi.fn();
    host.runAiLoop = vi.fn(async () => false);
    host.persistAuthoritativeState = vi.fn();
    host.applyBrowserAction = async () => ({
      result: { events: [saidEvent], log_entries: [] },
      generation: ++host.browserMutationGeneration,
    });
    host.broadcastStateUpdate = vi.fn(async () => {
      onBroadcastEntered();
      await new Promise<void>((resolve) => {
        releaseBroadcast = resolve;
      });
    });

    const action: GameAction = kind === "saying"
      ? { type: "SayPhrase", data: { payment: 12, seq: 1, at_ms: 100, report: "Saying" } }
      : { type: "PassPriority" };
    const hostSubmit = P2PHostAdapter.prototype.submitAction.call(host, action, 0);
    await broadcastEntered;
    // A concurrent human guest preference mutation advances the browser engine generation.
    host.browserMutationGeneration += 1;
    releaseBroadcast();

    await expect(hostSubmit).resolves.toEqual({
      events: [saidEvent],
      log_entries: [],
      ...(kind === "saying" ? { delivery: "advanced" } : {}),
    });
    },
  );

  it("correlates opaque saying in Native P2P mode while another guest's preference command is parked", async () => {
    const conn1 = new FakeDataConnection();
    const conn2 = new FakeDataConnection();
    const guest1 = await authenticatedGuest(conn1, 1);
    const guest2 = await authenticatedGuest(conn2, 2);

    const session1 = {
      send: vi.fn(async (msg) => {
        await conn1.simulateData(msg as P2PMessage);
        return true;
      }),
      drain: vi.fn(async () => {}),
      latencyMs: 10,
    } as unknown as PeerSession;

    const session2 = {
      send: vi.fn(async (msg) => {
        await conn2.simulateData(msg as P2PMessage);
        return true;
      }),
      drain: vi.fn(async () => {}),
      latencyMs: 10,
    } as unknown as PeerSession;

    // Guest 2 has a preference command parked:
    const setPhaseStopsAction: GameAction = {
      type: "SetPhaseStops",
      data: { stops: [] },
    };
    const guest2Promise = guest2.submitAction(setPhaseStopsAction, 2);
    let guest2Settled = false;
    void guest2Promise.then(
      () => { guest2Settled = true; },
      () => { guest2Settled = true; },
    );

    const hostBroadcasts: Array<{ saying?: boolean; revision: number; kind: "view" | "withheld" }> = [];
    let dropNextGuest1Update = false;
    const host = Object.create(P2PHostAdapter.prototype) as unknown as {
      disposed: boolean;
      ownsAuthority: () => boolean;
      concedingSeats: Set<number>;
      eliminatedSeats: Set<number>;
      disconnectedSeats: Set<number>;
      gameRunState: string;
      guestSessions: Map<number, PeerSession>;
      guestAckedRevisions: Map<number, number>;
      authoritativeRevision: number;
      sayingRevisions: Set<number>;
      deliveryQueue: Promise<void>;
      nativeDeliveredViews: Map<number, { revision: number; snapshot: { state: GameState; legalResult: typeof EMPTY_LEGAL_ACTIONS; seq: number } }>;
      nativeWithheldSeats: Map<number, { revision: number; reason: string }>;
      sayingIngress: Map<number, unknown>;
      sayingEchoes: Map<number, Map<string, unknown>>;
      nativeBridge: {
        submitInteraction: (submission: unknown, player: number, atMs?: number) => Promise<SubmitResult>;
        takeSettledCommandSettlement: (player: number) => { kind: "publish" | "recovery"; revision: number } | undefined;
        isGuestAttached: (player: number) => boolean;
      };
      applyBrowserMutation: <T>(fn: () => Promise<T>) => Promise<{ result: T }>;
      publishHostSnapshot: (result: SubmitResult) => Promise<boolean>;
      broadcastStateUpdate: (transition: unknown, terminalReason?: string, saying?: boolean, answered?: unknown) => Promise<void>;
      runAiLoop: (saying?: boolean) => Promise<boolean>;
      persistAuthoritativeState: () => void;
      send: (s: PeerSession, m: P2PMessage) => Promise<boolean>;
      settlementIngress: Map<number, unknown>;
      settlementEchoes: Map<number, unknown>;
      terminalResult: null;
      terminalResultReceipts: Set<number>;
      authenticatedGuestPlayerId: (s: unknown, m: unknown) => number | null;
      handlePendingTerminalReconnectFrame: (s: unknown, m: unknown) => boolean;
    };
    host.disposed = false;
    host.ownsAuthority = () => true;
    host.concedingSeats = new Set();
    host.eliminatedSeats = new Set();
    host.disconnectedSeats = new Set();
    host.gameRunState = "running";
    host.settlementIngress = new Map();
    host.settlementEchoes = new Map();
    host.terminalResult = null;
    host.terminalResultReceipts = new Set();
    host.authoritativeRevision = 1;
    host.sayingRevisions = new Set();
    host.deliveryQueue = Promise.resolve();
    host.nativeDeliveredViews = new Map();
    host.nativeWithheldSeats = new Map();
    host.sayingIngress = new Map();
    host.sayingEchoes = new Map();
    host.guestAckedRevisions = new Map([[1, 1], [2, 1]]);
    host.guestSessions = new Map([
      [1, session1],
      [2, session2],
    ]);
    host.authenticatedGuestPlayerId = (s, m: unknown) => {
      if (s === session1) return 1;
      if (s === session2) return 2;
      return (m as { senderPlayerId?: number }).senderPlayerId ?? null;
    };
    host.handlePendingTerminalReconnectFrame = () => false;
    host.applyBrowserMutation = async (fn) => ({ result: await fn() });
    host.publishHostSnapshot = vi.fn(async () => true);
    host.broadcastStateUpdate = vi.fn(async () => {});
    host.runAiLoop = vi.fn(async () => false);
    host.persistAuthoritativeState = vi.fn();
    host.send = vi.fn(async (s: PeerSession, m: P2PMessage) => {
      if (s === session1 && dropNextGuest1Update && m.type === "state_update") {
        dropNextGuest1Update = false;
        return false;
      }
      return s.send(m);
    });

    const deliverGuestAcksToHost = async (conn: FakeDataConnection, session: PeerSession) => {
      const acks = (await conn.getSentMessages()).filter(
        (m): m is Extract<P2PMessage, { type: "state_ack" }> =>
          typeof m === "object" && m !== null && (m as { type?: string }).type === "state_ack",
      );
      for (const ack of acks) {
        P2PHostAdapter.prototype["handleGuestStateAck"].call(host, session, ack);
      }
    };

    const emitNativeRevision = async (
      revision: number,
      saying: boolean,
      kind: "view" | "withheld",
      events: GameEvent[],
      label: string,
    ) => {
      host.authoritativeRevision = revision;
      if (saying) host.sayingRevisions.add(revision);
      hostBroadcasts.push({ saying, revision, kind });
      if (kind === "view") {
        const snapshot = { state: remoteState(label), legalResult: EMPTY_LEGAL_ACTIONS, seq: revision };
        host.nativeDeliveredViews.set(1, { revision, snapshot });
        host.nativeDeliveredViews.set(2, { revision, snapshot });
        host.nativeWithheldSeats.delete(1);
        host.nativeWithheldSeats.delete(2);
      } else {
        host.nativeWithheldSeats.set(1, { revision, reason: "withheld" });
        host.nativeWithheldSeats.set(2, { revision, reason: "withheld" });
      }
      const msg: Extract<P2PMessage, { type: "state_update" | "state_withheld" }> & { revision: number } =
        kind === "withheld"
          ? { type: "state_withheld", revision, ...(saying ? { saying: true } : {}) }
          : {
            type: "state_update",
            revision,
            ...(saying ? { saying: true } : {}),
            state: remoteState(label),
            events,
            logEntries: [],
            legalActions: [],
            ...EMPTY_LEGAL_ACTIONS,
          };
      await P2PHostAdapter.prototype["sendStatePublication"].call(host, 1, session1, msg);
      await P2PHostAdapter.prototype["sendStatePublication"].call(host, 2, session2, msg);
    };

    const saidEvent = { type: "PhraseSaid", phrase: "Toy Boat" } as unknown as GameEvent;
    let nextNativeMode: "delivered" | "withheld" | "overtaken" | "stale-advanced" | "noop" = "delivered";
    let settledOutcome: { kind: "publish" | "recovery"; revision: number } | undefined;
    host.nativeBridge = {
      isGuestAttached: () => true,
      takeSettledCommandSettlement: () => {
        const outcome = settledOutcome;
        settledOutcome = undefined;
        return outcome;
      },
      submitInteraction: vi.fn(async (_sub, player, _atMs): Promise<SubmitResult> => {
        if (nextNativeMode === "noop") {
          settledOutcome = undefined;
          return { events: [], log_entries: [], delivery: "no-op" };
        }
        if (nextNativeMode === "stale-advanced") {
          // A newer revision already published before the stale correlated saying
          // reply returned from WebSocket with `delivery: "advanced"` and no
          // publishable revision of its own (not preclaimed via onCommandSettled).
          const newerRev = host.authoritativeRevision + 1;
          await emitNativeRevision(newerRev, true, "view", [], "native-newer-board");
          settledOutcome = { kind: "recovery", revision: newerRev };
          return { events: [saidEvent], log_entries: [], delivery: "advanced", is_saying: true };
        }
        const revision = host.authoritativeRevision + 1;
        settledOutcome = { kind: "publish", revision };
        // Exercise the production native report hook (`onCommandSettled` ->
        // `claimSettlementEchoFromReport`) before the bridge fans out the revision.
        P2PHostAdapter.prototype["claimSettlementEchoFromReport"].call(host, player, revision);
        if (nextNativeMode === "delivered") {
          await emitNativeRevision(revision, true, "view", [saidEvent], "after-native-saying");
          await emitNativeRevision(revision + 1, true, "view", [], "native-ai-followup");
          return { events: [saidEvent], log_entries: [], is_saying: true };
        }
        if (nextNativeMode === "withheld") {
          await emitNativeRevision(revision, true, "withheld", [], "native-withheld");
          return { events: [], log_entries: [], delivery: "withheld", is_saying: true };
        }
        // Overtaken: the saying's own revision drops and the AI follow-up arrives first.
        dropNextGuest1Update = true;
        await emitNativeRevision(revision, true, "view", [saidEvent], "dropped-native-saying");
        await emitNativeRevision(revision + 1, true, "view", [], "native-ai-overtake");
        return { events: [saidEvent], log_entries: [], is_saying: true };
      }),
    };

    const submitAndRunGuest1 = async (
      mode: "delivered" | "withheld" | "overtaken" | "stale-advanced" | "noop",
      id: string,
    ) => {
      nextNativeMode = mode;
      const submission: InteractionSubmission = {
        interactionId: id as InteractionId,
        response: { type: "choose", data: { choiceId: "say-toy-boat" as InteractionChoiceId } },
      };
      const priorCount = (await conn1.getSentMessages()).filter(
        (m) => (m as { type?: string }).type === "interaction",
      ).length;
      const promise = guest1.submitInteraction(submission, 1);
      const reqId = await vi.waitFor(async () => {
        const sent = (await conn1.getSentMessages()).filter(
          (m) => (m as { type?: string }).type === "interaction",
        ) as Array<{ requestId: number }>;
        expect(sent.length).toBeGreaterThan(priorCount);
        return sent[sent.length - 1].requestId;
      });
      await P2PHostAdapter.prototype["handleGuestMessage"].call(
        host,
        session1,
        {
          type: "interaction",
          senderPlayerId: 1,
          submission,
          requestId: reqId,
        },
        1_730_000_000_200,
      );
      return promise;
    };

    // 1. Delivered saying interaction: settles with its own events (not `no-op`),
    //    and ACK retires the host's echo claimed by the native report hook.
    const deliveredResult = await submitAndRunGuest1("delivered", "say-boat-native-1");
    expect(deliveredResult).toEqual({ events: [saidEvent], log_entries: [] });
    await deliverGuestAcksToHost(conn1, session1);
    expect(host.settlementIngress.has(1)).toBe(false);
    expect(host.settlementEchoes.has(1)).toBe(false);

    // 2. Withheld saying interaction: settles as `delivery: "withheld"`.
    const withheldResult = await submitAndRunGuest1("withheld", "say-boat-native-2");
    expect(withheldResult).toEqual({ events: [], log_entries: [], delivery: "withheld" });
    await deliverGuestAcksToHost(conn1, session1);
    expect(host.settlementEchoes.has(1)).toBe(false);

    // 3. Overtaken saying interaction (dropped own revision): settles as `delivery: "advanced"`.
    const overtakenResult = await submitAndRunGuest1("overtaken", "say-boat-native-3");
    expect(overtakenResult).toEqual({ events: [], log_entries: [], delivery: "advanced" });
    await deliverGuestAcksToHost(conn1, session1);
    expect(host.settlementEchoes.has(1)).toBe(false);

    // 3b. Stale native completion (already classified `advanced` by WebSocket with
    //     no publishable revision): settles as `delivery: "advanced"`, not `"no-op"`.
    const staleResult = await submitAndRunGuest1("stale-advanced", "say-boat-native-3b");
    expect(staleResult).toEqual({ events: [], log_entries: [], delivery: "advanced" });
    await deliverGuestAcksToHost(conn1, session1);
    expect(host.settlementEchoes.has(1)).toBe(false);

    // 4. Genuine native `ActionNoOp` interaction: settles as `delivery: "no-op"`.
    const noopResult = await submitAndRunGuest1("noop", "say-boat-native-4");
    expect(noopResult).toEqual({ events: [], log_entries: [], delivery: "no-op" });
    expect(host.settlementEchoes.has(1)).toBe(false);

    // Saying publications all carried `saying: true`:
    expect(hostBroadcasts.every((b) => b.saying === true)).toBe(true);

    // Guest 2's parked command remains parked through every saying broadcast:
    expect(guest2Settled).toBe(false);

    // Deliver ordinary state update to guest 2, echoing its parked command's
    // request id so only this frame settles it:
    const guest2RequestId = await vi.waitFor(async () => {
      const sent = (await conn2.getSentMessages()).find(
        (m) => (m as { type?: string }).type === "action",
      );
      expect(sent).toBeDefined();
      return (sent as { requestId?: number }).requestId;
    });
    await conn2.simulateData({
      type: "state_update",
      revision: 10,
      state: remoteState("native-settled"),
      events: [{ marker: "native-pref-saved" } as unknown as GameEvent],
      logEntries: [],
      requestId: guest2RequestId,
      ...EMPTY_LEGAL_ACTIONS,
    });
    await expect(guest2Promise).resolves.toEqual({
      events: [{ marker: "native-pref-saved" }],
      log_entries: [],
    });
    expect(guest2Settled).toBe(true);

    guest1.dispose();
    guest2.dispose();
  });

  describe("host saying lapse across pauses (browser path)", () => {
    /** A browser host whose lapse and publication machinery is production code. */
    function makeExpiryHost() {
      const host = Object.create(P2PHostAdapter.prototype) as unknown as {
        disposed: boolean;
        ownsAuthority: () => boolean;
        gameRunState: "running" | "paused-disconnect" | "paused-manual" | "terminal";
        sayExpiryGeneration: number;
        sayExpiryTimerGeneration: number;
        sayExpiryPayment: number | null;
        sayExpiryDeadline: number | null;
        sayExpiryTimer: ReturnType<typeof setTimeout> | null;
        sayExpiryReadPending: boolean;
        sayExpiryReadPromise: Promise<SayPhraseExpiryTarget | null> | null;
        authoritativeRevision: number;
        sayingRevisions: Set<number>;
        guestSessions: Map<number, unknown>;
        disconnectedSeats: Map<number, unknown>;
        concedingSeats: Set<number>;
        terminalResult: null;
        pendingHostTerminalEmit: null;
        unpublishedHostTransitions: unknown[];
        aiFollowUpOwedAfterPublication: boolean;
        aiFollowUpSaying: boolean;
        hostPublicationTimer: ReturnType<typeof setInterval> | null;
        listeners: Set<unknown>;
        wasm: {
          getState: () => Promise<GameState>;
          submitAction: (action: GameAction, actor: number) => Promise<SubmitResult>;
        };
        applyBrowserMutation: <T>(run: () => Promise<T>) => Promise<T>;
        publishHostSnapshot: (result: SubmitResult) => Promise<boolean>;
        broadcastStateUpdate: (
          transition: unknown,
          terminalReason?: string,
          saying?: boolean,
        ) => Promise<void>;
        runAiLoop: (saying?: boolean) => Promise<void>;
        persistAuthoritativeState: () => void;
        scheduleSayPhraseExpiry: () => void;
        settleOwedHostPublication: () => Promise<boolean>;
        expireSayPhrase: (paymentId: number, timerGen?: number) => Promise<void>;
      };
      host.disposed = false;
      host.ownsAuthority = () => true;
      host.gameRunState = "running";
      host.sayExpiryGeneration = 0;
      host.sayExpiryTimerGeneration = 0;
      host.sayExpiryPayment = null;
      host.sayExpiryDeadline = null;
      host.sayExpiryTimer = null;
      host.sayExpiryReadPending = false;
      host.sayExpiryReadPromise = null;
      host.authoritativeRevision = 1;
      host.sayingRevisions = new Set();
      host.guestSessions = new Map();
      host.disconnectedSeats = new Map();
      host.concedingSeats = new Set();
      host.terminalResult = null;
      host.pendingHostTerminalEmit = null;
      host.unpublishedHostTransitions = [];
      host.aiFollowUpOwedAfterPublication = false;
      host.aiFollowUpSaying = false;
      host.hostPublicationTimer = null;
      host.listeners = new Set();
      return host;
    }

    function overduePaymentState(): GameState {
      return {
        ...remoteState("overdue-payment"),
        say_payment: { id: 7, deadline_ms: Date.now() - 1000 },
        waiting_for: { type: "UnlessPayment", data: { player: 0 } },
        derived: { unique_authorized_submitter: 0 },
      } as unknown as GameState;
    }

    it("defers an overdue lapse during a manual pause and restores it with its AI follow-up after resume", async () => {
      const host = makeExpiryHost();
      host.wasm = {
        getState: vi.fn(async () => overduePaymentState()),
        submitAction: vi.fn(async () => EMPTY),
      };
      host.applyBrowserMutation = (run) => run();
      const broadcasts: Array<{ saying?: boolean }> = [];
      host.publishHostSnapshot = vi.fn(async () => true);
      host.broadcastStateUpdate = vi.fn(
        async (_transition, _terminalReason, saying) => {
          broadcasts.push({ saying });
        },
      );
      host.runAiLoop = vi.fn(async () => {});
      host.persistAuthoritativeState = vi.fn();
      host.scheduleSayPhraseExpiry = vi.fn();

      // The manual pause owns the table: the overdue payment is not lapsed and
      // not even read; the lapse retries after resume instead.
      host.gameRunState = "paused-manual";
      await host.expireSayPhrase(7, host.sayExpiryTimerGeneration);
      expect(host.wasm.getState).not.toHaveBeenCalled();
      expect(host.wasm.submitAction).not.toHaveBeenCalled();
      expect(host.runAiLoop).not.toHaveBeenCalled();

      // Resume restores the overdue lapse: the payment lapses and the AI
      // continuation runs immediately (the table is running again).
      host.gameRunState = "running";
      await host.expireSayPhrase(7, host.sayExpiryTimerGeneration);
      expect(host.wasm.submitAction).toHaveBeenCalledTimes(1);
      expect(host.wasm.submitAction).toHaveBeenCalledWith(
        expect.objectContaining({ type: "SayPhrase", data: expect.objectContaining({ payment: 7 }) }),
        0,
      );
      expect(broadcasts).toEqual([{ saying: true }]);
      expect(host.runAiLoop).toHaveBeenCalledWith(true);
    });

    it("keeps the lapse's AI follow-up owed across a disconnect pause and settles it with the saying marker on resume", async () => {
      const host = makeExpiryHost();
      host.wasm = {
        getState: vi.fn(async () => overduePaymentState()),
        submitAction: vi.fn(async () => EMPTY),
      };
      host.applyBrowserMutation = (run) => run();
      const broadcasts: Array<{ saying?: boolean }> = [];
      host.publishHostSnapshot = vi.fn(async () => true);
      host.broadcastStateUpdate = vi.fn(
        async (_transition, _terminalReason, saying) => {
          broadcasts.push({ saying });
        },
      );
      host.runAiLoop = vi.fn(async () => {});
      host.persistAuthoritativeState = vi.fn();
      host.scheduleSayPhraseExpiry = vi.fn();

      // A disconnect pause does NOT defer the lapse (the payer's clock keeps
      // running while away), but the table is not driven from the lapse
      // either: the AI continuation is owed.
      host.gameRunState = "paused-disconnect";
      await host.expireSayPhrase(7, host.sayExpiryTimerGeneration);
      expect(host.wasm.submitAction).toHaveBeenCalledTimes(1);
      expect(broadcasts).toEqual([{ saying: true }]);
      expect(host.runAiLoop).not.toHaveBeenCalled();
      expect(host.aiFollowUpOwedAfterPublication).toBe(true);
      expect(host.aiFollowUpSaying).toBe(true);

      // Resume settles the owed follow-up as a saying.
      host.gameRunState = "running";
      await host.settleOwedHostPublication();
      expect(host.runAiLoop).toHaveBeenCalledTimes(1);
      expect(host.runAiLoop).toHaveBeenCalledWith(true);
      expect(host.persistAuthoritativeState).toHaveBeenCalled();
      expect(host.aiFollowUpOwedAfterPublication).toBe(false);
      expect(host.aiFollowUpSaying).toBe(false);
    });

    it("defers the lapse when a manual pause starts while the expiry read is parked, leaving an unrelated guest command waiting", async () => {
      const conn = new FakeDataConnection();
      const guest = await authenticatedGuest(conn);
      const host = makeExpiryHost();
      let releaseRead: (state: GameState) => void = () => {};
      host.wasm = {
        getState: vi.fn(
          () =>
            new Promise<GameState>((resolve) => {
              releaseRead = resolve;
            }),
        ),
        submitAction: vi.fn(async () => EMPTY),
      };
      host.applyBrowserMutation = (run) => run();
      host.publishHostSnapshot = vi.fn(async () => true);
      host.broadcastStateUpdate = vi.fn(async () => {});
      host.runAiLoop = vi.fn(async () => {});
      host.persistAuthoritativeState = vi.fn();
      host.scheduleSayPhraseExpiry = vi.fn();

      // A guest's ordinary command is parked when the expiry fires:
      const ordinary = guest.submitAction(
        { type: "ChooseUnlessCostBranch", data: { choice: { type: "Decline" } } },
        1,
      );
      let ordinarySettled = false;
      void ordinary.then(
        () => { ordinarySettled = true; },
        () => { ordinarySettled = true; },
      );

      // The expiry read is parked; a manual pause starts while it is in
      // flight. The lapse must defer, not submit.
      const expiry = host.expireSayPhrase(7, host.sayExpiryTimerGeneration);
      host.gameRunState = "paused-manual";
      releaseRead(overduePaymentState());
      await expiry;

      expect(host.wasm.submitAction).not.toHaveBeenCalled();
      expect(host.runAiLoop).not.toHaveBeenCalled();
      expect(ordinarySettled).toBe(false);
      guest.dispose();
    });
  });

  /** A host whose refusal routing is production code; everything downstream is stubbed. */
  function makeRefusalHost(sessions: Map<number, PeerSession>) {
    const host = Object.create(P2PHostAdapter.prototype) as unknown as {
      disposed: boolean;
      ownsAuthority: () => boolean;
      concedingSeats: Set<number>;
      eliminatedSeats: Set<number>;
      gameRunState: string;
      guestSessions: Map<number, unknown>;
      settlementIngress: Map<number, unknown>;
      settlementEchoes: Map<number, unknown>;
      terminalResult: null;
      terminalResultReceipts: Set<number>;
      authenticatedGuestPlayerId: (s: unknown, m: unknown) => number | null;
      handlePendingTerminalReconnectFrame: (s: unknown, m: unknown) => boolean;
      applyBrowserMutation: <T>(fn: () => Promise<T>) => Promise<{ result: T }>;
      publishHostSnapshot: (result: SubmitResult) => Promise<boolean>;
      persistAuthoritativeState: () => void;
      send: (s: unknown, m: unknown) => Promise<boolean>;
      wasm: {
        submitAction: (action: GameAction, player: number) => Promise<SubmitResult>;
        submitInteraction?: (submission: unknown, player: number, atMs?: number) => Promise<SubmitResult>;
      };
      broadcastStateUpdate: (transition: unknown, terminalReason?: string, saying?: boolean) => Promise<void>;
      runAiLoop: (saying?: boolean) => Promise<void>;
      aiFollowUpOwedAfterPublication: boolean;
      aiFollowUpSaying: boolean;
      settleOwedHostPublication: () => Promise<boolean>;
      authoritativeRevision: number;
      unpublishedHostTransitions: unknown[];
      hostPublicationTimer: ReturnType<typeof setInterval> | null;
      listeners: Set<unknown>;
    };
    host.disposed = false;
    host.ownsAuthority = () => true;
    host.concedingSeats = new Set();
    host.eliminatedSeats = new Set();
    host.gameRunState = "running";
    host.guestSessions = sessions as Map<number, unknown>;
    host.settlementIngress = new Map();
    host.settlementEchoes = new Map();
    host.terminalResult = null;
    host.terminalResultReceipts = new Set();
    host.broadcastStateUpdate = vi.fn(async () => {});
    host.runAiLoop = vi.fn(async () => {});
    host.aiFollowUpOwedAfterPublication = false;
    host.aiFollowUpSaying = false;
    host.authoritativeRevision = 1;
    host.unpublishedHostTransitions = [];
    host.hostPublicationTimer = null;
    host.listeners = new Set();
    host.authenticatedGuestPlayerId = (_s, m: unknown) =>
      (m as { senderPlayerId?: number }).senderPlayerId ?? null;
    host.handlePendingTerminalReconnectFrame = () => false;
    host.applyBrowserMutation = async (fn) => ({ result: await fn() });
    host.publishHostSnapshot = vi.fn(async () => true);
    host.persistAuthoritativeState = vi.fn();
    host.send = vi.fn(async (s: unknown, m: unknown) => {
      const sess = s as { send: (msg: unknown) => Promise<boolean> };
      return sess.send(m);
    });
    return host;
  }

  describe("ordinary guest refusals carry the command's request id", () => {

    it("rejects a paused host's refusal of an ordinary action on the command's own request id", async () => {
      const conn = new FakeDataConnection();
      const guest = await authenticatedGuest(conn, 1);
      try {
        const session = {
          send: vi.fn(async (msg: unknown) => {
            await conn.simulateData(msg as P2PMessage);
            return true;
          }),
        } as unknown as PeerSession;
        const host = makeRefusalHost(new Map([[1, session]]));
        host.gameRunState = "paused-manual";

        const pending = guest.submitAction({ type: "PassPriority" }, 1);
        const requestId = await vi.waitFor(async () => {
          const sent = (await conn.getSentMessages()).find((m) => (m as { type?: string }).type === "action");
          expect(sent).toBeDefined();
          return (sent as { requestId?: number }).requestId;
        });
        expect(requestId).toEqual(expect.any(Number));

        await P2PHostAdapter.prototype["handleGuestMessage"].call(
          host,
          session,
          { type: "action", senderPlayerId: 1, requestId, action: { type: "PassPriority" } } as unknown as P2PMessage,
          1_730_000_000_100,
        );
        await expect(pending).rejects.toMatchObject({ code: "P2P_ERROR", message: "Game paused-manual" });
        expect(host.send).toHaveBeenCalledWith(session, { type: "action_failed", message: "Game paused-manual", requestId });
      } finally {
        guest.dispose();
      }
    });

    it("rejects an engine refusal of an ordinary action on the command's own request id", async () => {
      const conn = new FakeDataConnection();
      const guest = await authenticatedGuest(conn, 1);
      try {
        const session = {
          send: vi.fn(async (msg: unknown) => {
            await conn.simulateData(msg as P2PMessage);
            return true;
          }),
        } as unknown as PeerSession;
        const host = makeRefusalHost(new Map([[1, session]]));
        host.wasm = {
          submitAction: vi.fn(async () => {
            throw new AdapterError("P2P_ERROR", "The engine refused this action", true);
          }),
        };

        const pending = guest.submitAction({ type: "PassPriority" }, 1);
        const requestId = await vi.waitFor(async () => {
          const sent = (await conn.getSentMessages()).find((m) => (m as { type?: string }).type === "action");
          expect(sent).toBeDefined();
          return (sent as { requestId?: number }).requestId;
        });

        await P2PHostAdapter.prototype["handleGuestMessage"].call(
          host,
          session,
          { type: "action", senderPlayerId: 1, requestId, action: { type: "PassPriority" } } as unknown as P2PMessage,
          1_730_000_000_100,
        );
        await expect(pending).rejects.toMatchObject({ message: "The engine refused this action" });
        expect(host.send).toHaveBeenCalledWith(session, { type: "action_failed", message: "The engine refused this action", requestId });
      } finally {
        guest.dispose();
      }
    });
  });

  describe("a guest's commit during a pause owes its AI follow-up to resume", () => {
    function callHandleGuestMessage(
      host: unknown,
      session: PeerSession,
      msg: P2PMessage,
    ): Promise<void> {
      return P2PHostAdapter.prototype["handleGuestMessage"].call(host, session, msg, 1_730_000_000_100);
    }

    it("keeps a paused guest action's AI follow-up owed with the action's saying marker", async () => {
      const host = makeRefusalHost(new Map());
      // The pause starts while the apply is in flight: the guard saw a running
      // table, the delivery does not.
      host.wasm = {
        submitAction: vi.fn(async () => {
          host.gameRunState = "paused-manual";
          return EMPTY;
        }),
      };

      const session = { send: vi.fn(async () => true) } as unknown as PeerSession;
      host.guestSessions = new Map([[1, session]]);
      await callHandleGuestMessage(host, session, {
        type: "action", senderPlayerId: 1, requestId: 5, action: { type: "PassPriority" },
      } as unknown as P2PMessage);

      // The action committed and was published; only the AI continuation is
      // deferred, marked ordinary.
      expect(host.wasm.submitAction).toHaveBeenCalledTimes(1);
      expect(host.runAiLoop).not.toHaveBeenCalled();
      expect(host.aiFollowUpOwedAfterPublication).toBe(true);
      expect(host.aiFollowUpSaying).toBe(false);
      expect(host.persistAuthoritativeState).toHaveBeenCalled();

      host.gameRunState = "running";
      await host.settleOwedHostPublication();
      expect(host.runAiLoop).toHaveBeenCalledTimes(1);
      expect(host.runAiLoop).toHaveBeenCalledWith(false);
      expect(host.aiFollowUpOwedAfterPublication).toBe(false);
      expect(host.aiFollowUpSaying).toBe(false);
    });

    it("keeps a paused guest saying's AI follow-up owed with the saying marker", async () => {
      const host = makeRefusalHost(new Map());
      host.wasm = {
        submitAction: vi.fn(async () => {
          host.gameRunState = "paused-manual";
          return EMPTY;
        }),
        submitInteraction: vi.fn(async () => EMPTY),
      };

      const session = { send: vi.fn(async () => true) } as unknown as PeerSession;
      host.guestSessions = new Map([[1, session]]);
      await callHandleGuestMessage(host, session, {
        type: "action",
        senderPlayerId: 1,
        requestId: 6,
        action: { type: "SayPhrase", data: { payment: 7, seq: 1, at_ms: 100, report: "Saying" } },
      } as unknown as P2PMessage);

      expect(host.runAiLoop).not.toHaveBeenCalled();
      expect(host.aiFollowUpOwedAfterPublication).toBe(true);
      expect(host.aiFollowUpSaying).toBe(true);
      // The saying binds its completion to the state publication even while the loop is owed.
      expect(host.broadcastStateUpdate).toHaveBeenCalledWith(
        expect.anything(),
        undefined,
        true,
        null,
        expect.objectContaining({ pid: 1, payment: 7, seq: 1, session }),
      );
      expect(session.send).not.toHaveBeenCalledWith(expect.objectContaining({ type: "saying_result" }));

      host.gameRunState = "running";
      await host.settleOwedHostPublication();
      expect(host.runAiLoop).toHaveBeenCalledTimes(1);
      expect(host.runAiLoop).toHaveBeenCalledWith(true);
      expect(host.aiFollowUpOwedAfterPublication).toBe(false);
      expect(host.aiFollowUpSaying).toBe(false);
    });

    it("keeps a paused guest interaction's AI follow-up owed with the bridge's saying marker", async () => {
      const host = makeRefusalHost(new Map());
      host.wasm = {
        submitAction: vi.fn(async () => EMPTY),
        submitInteraction: vi.fn(async () => {
          host.gameRunState = "paused-manual";
          return { events: [], log_entries: [], is_saying: true };
        }),
      };

      const session = { send: vi.fn(async () => true) } as unknown as PeerSession;
      host.guestSessions = new Map([[1, session]]);
      const submission: InteractionSubmission = {
        interactionId: "say-boat-1" as InteractionId,
        response: { type: "choose", data: { choiceId: "say-toy-boat" as InteractionChoiceId } },
      };
      await callHandleGuestMessage(host, session, {
        type: "interaction", senderPlayerId: 1, requestId: 9, submission,
      } as unknown as P2PMessage);

      expect(host.wasm.submitInteraction).toHaveBeenCalledTimes(1);
      expect(host.runAiLoop).not.toHaveBeenCalled();
      expect(host.aiFollowUpOwedAfterPublication).toBe(true);
      expect(host.aiFollowUpSaying).toBe(true);
      expect(host.broadcastStateUpdate).toHaveBeenCalledWith(
        expect.anything(),
        undefined,
        true,
        expect.objectContaining({ pid: 1, requestId: 9, session }),
      );
      expect(session.send).not.toHaveBeenCalledWith(expect.objectContaining({ type: "action_noop" }));

      host.gameRunState = "running";
      await host.settleOwedHostPublication();
      expect(host.runAiLoop).toHaveBeenCalledTimes(1);
      expect(host.runAiLoop).toHaveBeenCalledWith(true);
      expect(host.aiFollowUpOwedAfterPublication).toBe(false);
      expect(host.aiFollowUpSaying).toBe(false);
    });

    it("keeps an interaction saying's marker when an ordinary action commits after it during the pause", async () => {
      const host = makeRefusalHost(new Map());
      host.wasm = {
        submitAction: vi.fn(async () => EMPTY),
        submitInteraction: vi.fn(async () => {
          host.gameRunState = "paused-manual";
          return { events: [], log_entries: [], is_saying: true };
        }),
      };
      const sayer = { send: vi.fn(async () => true) } as unknown as PeerSession;
      const other = { send: vi.fn(async () => true) } as unknown as PeerSession;
      host.guestSessions = new Map([[1, sayer], [2, other]]);
      const submission: InteractionSubmission = {
        interactionId: "say-boat-1" as InteractionId,
        response: { type: "choose", data: { choiceId: "say-toy-boat" as InteractionChoiceId } },
      };
      await callHandleGuestMessage(host, sayer, {
        type: "interaction", senderPlayerId: 1, requestId: 9, submission,
      } as unknown as P2PMessage);
      // The other guest's ordinary command was admitted before the pause and
      // commits after the saying: it owes the same AI turn, unmarked.
      host.gameRunState = "running";
      host.wasm.submitAction = vi.fn(async () => {
        host.gameRunState = "paused-manual";
        return EMPTY;
      });
      await callHandleGuestMessage(host, other, {
        type: "action", senderPlayerId: 2, requestId: 10, action: { type: "SetPhaseStops", data: { stops: [] } },
      } as unknown as P2PMessage);

      expect(host.runAiLoop).not.toHaveBeenCalled();
      expect(host.aiFollowUpOwedAfterPublication).toBe(true);
      expect(host.aiFollowUpSaying).toBe(true);

      host.gameRunState = "running";
      await host.settleOwedHostPublication();
      expect(host.runAiLoop).toHaveBeenCalledExactlyOnceWith(true);
      expect(host.aiFollowUpSaying).toBe(false);
    });
  });
});

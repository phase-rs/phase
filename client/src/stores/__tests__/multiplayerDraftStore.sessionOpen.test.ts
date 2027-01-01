import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

/**
 * Real `multiplayerDraftStore` and real `DraftPodGuestAdapter`; the PeerJS
 * room join and the `P2PDraftGuest` protocol object are replaced. A gated
 * `joinRoom` ignores its abort signal until released, as
 * `connection.ts::joinRoom` does while it awaits `getPeerConfig()`.
 */
type JoinResult = {
  conn: { peer: string };
  peer: { id: string; destroy: () => void };
  closeConn: () => void;
  destroyPeer: () => void;
};
const net = vi.hoisted(() => ({
  plan: [] as Array<(code: string, signal?: AbortSignal) => Promise<unknown>>,
  joinRoom: vi.fn(),
}));
vi.mock("../../network/connection", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../network/connection")>()),
  joinRoom: net.joinRoom,
}));

type GuestInstance = {
  emit: (event: unknown) => void;
  dispose: ReturnType<typeof vi.fn>;
  initialize: ReturnType<typeof vi.fn>;
  leave: ReturnType<typeof vi.fn>;
  /** What the protocol object says of its seat, for a test to change. */
  seat: { token: string | null; noLeaveSession: boolean; revoked: boolean };
};
const guests = vi.hoisted(() => ({
  instances: [] as GuestInstance[],
  nextInitialize: [] as Array<() => Promise<void>>,
  nextLeave: [] as Array<() => Promise<void>>,
}));
vi.mock("../../adapter/p2p-draft-guest", () => ({
  P2PDraftGuest: vi.fn().mockImplementation(function () {
    let listener: ((event: unknown) => void) | null = null;
    const init = guests.nextInitialize.shift() ?? (async () => {});
    const seat = { token: null as string | null, noLeaveSession: false, revoked: false };
    const instance = {
      onEvent: (l: (event: unknown) => void) => {
        listener = l;
        return () => {
          listener = null;
        };
      },
      initialize: vi.fn(init),
      leave: vi.fn(guests.nextLeave.shift() ?? (async () => {})),
      dispose: vi.fn(),
      get isRecoveryRevoked() {
        return seat.revoked;
      },
      get hasNoLeaveSession() {
        return seat.noLeaveSession;
      },
      view: null,
      seat: null,
      get token() {
        return seat.token;
      },
    };
    guests.instances.push({
      emit: (e) => listener?.(e),
      dispose: instance.dispose,
      initialize: instance.initialize,
      leave: instance.leave,
      seat,
    });
    return instance;
  }),
}));

import type { DraftPodHostConfig, DraftPodHostInstallation } from "../../adapter/draftPodHostAdapter";

type HostInstance = { dispose: ReturnType<typeof vi.fn>; emit: (event: unknown) => void };
async function driveHostInstallation(
  config: DraftPodHostConfig,
  installation: DraftPodHostInstallation,
): Promise<void> {
  const release = await installation.enter();
  try {
    if (!installation.isPreparingCurrent()) throw new Error("Draft host installation superseded");
    const prepared = installation.prepare({
      roomCode: config.preferredRoomCode ?? "HOSTD",
      status: "lobby",
      view: null,
      workspaceState: null,
    });
    if (prepared.locator) {
      await publishDraftHostLocator(prepared.locator);
    }
    if (!installation.isPublishedCurrent(prepared.locator)) {
      if (prepared.locator) await restoreDraftHostLocator(prepared.locator);
      throw new Error("Draft host installation publication superseded");
    }
    prepared.commit()();
  } finally {
    release();
  }
}

const hosts = vi.hoisted(() => ({
  instances: [] as HostInstance[],
  nextInitialize: [] as Array<(config: DraftPodHostConfig, installation: DraftPodHostInstallation) => Promise<void>>,
  nextDispose: [] as Array<() => Promise<void>>,
  /** The lifecycle's recovery check answers this. */
  preflight: { type: "admitted" } as { type: "admitted" | "incompatible" },
  /** The lifecycle's recovery check waits for this before it answers. */
  preflightGate: null as Promise<void> | null,
}));
vi.mock("../../adapter/draftPodHostAdapter", () => ({
  preflightDraftPodHostRecovery: async () => {
    await hosts.preflightGate;
    return hosts.preflight;
  },
  UnreadableSavedDraftError: class UnreadableSavedDraftError extends Error {},
  DraftPodHostAdapter: vi.fn().mockImplementation(function () {
    const init = hosts.nextInitialize.shift() ?? driveHostInstallation;
    let listener: ((event: unknown) => void) | null = null;
    const instance = {
      onEvent: (l: (event: unknown) => void) => {
        listener = l;
        return () => {
          listener = null;
        };
      },
      initialize: vi.fn(init),
      dispose: vi.fn(hosts.nextDispose.shift() ?? (async () => {})),
      status: "lobby",
      roomCode: "HOSTD",
    };
    hosts.instances.push({ dispose: instance.dispose, emit: (e) => listener?.(e) });
    return instance;
  }),
}));

const persist = vi.hoisted(() => ({
  inspectActiveDraftGuest: vi.fn((): unknown => ({ type: "absent" })),
  loadDraftGuestSession: vi.fn(),
  clearActiveDraftGuestIfCurrent: vi.fn(),
  clearActiveDraftPod: vi.fn(),
  loadDraftRoomLaunch: vi.fn(async (): Promise<unknown> => null),
  clearDraftRoomLaunch: vi.fn(async (): Promise<void> => {}),
}));
vi.mock("../../services/draftPersistence", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../services/draftPersistence")>()),
  inspectActiveDraftGuest: persist.inspectActiveDraftGuest,
  loadDraftGuestSession: persist.loadDraftGuestSession,
  clearActiveDraftGuestIfCurrent: persist.clearActiveDraftGuestIfCurrent,
  clearActiveDraftPod: persist.clearActiveDraftPod,
  loadDraftRoomLaunch: persist.loadDraftRoomLaunch,
  clearDraftRoomLaunch: persist.clearDraftRoomLaunch,
}));

import { currentOwnerResumeOutcome, useMultiplayerDraftStore } from "../multiplayerDraftStore";
import { DraftPodGuestAdapter } from "../../adapter/draftPodGuestAdapter";
import { useConnectivityStore } from "../connectivityStore";
import {
  inspectActiveDraftPod,
  publishDraftHostLocator,
  restoreDraftHostLocator,
  saveActiveDraftPod,
} from "../../services/draftPersistence";

function joinResult(code: string): JoinResult {
  return {
    conn: { peer: `phase2-${code}` },
    peer: { id: `peer-${code}`, destroy: vi.fn() },
    closeConn: vi.fn(),
    destroyPeer: vi.fn(),
  };
}

/** A room join that settles only when released, and only then looks at its abort signal. */
function gateNextJoin(): { release: () => void } {
  const gate = { release: () => {} };
  net.plan.push((code, signal) => new Promise((resolve, reject) => {
    gate.release = () => {
      if (signal?.aborted) reject(new DOMException("Aborted", "AbortError"));
      else resolve(joinResult(code));
    };
  }));
  return gate;
}

const hostConfig = {
  poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
  kind: "Premier",
  podSize: 8,
  hostDisplayName: "Host",
  tournamentFormat: "Swiss",
  podPolicy: "Competitive",
} as unknown as Parameters<ReturnType<typeof useMultiplayerDraftStore.getState>["hostDraft"]>[0];

type DraftStore = ReturnType<typeof useMultiplayerDraftStore.getState>;

/** A promise the test settles. */
function held<T = void>(): { promise: Promise<T>; resolve: (value: T) => void; reject: (error: Error) => void } {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

/** Records how `promise` settles, so a test can read "still pending" without awaiting it. */
function track(promise: Promise<unknown>): { state: () => "pending" | "resolved" | "rejected"; error: () => unknown } {
  let state: "pending" | "resolved" | "rejected" = "pending";
  let error: unknown;
  promise.then(
    () => {
      state = "resolved";
    },
    (reason: unknown) => {
      state = "rejected";
      error = reason;
    },
  );
  return { state: () => state, error: () => error };
}

/** Lets every pending continuation run. */
async function flush(): Promise<void> {
  for (let turn = 0; turn < 5; turn++) await new Promise((resolve) => setTimeout(resolve, 0));
}

/** A saved host's recovery; the lifecycle's check answers `hosts.preflight`. */
function recoveryOf(persistenceId: string, isCurrent: () => boolean = () => true): Parameters<DraftStore["resumeHostedDraft"]>[0] {
  return {
    config: { ...hostConfig, persistenceId, recovery: { session: { persistenceId } } },
    isCurrent,
  } as unknown as Parameters<DraftStore["resumeHostedDraft"]>[0];
}

/** Leads the stored host locator to a saved pod, as that pod's last progress write left it a minute ago. */
function storeLocatorOf(persistenceId: string): void {
  saveActiveDraftPod({
    id: persistenceId,
    roomCode: "ABCDE",
    kind: "Premier",
    podSize: 8,
    hostDisplayName: "Host",
    tournamentFormat: "Swiss",
    podPolicy: "Competitive",
    phase: "lobby",
    pickCount: 0,
    updatedAt: Date.now() - 60_000,
  });
}

const savedSeat = { roomCode: "OLD", displayName: "A", hostPeerId: "phase2-OLD", timestamp: 1 };
const LEAVE_UNACKNOWLEDGED = "Draft host did not acknowledge leave";

describe("session-open outcome of a superseded attempt", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    net.plan = [];
    guests.instances = [];
    guests.nextInitialize = [];
    guests.nextLeave = [];
    hosts.instances = [];
    hosts.nextInitialize = [];
    hosts.nextDispose = [];
    hosts.preflight = { type: "admitted" };
    hosts.preflightGate = null;
    persist.inspectActiveDraftGuest.mockReturnValue({ type: "absent" });
    persist.loadDraftRoomLaunch.mockResolvedValue(null);
    net.joinRoom.mockImplementation((code: string, signal?: AbortSignal) => {
      const next = net.plan.shift();
      return next ? next(code, signal) : Promise.resolve(joinResult(code));
    });
  });

  afterEach(async () => {
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    await useMultiplayerDraftStore.getState().leave(true);
  });

  it("reports its own failure as failed", async () => {
    net.plan.push(async () => {
      throw new Error("Failed to connect: Could not connect to peer OWN");
    });
    const outcome = await useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "OWN", displayName: "A" });
    expect(outcome).toEqual({ status: "failed", error: "Failed to connect: Could not connect to peer OWN" });
    expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "guest", phase: "error", error: "Failed to connect: Could not connect to peer OWN" });
  });

  it.each([
    ["a newer join that failed", "failed"],
    ["a newer join that was kicked", "kicked"],
    ["a newer join that is live", "live"],
  ] as const)("reports superseded, keeping the newer session's role, phase and error, when it settles after %s", async (_label, newerShape) => {
    const stale = gateNextJoin();
    const staleJoin = useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "STALE", displayName: "A" });
    try {
      await vi.waitFor(() => expect(net.joinRoom).toHaveBeenCalledTimes(1));

      if (newerShape === "failed") {
        net.plan.push(async () => {
          throw new Error("Failed to connect: Could not connect to peer NEWER");
        });
      }
      await useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "NEWER", displayName: "B" });
      if (newerShape === "kicked") guests.instances[0]!.emit({ type: "kicked", reason: "Kicked by host" });
      const before = useMultiplayerDraftStore.getState();
      const snapshot = { role: before.role, phase: before.phase, error: before.error };
      expect(snapshot.phase).toBe(newerShape === "failed" ? "error" : newerShape === "kicked" ? "kicked" : "lobby");

      stale.release();
      const outcome = await staleJoin;
      expect(outcome).toEqual({ status: "superseded" });
      const after = useMultiplayerDraftStore.getState();
      expect({ role: after.role, phase: after.phase, error: after.error }).toEqual(snapshot);
      for (const g of guests.instances) expect(g.dispose).toHaveBeenCalledTimes(newerShape === "kicked" ? 1 : 0);
    } finally {
      stale.release();
    }
  });

  it("reports superseded when its join rejects on the newer attempt's abort", async () => {
    net.plan.push((_code, signal) => new Promise((_resolve, reject) => {
      signal?.addEventListener("abort", () => reject(new DOMException("Aborted", "AbortError")), { once: true });
    }));
    const staleJoin = useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "STALE", displayName: "A" });
    await vi.waitFor(() => expect(net.joinRoom).toHaveBeenCalledTimes(1));
    await useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "NEWER", displayName: "B" });
    expect(await staleJoin).toEqual({ status: "superseded" });
  });

  it("reports superseded when the session was left while it was pending", async () => {
    const stale = gateNextJoin();
    const staleJoin = useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "STALE", displayName: "A" });
    let outcome: Awaited<typeof staleJoin>;
    try {
      await vi.waitFor(() => expect(net.joinRoom).toHaveBeenCalledTimes(1));
      await useMultiplayerDraftStore.getState().leave();
      stale.release();
      outcome = await staleJoin;
    } finally {
      stale.release();
    }
    expect(outcome).toEqual({ status: "superseded" });
  });

  it.each(["resolves", "rejects"] as const)(
    "host: reports superseded when a newer join takes the session before its initialize %s",
    async (settlement) => {
      let settleHost!: () => void;
      hosts.nextInitialize.push(() => new Promise<void>((resolve, reject) => {
        settleHost = settlement === "resolves" ? resolve : () => reject(new Error("host signaling failed"));
      }));
      const hosting = useMultiplayerDraftStore.getState().hostDraft(hostConfig);
      await vi.waitFor(() => expect(hosts.instances).toHaveLength(1));
      let snapshot: Pick<ReturnType<typeof useMultiplayerDraftStore.getState>, "role" | "phase" | "error">;
      // try/finally: an assertion throwing before `settleHost()` would
      // otherwise leave the host's `initialize()` parked forever.
      try {
        net.plan.push(async () => {
          throw new Error("Failed to connect: Could not connect to peer NEWER");
        });
        await useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "NEWER", displayName: "B" });
        const before = useMultiplayerDraftStore.getState();
        snapshot = { role: before.role, phase: before.phase, error: before.error };
      } finally {
        settleHost();
      }
      const outcome = await hosting;
      expect(outcome).toEqual({ status: "superseded" });
      const after = useMultiplayerDraftStore.getState();
      expect({ role: after.role, phase: after.phase, error: after.error }).toEqual(snapshot);
    },
  );

  it("reports superseded when a newer attempt starts while it waits for the previous session's teardown", async () => {
    await useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "HELD", displayName: "A" });
    const replacing = useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "MIDDLE", displayName: "A" });
    const newest = useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "NEWEST", displayName: "A" });
    const outcome = await replacing;
    await newest;
    expect(outcome).toEqual({ status: "superseded" });
  });

  it("host: reports superseded when a newer attempt starts while it waits for the previous session's teardown", async () => {
    await useMultiplayerDraftStore.getState().hostDraft(hostConfig);
    const replacing = useMultiplayerDraftStore.getState().hostDraft(hostConfig);
    const newest = useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "NEWEST", displayName: "A" });
    const outcome = await replacing;
    await newest;
    expect(outcome).toEqual({ status: "superseded" });
  });

  it("host: reports its own failure as failed, with the error it recorded", async () => {
    hosts.nextInitialize.push(async () => {
      hosts.instances[0]!.emit({ type: "error", message: "host signaling failed" });
      throw new Error("host signaling failed");
    });
    const outcome = await useMultiplayerDraftStore.getState().hostDraft(hostConfig);
    expect(outcome).toEqual({ status: "failed", error: "host signaling failed" });
  });

  it("host: reports superseded when the session was left while it was pending", async () => {
    let failHost!: (e: Error) => void;
    hosts.nextInitialize.push(() => new Promise<void>((_resolve, reject) => {
      failHost = reject;
    }));
    const hosting = useMultiplayerDraftStore.getState().hostDraft(hostConfig);
    await vi.waitFor(() => expect(hosts.instances).toHaveLength(1));
    // try/finally: an assertion throwing before `failHost()` would otherwise
    // leave the host's `initialize()` parked forever.
    try {
      await useMultiplayerDraftStore.getState().leave(true);
    } finally {
      failHost(new Error("host signaling failed"));
    }
    const outcome = await hosting;
    expect(outcome).toEqual({ status: "superseded" });
  });

  it("in caller-report mode, reports its own failure with its error and keeps none of its state", async () => {
    net.plan.push(async () => {
      throw new Error("Failed to connect: Could not connect to peer OWN");
    });
    const outcome = await useMultiplayerDraftStore
      .getState()
      .joinDraft({ kind: "new", roomCode: "OWN", displayName: "A" }, { failureReport: "caller" });
    expect(outcome).toEqual({ status: "failed", error: "Failed to connect: Could not connect to peer OWN" });
    expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle", error: null });
    expect(persist.clearActiveDraftPod).not.toHaveBeenCalled();
  });

  it("in caller-report mode, writes nothing to the store when it is refused offline", async () => {
    useConnectivityStore.setState({ forcedOffline: true });
    const outcome = await useMultiplayerDraftStore
      .getState()
      .joinDraft({ kind: "new", roomCode: "OWN", displayName: "A" }, { failureReport: "caller" });
    expect(outcome).toEqual({ status: "failed", error: "offline.startUnavailable" });
    expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle", error: null });
    expect(net.joinRoom).not.toHaveBeenCalled();
  });

  it("in caller-report mode, keeps none of its state when it goes offline during the previous session's teardown", async () => {
    let releaseTeardown!: () => void;
    hosts.nextDispose.push(() => new Promise<void>((resolve) => {
      releaseTeardown = resolve;
    }));
    await expect(useMultiplayerDraftStore.getState().hostDraft(hostConfig)).resolves.toEqual({ status: "opened" });
    const joining = useMultiplayerDraftStore
      .getState()
      .joinDraft({ kind: "new", roomCode: "OWN", displayName: "A" }, { failureReport: "caller" });
    try {
      await vi.waitFor(() => expect(hosts.instances[0]!.dispose).toHaveBeenCalledTimes(1));
      useConnectivityStore.setState({ forcedOffline: true });
      releaseTeardown();
      await expect(joining).resolves.toEqual({ status: "failed", error: "offline.startUnavailable" });
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle", error: null });
      expect(net.joinRoom).not.toHaveBeenCalled();
    } finally {
      releaseTeardown();
    }
  });

  it("in caller-report mode, leaves a session that started while the failed attempt was disposing its adapter", async () => {
    const realDispose = DraftPodGuestAdapter.prototype.dispose;
    let resumeDispose!: () => void;
    const paused = new Promise<void>((resolve) => {
      resumeDispose = resolve;
    });
    const disposeSpy = vi
      .spyOn(DraftPodGuestAdapter.prototype, "dispose")
      .mockImplementationOnce(async function (this: DraftPodGuestAdapter, options) {
        await paused;
        return realDispose.call(this, options);
      });
    net.plan.push(async () => {
      throw new Error("Failed to connect: Could not connect to peer OWN");
    });
    const failing = useMultiplayerDraftStore
      .getState()
      .joinDraft({ kind: "new", roomCode: "OWN", displayName: "A" }, { failureReport: "caller" });
    try {
      await vi.waitFor(() => expect(disposeSpy).toHaveBeenCalledTimes(1));

      await expect(
        useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "NEWER", displayName: "B" }),
      ).resolves.toEqual({ status: "opened" });
      const before = useMultiplayerDraftStore.getState();
      const snapshot = { role: before.role, phase: before.phase, error: before.error };
      expect(snapshot).toEqual({ role: "guest", phase: "lobby", error: null });

      resumeDispose();
      await expect(failing).resolves.toEqual({ status: "superseded" });
      const after = useMultiplayerDraftStore.getState();
      expect({ role: after.role, phase: after.phase, error: after.error }).toEqual(snapshot);
      expect(guests.instances).toHaveLength(1);
      expect(guests.instances[0]!.dispose).not.toHaveBeenCalled();
    } finally {
      resumeDispose();
      disposeSpy.mockRestore();
    }
  });

  it("does not write the offline error over a leave that landed while the failed join was disposing its adapter", async () => {
    const realDispose = DraftPodGuestAdapter.prototype.dispose;
    let resumeDispose!: () => void;
    const paused = new Promise<void>((resolve) => {
      resumeDispose = resolve;
    });
    const disposeSpy = vi
      .spyOn(DraftPodGuestAdapter.prototype, "dispose")
      .mockImplementationOnce(async function (this: DraftPodGuestAdapter, options) {
        await paused;
        return realDispose.call(this, options);
      });
    net.plan.push(async () => {
      throw new Error("Failed to connect: Could not connect to peer OWN");
    });
    const failing = useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "OWN", displayName: "A" });
    try {
      await vi.waitFor(() => expect(disposeSpy).toHaveBeenCalledTimes(1));
      await useMultiplayerDraftStore.getState().leave(true);
      useConnectivityStore.setState({ forcedOffline: true });

      resumeDispose();
      await expect(failing).resolves.toEqual({ status: "superseded" });
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle", error: null });
    } finally {
      resumeDispose();
      disposeSpy.mockRestore();
    }
  });

  it("host: does not write the offline error over a leave that landed while the failed host was disposing its adapter", async () => {
    let resumeDispose!: () => void;
    hosts.nextDispose.push(() => new Promise<void>((resolve) => {
      resumeDispose = resolve;
    }));
    hosts.nextInitialize.push(async () => {
      throw new Error("host signaling failed");
    });
    const hosting = useMultiplayerDraftStore.getState().hostDraft(hostConfig);
    try {
      await vi.waitFor(() => expect(hosts.instances[0]?.dispose).toHaveBeenCalledTimes(1));
      await useMultiplayerDraftStore.getState().leave(true);
      useConnectivityStore.setState({ forcedOffline: true });

      resumeDispose();
      await expect(hosting).resolves.toEqual({ status: "superseded" });
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle", error: null });
    } finally {
      resumeDispose();
    }
  });

  it("does not tear down a session opened while a leave is still awaiting the host's leave acknowledgement", async () => {
    let releaseLeave!: () => void;
    guests.nextLeave.push(() => new Promise<void>((resolve) => {
      releaseLeave = resolve;
    }));
    await expect(
      useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "OWN", displayName: "A" }),
    ).resolves.toEqual({ status: "opened" });

    const leaving = useMultiplayerDraftStore.getState().leave(false);
    try {
      await vi.waitFor(() => expect(guests.instances[0]!.leave).toHaveBeenCalledTimes(1));

      await expect(
        useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "NEWER", displayName: "B" }),
      ).resolves.toEqual({ status: "opened" });
      const before = useMultiplayerDraftStore.getState();
      const snapshot = { role: before.role, phase: before.phase, error: before.error };
      expect(snapshot).toEqual({ role: "guest", phase: "lobby", error: null });

      releaseLeave();
      await leaving;

      const after = useMultiplayerDraftStore.getState();
      expect({ role: after.role, phase: after.phase, error: after.error }).toEqual(snapshot);
      expect(guests.instances[1]!.dispose).not.toHaveBeenCalled();

      // A fence placed only right before the final `set` would still let the
      // stale `leave` call `beginDraftLifecycle()`, bumping the generation the
      // newer session's own event listener checks against and silently
      // dropping this event.
      guests.instances[1]!.emit({ type: "kicked", reason: "test kick" });
      expect(useMultiplayerDraftStore.getState().phase).toBe("kicked");
    } finally {
      releaseLeave();
    }
  });

  it("a retired guest's terminal route cannot clear a newer installed owner", async () => {
    const route = new AbortController();
    const store = useMultiplayerDraftStore.getState();
    await expect(store.joinDraft({
      kind: "new", roomCode: "FIRST", displayName: "First", signal: route.signal,
    })).resolves.toEqual({ status: "opened" });
    guests.instances[0]!.emit({ type: "hostLeft", reason: "Coordinator ended the draft" });
    expect(useMultiplayerDraftStore.getState()).toMatchObject({ phase: "hostLeft", error: "Coordinator ended the draft" });
    expect(guests.instances[0]!.dispose).toHaveBeenCalledOnce();
    await expect(store.resumeDraft()).resolves.toBe("absent");

    await expect(store.joinDraft({
      kind: "new", roomCode: "NEXTD", displayName: "Next",
    })).resolves.toEqual({ status: "opened" });
    route.abort();
    expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "guest", phase: "lobby", error: null });
    expect(guests.instances[1]!.dispose).not.toHaveBeenCalled();
  });

  it("resumeDraft reports failed when its own reconnect fails", async () => {
    const locator = { roomCode: "OLD", displayName: "A", hostPeerId: "phase2-OLD", timestamp: 1 };
    persist.inspectActiveDraftGuest.mockReturnValue({ type: "present", meta: locator, capture: locator });
    persist.loadDraftGuestSession.mockResolvedValue({ draftToken: "tok" });
    guests.nextInitialize.push(async () => {
      throw new Error("handshake refused");
    });
    const outcome = await useMultiplayerDraftStore.getState().resumeDraft();
    expect(outcome).toBe("failed");
    expect(guests.instances).toHaveLength(1);
  });

  it("resumeDraft reports superseded when its reconnect is superseded", async () => {
    const locator = { roomCode: "OLD", displayName: "A", hostPeerId: "phase2-OLD", timestamp: 1 };
    persist.inspectActiveDraftGuest.mockReturnValue({ type: "present", meta: locator, capture: locator });
    persist.loadDraftGuestSession.mockResolvedValue({ draftToken: "tok" });
    const stale = gateNextJoin();
    const resuming = useMultiplayerDraftStore.getState().resumeDraft();
    let outcome: Awaited<typeof resuming>;
    let snapshot: Pick<ReturnType<typeof useMultiplayerDraftStore.getState>, "role" | "phase" | "error">;
    try {
      await vi.waitFor(() => expect(net.joinRoom).toHaveBeenCalledTimes(1));
      await useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "NEWER", displayName: "B" });
      useConnectivityStore.setState({ forcedOffline: true });
      const before = useMultiplayerDraftStore.getState();
      snapshot = { role: before.role, phase: before.phase, error: before.error };
      stale.release();
      outcome = await resuming;
    } finally {
      stale.release();
    }
    const after = useMultiplayerDraftStore.getState();
    expect(outcome).toBe("superseded");
    expect({ role: after.role, phase: after.phase, error: after.error }).toEqual(snapshot);
  });

  it("a leave beside an installed host ends a guest resume still reading its seat", async () => {
    await expect(useMultiplayerDraftStore.getState().hostDraft(hostConfig)).resolves.toEqual({ status: "opened" });
    persist.inspectActiveDraftGuest.mockReturnValue({ type: "present", meta: savedSeat, capture: savedSeat });
    const read = held<{ draftToken: string }>();
    persist.loadDraftGuestSession.mockImplementationOnce(() => read.promise);
    const resuming = useMultiplayerDraftStore.getState().resumeDraft();
    // Reach: the resume is reading its seat.
    await vi.waitFor(() => expect(persist.loadDraftGuestSession).toHaveBeenCalledTimes(1));

    await useMultiplayerDraftStore.getState().leave(false);
    read.resolve({ draftToken: "tok" });

    await expect(resuming).resolves.toBe("superseded");
    expect(net.joinRoom).not.toHaveBeenCalled();
    expect(guests.instances).toHaveLength(0);
    expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle" });
  });

  describe("a leave whose owner ends or is overtaken while it waits", () => {
    let unhandled: unknown[];
    const onUnhandled = (reason: unknown) => {
      unhandled.push(reason);
    };
    beforeEach(() => {
      unhandled = [];
      process.on("unhandledRejection", onUnhandled);
    });
    afterEach(() => {
      process.off("unhandledRejection", onUnhandled);
    });

    /** Guest A joined, and its leave parked on the host's acknowledgement, which the test rejects later. */
    async function parkGuestLeave(signal?: AbortSignal) {
      const answer = held();
      guests.nextLeave.push(() => answer.promise);
      await expect(useMultiplayerDraftStore.getState().joinDraft({
        kind: "new", roomCode: "OWN", displayName: "A", signal,
      })).resolves.toEqual({ status: "opened" });
      const leaving = useMultiplayerDraftStore.getState().leave(false);
      const leave = track(leaving);
      // Reach: the leave reached the host's acknowledgement.
      await vi.waitFor(() => expect(guests.instances[0]!.leave).toHaveBeenCalledTimes(1));
      return { answer, leave };
    }

    it("a guest leave waiting for its host's answer settles when a recovered host takes over", async () => {
      const { answer, leave } = await parkGuestLeave();
      let commits = 0;
      hosts.nextInitialize.push(async (config, installation) => {
        await driveHostInstallation(config, installation);
        commits++;
      });

      storeLocatorOf("REC-POD");
      await expect(useMultiplayerDraftStore.getState().resumeHostedDraft(recoveryOf("REC-POD"))).resolves.toBe("resumed");
      await flush();
      // Reach: the recovery's transaction committed once, on the one host built.
      expect(commits).toBe(1);
      expect(hosts.instances).toHaveLength(1);
      expect(leave.state()).toBe("resolved");

      answer.reject(new Error(LEAVE_UNACKNOWLEDGED));
      await flush();
      expect(leave.state()).toBe("resolved");
      expect(unhandled).toEqual([]);
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", hostPersistenceId: "REC-POD" });
      hosts.instances[0]!.emit({ type: "statusChanged", status: "lobby" });
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", phase: "lobby" });
    });

    it("a guest leave waiting for its host's answer settles when a newer join takes over", async () => {
      const { answer, leave } = await parkGuestLeave();

      await expect(useMultiplayerDraftStore.getState().joinDraft({
        kind: "new", roomCode: "NEWER", displayName: "B",
      })).resolves.toEqual({ status: "opened" });
      await flush();
      expect(leave.state()).toBe("resolved");

      answer.reject(new Error(LEAVE_UNACKNOWLEDGED));
      await flush();
      expect(leave.state()).toBe("resolved");
      expect(unhandled).toEqual([]);
      guests.instances[1]!.emit({ type: "kicked", reason: "test kick" });
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "guest", phase: "kicked" });
    });

    it("a leave answered while its owner is still installed rejects as it did", async () => {
      const { answer, leave } = await parkGuestLeave();

      answer.reject(new Error(LEAVE_UNACKNOWLEDGED));
      await flush();
      expect(leave.state()).toBe("rejected");
      expect(String(leave.error())).toContain(LEAVE_UNACKNOWLEDGED);
    });

    it("a guest leave waiting for its host's answer keeps waiting when its route ends, and rejects as it did", async () => {
      const route = new AbortController();
      const { answer, leave } = await parkGuestLeave(route.signal);

      route.abort();
      await flush();
      // Reach: the route's end detached the guest and ended its transport.
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle" });
      expect(guests.instances[0]!.dispose).toHaveBeenCalledTimes(1);
      expect(leave.state()).toBe("pending");

      answer.reject(new Error(LEAVE_UNACKNOWLEDGED));
      await flush();
      expect(leave.state()).toBe("rejected");
      expect(String(leave.error())).toContain(LEAVE_UNACKNOWLEDGED);
    });
  });

  it.each([
    ["host", "is over"],
    ["guest", "is acknowledged"],
    ["guest", "is not acknowledged"],
  ] as const)("settles a %s's leave that a start overtook while it waited for its end, once that start gave up and the end %s", async (seat, end) => {
    const store = () => useMultiplayerDraftStore.getState();
    const ending = held();
    if (seat === "host") hosts.nextDispose.push(() => ending.promise);
    else guests.nextLeave.push(() => ending.promise);
    await expect(seat === "host"
      ? store().hostDraft({ ...hostConfig, persistenceId: "A-POD" })
      : store().joinDraft({ kind: "new", roomCode: "OWN", displayName: "A" })).resolves.toEqual({ status: "opened" });
    const leave = track(store().leave(false));
    await vi.waitFor(() => expect(seat === "host" ? hosts.instances[0]!.dispose : guests.instances[0]!.leave).toHaveBeenCalledTimes(1));

    // A recovery takes its installation turn beside the owner that is ending.
    const turn = held();
    let entered = false;
    hosts.nextInitialize.push(async (_config, installation) => {
      const release = await installation.enter();
      entered = true;
      await turn.promise;
      release();
      throw new Error("Draft host installation superseded");
    });
    const recovering = store().resumeHostedDraft(recoveryOf("R-POD"));
    await vi.waitFor(() => expect(entered).toBe(true));
    const controller = new AbortController();
    const starting = store().hostDraft({ ...hostConfig, persistenceId: "C-POD", signal: controller.signal });
    await flush();
    expect(leave.state()).toBe("resolved");
    controller.abort();
    turn.resolve();
    await expect(recovering).resolves.toBe("superseded");
    await expect(starting).resolves.toEqual({ status: "superseded" });
    await flush();
    // Reach: the start has given up, and the owner is installed until its end is over.
    expect(store().role).toBe(seat);
    expect(currentOwnerResumeOutcome()).toBe("ending");

    if (end === "is not acknowledged") {
      ending.reject(new Error(LEAVE_UNACKNOWLEDGED));
      await flush();
      // The seat is kept, as after any leave its host did not acknowledge.
      expect(store().role).toBe("guest");
      expect(currentOwnerResumeOutcome()).toBe("resumed");
      return;
    }
    ending.resolve();
    await flush();
    expect(store()).toMatchObject({ role: null, phase: "idle" });
    expect(currentOwnerResumeOutcome()).toBe("resumed");
    if (seat === "host") expect(hosts.instances[0]!.dispose).toHaveBeenCalledTimes(1);
    else expect(guests.instances[0]!.leave).toHaveBeenCalledTimes(1);
  });

  it.each([
    ["a start that gives up", false],
    ["a reset", true],
  ] as const)("ends a guest whose leave, with a room to clean up, was acknowledged after it was overtaken by %s", async (_overtaken, resets) => {
    const store = () => useMultiplayerDraftStore.getState();
    const room = { capabilityId: "capability", gameId: "draft-match-1", lifetime: "lifetime" };
    const ending = held();
    guests.nextLeave.push(() => ending.promise);
    await expect(store().joinDraft({ kind: "new", roomCode: "OWN", displayName: "A" })).resolves.toEqual({ status: "opened" });
    const leave = track(store().leave(false, room));
    await vi.waitFor(() => expect(guests.instances[0]!.leave).toHaveBeenCalledTimes(1));
    if (resets) {
      store().reset();
      ending.resolve();
      await flush();
    } else {
      const turn = held();
      hosts.nextInitialize.push(async (_config, installation) => {
        const release = await installation.enter();
        await turn.promise;
        release();
        throw new Error("Draft host installation superseded");
      });
      const recovering = store().resumeHostedDraft(recoveryOf("R-POD"));
      await flush();
      const controller = new AbortController();
      const starting = store().hostDraft({ ...hostConfig, persistenceId: "C-POD", signal: controller.signal });
      ending.resolve();
      await flush();
      // Reach: the seat has ended, and stays installed while the start waits.
      expect(store().role).toBe("guest");
      expect(currentOwnerResumeOutcome()).toBe("ending");
      controller.abort();
      turn.resolve();
      await recovering;
      await expect(starting).resolves.toEqual({ status: "superseded" });
      await flush();
    }
    expect(leave.state()).toBe("resolved");
    expect(store()).toMatchObject({ role: null, phase: "idle" });
    // No owner is left that a further leave would find ended.
    await expect(store().leave(false, room)).resolves.toBeUndefined();
    expect(guests.instances[0]!.leave).toHaveBeenCalledTimes(1);
  });

  describe("a guest whose connection settles under a start that has not replaced it", () => {
    const store = () => useMultiplayerDraftStore.getState();
    const capture = { ...savedSeat, capabilityId: "capability" };
    const room = { capabilityId: "capability", gameId: "draft-match-1", lifetime: "lifetime" };
    /** Lets everything the test holds go, so a failed row does not hold up the next one. */
    let letGo = () => {};
    afterEach(() => letGo());

    /**
     * A saved seat reconnects, a recovery holds its installation, the seat's
     * Leave with its match room waits for that, and a host start overtakes the
     * Leave. The connection has admitted the seat but has not settled.
     */
    async function overtakeLeaveOfConnectingGuest() {
      persist.inspectActiveDraftGuest.mockReturnValue({ type: "present", meta: capture, capture });
      persist.loadDraftGuestSession.mockResolvedValue({ draftToken: "tok", capabilityId: "capability", seatIndex: 2 });
      persist.loadDraftRoomLaunch.mockResolvedValue({ roomAdmission: { binding: { lifetime: "lifetime" } } });
      const connecting = held();
      guests.nextInitialize.push(() => connecting.promise);
      const resuming = store().resumeDraft();
      await vi.waitFor(() => expect(guests.instances).toHaveLength(1));
      const guest = guests.instances[0]!;
      guest.seat.token = "tok";
      guest.emit({ type: "reconnected", seatIndex: 2 });

      const turn = held();
      hosts.nextInitialize.push(async (_config, installation) => {
        const release = await installation.enter();
        await turn.promise;
        release();
        throw new Error("Draft host installation superseded");
      });
      const recovering = store().resumeHostedDraft(recoveryOf("R-POD"));
      await flush();
      const leave = track(store().leave(false, room));
      await flush();
      // Reach: the Leave has checked its room and waits for the installation.
      expect(persist.loadDraftRoomLaunch).toHaveBeenCalledTimes(1);
      expect(leave.state()).toBe("pending");
      const controller = new AbortController();
      const starting = store().hostDraft({ ...hostConfig, persistenceId: "C-POD", signal: controller.signal });
      await flush();
      expect(leave.state()).toBe("resolved");
      letGo = () => {
        controller.abort();
        connecting.resolve();
        turn.resolve();
      };
      const letStartGoOn = async () => {
        turn.resolve();
        await recovering;
        const outcome = await starting;
        await flush();
        return outcome;
      };
      const cancelStart = async () => {
        controller.abort();
        expect(await letStartGoOn()).toEqual({ status: "superseded" });
      };
      return { guest, connecting, resuming, letStartGoOn, cancelStart };
    }

    it("sends the Leave over that connection once the start gives up, and cleans the room up", async () => {
      const { guest, connecting, resuming, cancelStart } = await overtakeLeaveOfConnectingGuest();
      connecting.resolve();
      await expect(resuming).resolves.toBe("superseded");
      await flush();
      expect(guest.dispose).not.toHaveBeenCalled();
      expect(guest.leave).not.toHaveBeenCalled();
      expect(persist.clearDraftRoomLaunch).not.toHaveBeenCalled();

      await cancelStart();

      expect(guest.leave).toHaveBeenCalledTimes(1);
      expect(persist.clearDraftRoomLaunch).toHaveBeenCalledExactlyOnceWith(room, room.gameId, room.lifetime);
      expect(store()).toMatchObject({ role: null, phase: "idle" });
    });

    it("keeps the seat and its room when the host does not acknowledge that Leave, and a further Leave ends both", async () => {
      const { guest, connecting, cancelStart } = await overtakeLeaveOfConnectingGuest();
      guest.leave.mockRejectedValueOnce(new Error(LEAVE_UNACKNOWLEDGED));
      connecting.resolve();
      await cancelStart();

      expect(guest.leave).toHaveBeenCalledTimes(1);
      expect(persist.clearDraftRoomLaunch).not.toHaveBeenCalled();
      expect(guest.dispose).not.toHaveBeenCalled();
      expect(store()).toMatchObject({ role: "guest", phase: "lobby" });
      expect(currentOwnerResumeOutcome()).toBe("resumed");

      await store().leave(false, room);
      expect(guest.leave).toHaveBeenCalledTimes(2);
      expect(persist.clearDraftRoomLaunch).toHaveBeenCalledTimes(1);
      expect(store()).toMatchObject({ role: null, phase: "idle" });
    });

    it("leaves the seat usable when the start gave up before the connection could carry the Leave", async () => {
      const { guest, connecting, cancelStart } = await overtakeLeaveOfConnectingGuest();
      guest.seat.noLeaveSession = true;
      await cancelStart();
      expect(guest.leave).not.toHaveBeenCalled();
      expect(persist.clearDraftRoomLaunch).not.toHaveBeenCalled();

      guest.seat.noLeaveSession = false;
      connecting.resolve();
      await flush();
      expect(guest.dispose).not.toHaveBeenCalled();
      expect(store()).toMatchObject({ role: "guest", phase: "lobby" });
      await store().leave(false, room);
      expect(guest.leave).toHaveBeenCalledTimes(1);
      expect(persist.clearDraftRoomLaunch).toHaveBeenCalledTimes(1);
    });

    it("keeps the saved seat and its room when the connection fails, so a reconnected seat can be left", async () => {
      const { guest, connecting, cancelStart } = await overtakeLeaveOfConnectingGuest();
      connecting.reject(new Error("handshake refused"));
      await flush();
      expect(guest.dispose).toHaveBeenCalledTimes(1);
      await cancelStart();
      expect(guest.leave).not.toHaveBeenCalled();
      expect(persist.clearDraftRoomLaunch).not.toHaveBeenCalled();
      expect(persist.clearActiveDraftGuestIfCurrent).not.toHaveBeenCalled();
      expect(store()).toMatchObject({ role: null, phase: "idle" });

      await expect(store().resumeDraft()).resolves.toBe("resumed");
      const reconnected = guests.instances[1]!;
      reconnected.seat.token = "tok";
      reconnected.emit({ type: "reconnected", seatIndex: 2 });
      await store().leave(false, room);
      expect(reconnected.leave).toHaveBeenCalledTimes(1);
      expect(persist.clearDraftRoomLaunch).toHaveBeenCalledTimes(1);
      expect(store()).toMatchObject({ role: null, phase: "idle" });
    });

    it("detaches the seat when its own attempt is cancelled while the start waits", async () => {
      const connecting = held();
      const attempt = new AbortController();
      const route = new AbortController();
      guests.nextInitialize.push(() => connecting.promise);
      const joining = store().joinDraft(
        { kind: "new", roomCode: "OWN", displayName: "A", signal: attempt.signal },
        { ownerSignal: route.signal },
      );
      await vi.waitFor(() => expect(guests.instances).toHaveLength(1));
      const turn = held();
      hosts.nextInitialize.push(async (_config, installation) => {
        const release = await installation.enter();
        await turn.promise;
        release();
        throw new Error("Draft host installation superseded");
      });
      const recovering = store().resumeHostedDraft(recoveryOf("R-POD"));
      await flush();
      const controller = new AbortController();
      const starting = store().hostDraft({ ...hostConfig, persistenceId: "C-POD", signal: controller.signal });
      await flush();
      attempt.abort();
      connecting.reject(new DOMException("Aborted", "AbortError"));
      await joining;
      controller.abort();
      turn.resolve();
      await Promise.all([starting, recovering]);
      expect(guests.instances[0]!.dispose).toHaveBeenCalledTimes(1);
      expect(store()).toMatchObject({ role: null, phase: "idle" });
    });

    it("sends a Leave that a reset overtook as well over that connection", async () => {
      const { guest, connecting, letStartGoOn } = await overtakeLeaveOfConnectingGuest();
      store().reset();
      connecting.resolve();
      await flush();
      expect(guest.dispose).not.toHaveBeenCalled();

      await expect(letStartGoOn()).resolves.toEqual({ status: "superseded" });

      expect(guest.leave).toHaveBeenCalledTimes(1);
      expect(persist.clearDraftRoomLaunch).toHaveBeenCalledTimes(1);
      expect(store()).toMatchObject({ role: null, phase: "idle" });
    });

    it("closes the connection without a Leave when the start goes on", async () => {
      const { guest, connecting, letStartGoOn } = await overtakeLeaveOfConnectingGuest();
      connecting.resolve();
      await flush();
      expect(guest.dispose).not.toHaveBeenCalled();

      await expect(letStartGoOn()).resolves.toEqual({ status: "opened" });

      expect(guest.dispose).toHaveBeenCalledTimes(1);
      expect(guest.leave).not.toHaveBeenCalled();
      expect(persist.clearDraftRoomLaunch).not.toHaveBeenCalled();
      expect(store()).toMatchObject({ role: "host", hostPersistenceId: "C-POD" });
    });
  });

  it("a reset during a guest's connection closes it and leaves no seat behind", async () => {
    const store = () => useMultiplayerDraftStore.getState();
    const connecting = held();
    guests.nextInitialize.push(() => connecting.promise);
    const joining = store().joinDraft({ kind: "new", roomCode: "OWN", displayName: "A" });
    await vi.waitFor(() => expect(guests.instances).toHaveLength(1));
    store().reset();
    connecting.resolve();
    await expect(joining).resolves.toEqual({ status: "superseded" });
    expect(guests.instances[0]!.dispose).toHaveBeenCalledTimes(1);
    expect(store()).toMatchObject({ role: null, phase: "idle" });
    await expect(store().leave(false, { capabilityId: "capability", gameId: "draft-match-1", lifetime: "lifetime" }))
      .resolves.toBeUndefined();
    expect(guests.instances[0]!.leave).not.toHaveBeenCalled();
  });

  describe("a guest adapter's answer to a Leave with a room to clean up", () => {
    const cleanup = { preserveRecovery: false, onDisconnected: "retain" } as const;
    async function connected() {
      const adapter = new DraftPodGuestAdapter();
      await adapter.initialize({ kind: "new", roomCode: "OWN", displayName: "A" });
      return { adapter, guest: guests.instances[0]! };
    }

    it("repeats an acknowledged Leave's outcome without sending it again", async () => {
      const { adapter, guest } = await connected();
      await expect(adapter.dispose(cleanup)).resolves.toBe("acknowledged");
      await expect(adapter.dispose(cleanup)).resolves.toBe("acknowledged");
      expect(guest.leave).toHaveBeenCalledTimes(1);
    });

    it("says disconnected after only its transport was closed", async () => {
      const { adapter, guest } = await connected();
      await expect(adapter.dispose()).resolves.toBe("disposed");
      await expect(adapter.dispose(cleanup)).resolves.toBe("disconnected");
      expect(guest.leave).not.toHaveBeenCalled();
    });

    it("says disconnected when its transport was closed while a Leave waited, and that Leave then failed", async () => {
      const ending = held();
      guests.nextLeave.push(() => ending.promise);
      const { adapter } = await connected();
      const leaving = track(adapter.dispose(cleanup));
      await adapter.dispose();
      ending.reject(new Error(LEAVE_UNACKNOWLEDGED));
      await flush();
      expect(leaving.state()).toBe("rejected");
      await expect(adapter.dispose(cleanup)).resolves.toBe("disconnected");
    });

    it("says terminal at once for a seat the host revoked", async () => {
      const { adapter, guest } = await connected();
      guest.seat.revoked = true;
      await expect(adapter.dispose(cleanup)).resolves.toBe("terminal");
      expect(guest.leave).not.toHaveBeenCalled();
    });

    it("says terminal after the host revoked the seat, also once its transport was closed", async () => {
      const { adapter, guest } = await connected();
      guest.seat.revoked = true;
      await expect(adapter.dispose()).resolves.toBe("disposed");
      await expect(adapter.dispose(cleanup)).resolves.toBe("terminal");
      expect(guest.leave).not.toHaveBeenCalled();
    });
  });

  it("a host leave waiting for its teardown keeps waiting after a concurrent recovery's restore fails", async () => {
    const teardown = held();
    hosts.nextDispose.push(() => teardown.promise);
    await expect(useMultiplayerDraftStore.getState().hostDraft({ ...hostConfig, persistenceId: "A-POD" }))
      .resolves.toEqual({ status: "opened" });

    const restore = held();
    let entered = false;
    hosts.nextInitialize.push(async (_config, installation) => {
      const release = await installation.enter();
      try {
        entered = true;
        await restore.promise;
        throw new Error("Invalid draft snapshot: restore refused");
      } finally {
        release();
      }
    });
    const recovering = useMultiplayerDraftStore.getState().resumeHostedDraft(recoveryOf("R-POD"));
    const recovery = track(recovering);
    // Reach: the recovery entered its installation turn beside host A.
    await vi.waitFor(() => expect(entered).toBe(true));

    const leave = track(useMultiplayerDraftStore.getState().leave(false));
    await flush();
    expect(hosts.instances[0]!.dispose).not.toHaveBeenCalled();

    restore.resolve();
    await vi.waitFor(() => expect(hosts.instances[0]!.dispose).toHaveBeenCalledTimes(1));
    await flush();
    expect(hosts.instances).toHaveLength(2);
    expect(hosts.instances[1]!.dispose).toHaveBeenCalledTimes(1);
    expect(leave.state()).toBe("pending");

    teardown.resolve();
    await flush();
    expect(leave.state()).toBe("resolved");
    expect(recovery.state()).toBe("resolved");
    await expect(recovering).resolves.toBe("superseded");
  });

  it.each(["hostDraft", "joinDraft"] as const)(
    "%s: a start superseded by a recovery while it waits for its predecessor's teardown publishes nothing and builds nothing",
    async (start) => {
      const teardownA = held();
      hosts.nextDispose.push(() => teardownA.promise);
      await expect(useMultiplayerDraftStore.getState().hostDraft({ ...hostConfig, persistenceId: "A-POD" }))
        .resolves.toEqual({ status: "opened" });
      const starting = start === "hostDraft"
        ? useMultiplayerDraftStore.getState().hostDraft(hostConfig)
        : useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "BJOIN", displayName: "B" });
      // Reach: B retired A and waits for its teardown.
      await vi.waitFor(() => expect(hosts.instances[0]!.dispose).toHaveBeenCalledTimes(1));

      const restoreC = held();
      let commits = 0;
      let initializing = false;
      hosts.nextInitialize.push(async (config, installation) => {
        initializing = true;
        await restoreC.promise;
        await driveHostInstallation(config, installation);
        commits++;
      });
      storeLocatorOf("C-POD");
      const recovering = useMultiplayerDraftStore.getState().resumeHostedDraft(recoveryOf("C-POD"));
      // Reach: C built its provisional host right after its sweep, before A's release.
      await vi.waitFor(() => expect(hosts.instances).toHaveLength(2));
      await vi.waitFor(() => expect(initializing).toBe(true));

      // C stays held from here on, so every publication recorded belongs to
      // the superseded start.
      const published: Pick<ReturnType<typeof useMultiplayerDraftStore.getState>, "role" | "phase">[] = [];
      const unsubscribe = useMultiplayerDraftStore.subscribe(({ role, phase }) => {
        published.push({ role, phase });
      });
      try {
        teardownA.resolve();
        await expect(starting).resolves.toEqual({ status: "superseded" });
      } finally {
        unsubscribe();
      }
      // Reach: the superseded start's own reset was recorded.
      expect(published).toContainEqual({ role: null, phase: "idle" });
      expect(published.filter(({ phase }) => phase === "connecting")).toEqual([]);
      expect(commits).toBe(0);
      expect(hosts.instances).toHaveLength(2);
      expect(guests.instances).toHaveLength(0);
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle" });

      restoreC.resolve();
      await expect(recovering).resolves.toBe("resumed");
      expect(commits).toBe(1);
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", hostPersistenceId: "C-POD" });
    },
  );

  it.each([
    ["a guest resume that finds no seat leaves a waiting host start to open", "no seat"],
    ["a guest resume whose saved seat is invalid leaves a waiting host start to open", "invalid seat"],
    ["a guest resume whose saved seat has expired leaves a waiting host start to open", "expired seat"],
    ["a guest resume whose seat read fails leaves a waiting host start to open", "seat read fails"],
    ["a host recovery no longer current at entry leaves a waiting host start to open", "recovery not current"],
    ["a host recovery whose saved session is refused leaves a waiting host start to open", "recovery refused"],
  ] as const)("%s", async (_title, leg) => {
    const teardownA = held();
    hosts.nextDispose.push(() => teardownA.promise);
    await expect(useMultiplayerDraftStore.getState().hostDraft(hostConfig)).resolves.toEqual({ status: "opened" });
    const starting = useMultiplayerDraftStore.getState().hostDraft(hostConfig);
    // Reach: B retired A and waits for its teardown.
    await vi.waitFor(() => expect(hosts.instances[0]!.dispose).toHaveBeenCalledTimes(1));

    let outcome: string;
    switch (leg) {
      case "no seat":
        persist.inspectActiveDraftGuest.mockReturnValue({ type: "absent" });
        outcome = await useMultiplayerDraftStore.getState().resumeDraft();
        expect(outcome).toBe("absent");
        break;
      case "invalid seat":
        persist.inspectActiveDraftGuest.mockReturnValue({ type: "invalid", capture: null });
        outcome = await useMultiplayerDraftStore.getState().resumeDraft();
        expect(outcome).toBe("invalid");
        break;
      case "expired seat":
        persist.inspectActiveDraftGuest.mockReturnValue({ type: "present", meta: savedSeat, capture: savedSeat });
        persist.loadDraftGuestSession.mockResolvedValueOnce(null);
        outcome = await useMultiplayerDraftStore.getState().resumeDraft();
        expect(outcome).toBe("invalid");
        break;
      case "seat read fails":
        persist.inspectActiveDraftGuest.mockReturnValue({ type: "present", meta: savedSeat, capture: savedSeat });
        persist.loadDraftGuestSession.mockRejectedValueOnce(new Error("storage unavailable"));
        outcome = await useMultiplayerDraftStore.getState().resumeDraft();
        expect(outcome).toBe("failed");
        break;
      case "recovery not current":
        outcome = await useMultiplayerDraftStore.getState().resumeHostedDraft(recoveryOf("R-POD", () => false));
        expect(outcome).toBe("superseded");
        break;
      case "recovery refused":
        hosts.preflight = { type: "incompatible" };
        outcome = await useMultiplayerDraftStore.getState().resumeHostedDraft(recoveryOf("R-POD"));
        expect(outcome).toBe("incompatible");
        break;
    }
    // Reach: each resume leg read the saved pointer, and the expired-seat and
    // read-fails legs read the seat itself.
    if (leg !== "recovery not current" && leg !== "recovery refused") {
      expect(persist.inspectActiveDraftGuest).toHaveBeenCalled();
    }
    expect(persist.loadDraftGuestSession).toHaveBeenCalledTimes(
      leg === "expired seat" || leg === "seat read fails" ? 1 : 0,
    );

    teardownA.resolve();
    await expect(starting).resolves.toEqual({ status: "opened" });
    expect(hosts.instances).toHaveLength(2);
    expect(useMultiplayerDraftStore.getState().role).toBe("host");
  });

  it("a host recovery that finds its host already installed leaves a guest resume reading its seat to resume", async () => {
    await expect(useMultiplayerDraftStore.getState().hostDraft({ ...hostConfig, persistenceId: "P-POD" }))
      .resolves.toEqual({ status: "opened" });
    persist.inspectActiveDraftGuest.mockReturnValue({ type: "present", meta: savedSeat, capture: savedSeat });
    const read = held<{ draftToken: string }>();
    persist.loadDraftGuestSession.mockImplementationOnce(() => read.promise);
    const resuming = useMultiplayerDraftStore.getState().resumeDraft();
    // Reach: the resume is reading its seat.
    await vi.waitFor(() => expect(persist.loadDraftGuestSession).toHaveBeenCalledTimes(1));

    await expect(useMultiplayerDraftStore.getState().resumeHostedDraft(recoveryOf("P-POD"))).resolves.toBe("resumed");
    // Reach: the recovery built no host, so its outcome came from the already-installed return.
    expect(hosts.instances).toHaveLength(1);

    read.resolve({ draftToken: "tok" });
    await expect(resuming).resolves.toBe("resumed");
    expect(guests.instances).toHaveLength(1);
    expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "guest", phase: "lobby" });
  });

  it.each(["hostDraft", "joinDraft", "hostDraft while offline", "joinDraft while offline"] as const)(
    "an already-cancelled %s changes nothing",
    async (call) => {
      await expect(useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "OWN", displayName: "A" }))
        .resolves.toEqual({ status: "opened" });
      // Reach: a guest is seated before the cancelled call.
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "guest", transport: "p2p", phase: "lobby" });
      if (call.endsWith("while offline")) useConnectivityStore.setState({ forcedOffline: true });
      const published = () => {
        const state = useMultiplayerDraftStore.getState();
        return { role: state.role, transport: state.transport, phase: state.phase, error: state.error };
      };
      const before = published();
      const cancelled = new AbortController();
      cancelled.abort();

      const outcome = call.startsWith("hostDraft")
        ? await useMultiplayerDraftStore.getState()
          .hostDraft({ ...hostConfig, persistenceId: "K-POD", signal: cancelled.signal })
        : await useMultiplayerDraftStore.getState()
          .joinDraft({ kind: "new", roomCode: "NEXT", displayName: "B", signal: cancelled.signal });
      expect(outcome).toEqual({ status: "superseded" });
      expect(guests.instances[0]!.dispose).not.toHaveBeenCalled();
      expect(hosts.instances).toHaveLength(0);
      expect(guests.instances).toHaveLength(1);
      expect(published()).toEqual(before);
    },
  );

  it("a reset during a host start's initialization ends it before it saves its pod", async () => {
    localStorage.clear();
    const initialize = held();
    let initializing = false;
    hosts.nextInitialize.push(async (config, installation) => {
      initializing = true;
      await initialize.promise;
      await driveHostInstallation(config, installation);
    });
    const hosting = useMultiplayerDraftStore.getState().hostDraft({ ...hostConfig, persistenceId: "R-POD" });
    try {
      // Reach: the host's initialize was entered while it is the published host.
      await vi.waitFor(() => expect(initializing).toBe(true));
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", phase: "connecting" });

      useMultiplayerDraftStore.getState().reset();
    } finally {
      initialize.resolve();
    }
    await expect(hosting).resolves.toEqual({ status: "superseded" });
    expect(inspectActiveDraftPod()).toEqual({ type: "absent" });
    expect(hosts.instances[0]!.dispose).toHaveBeenCalledTimes(1);
    expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle" });
  });

  it("a reset during a guest join's room join ends it", async () => {
    const room = gateNextJoin();
    const joining = useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "RESET", displayName: "A" });
    try {
      // Reach: the room join was entered while it is the published guest.
      await vi.waitFor(() => expect(net.joinRoom).toHaveBeenCalledTimes(1));
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "guest", phase: "connecting" });

      useMultiplayerDraftStore.getState().reset();
    } finally {
      room.release();
    }
    await expect(joining).resolves.toEqual({ status: "superseded" });
    expect(guests.instances).toHaveLength(1);
    expect(guests.instances[0]!.dispose).toHaveBeenCalled();
    expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle" });
  });

  it.each(["hostDraft", "joinDraft"] as const)(
    "a reset while a %s waits for its predecessor's teardown ends it before it installs anything",
    async (start) => {
      const teardownA = held();
      const teardown = track(teardownA.promise);
      hosts.nextDispose.push(() => teardownA.promise);
      await expect(useMultiplayerDraftStore.getState().hostDraft({ ...hostConfig, persistenceId: "A-POD" }))
        .resolves.toEqual({ status: "opened" });
      localStorage.clear();
      const starting = start === "hostDraft"
        ? useMultiplayerDraftStore.getState().hostDraft({ ...hostConfig, persistenceId: "B-POD" })
        : useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "BJOIN", displayName: "B" });
      const opening = track(starting);
      try {
        // Reach: B retired A and waits for its teardown.
        await vi.waitFor(() => expect(hosts.instances[0]!.dispose).toHaveBeenCalledTimes(1));

        useMultiplayerDraftStore.getState().reset();
        await flush();
        // Reach: the reset landed while B still waits for A's teardown.
        expect(teardown.state()).toBe("pending");
        expect(opening.state()).toBe("pending");
      } finally {
        teardownA.resolve();
      }

      await expect(starting).resolves.toEqual({ status: "superseded" });
      expect(hosts.instances).toHaveLength(1);
      expect(guests.instances).toHaveLength(0);
      expect(net.joinRoom).not.toHaveBeenCalled();
      expect(inspectActiveDraftPod()).toEqual({ type: "absent" });
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, transport: null, phase: "idle" });
    },
  );

  it.each(["succeeds", "fails"] as const)(
    "a reset while a recovered host restores its saved session ends the recovery when that restore %s",
    async (restoreOutcome) => {
      const restore = held();
      let entered = false;
      hosts.nextInitialize.push(async (config, installation) => {
        const release = await installation.enter();
        try {
          entered = true;
          await restore.promise;
          if (restoreOutcome === "fails") throw new Error("Invalid draft snapshot: restore refused");
          if (!installation.isPreparingCurrent()) throw new Error("Draft host installation superseded");
          const prepared = installation.prepare({
            roomCode: config.preferredRoomCode ?? "HOSTD",
            status: "lobby",
            view: null,
            workspaceState: null,
          });
          if (!installation.isPublishedCurrent(prepared.locator)) {
            throw new Error("Draft host installation publication superseded");
          }
          prepared.commit()();
        } finally {
          release();
        }
      });
      const recovering = useMultiplayerDraftStore.getState().resumeHostedDraft(recoveryOf("R-POD"));
      const recovery = track(recovering);
      let published: ReturnType<typeof useMultiplayerDraftStore.getState>;
      try {
        // Reach: the recovery entered its installation turn and is restoring.
        await vi.waitFor(() => expect(entered).toBe(true));

        useMultiplayerDraftStore.getState().reset();
        await flush();
        expect(recovery.state()).toBe("pending");
        published = useMultiplayerDraftStore.getState();
        // The reset's own generation, which the initial state's would not match.
        expect(published.interactionGeneration).toBeGreaterThan(0);
      } finally {
        restore.resolve();
      }

      await expect(recovering).resolves.toBe("superseded");
      expect(hosts.instances).toHaveLength(1);
      expect(hosts.instances[0]!.dispose).toHaveBeenCalledTimes(1);
      // Nothing is written over the state the reset published.
      expect(useMultiplayerDraftStore.getState()).toBe(published);
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle" });
    },
  );
});

describe("a route that waits out a host installation", () => {
  const OFFLINE_ERROR = "offline.startUnavailable";
  const store = () => useMultiplayerDraftStore.getState();
  const published = () => {
    const { role, transport, phase, error } = store();
    return { role, transport, phase, error };
  };

  beforeEach(() => {
    vi.clearAllMocks();
    net.plan = [];
    guests.instances = [];
    guests.nextInitialize = [];
    guests.nextLeave = [];
    hosts.instances = [];
    hosts.nextInitialize = [];
    hosts.nextDispose = [];
    hosts.preflight = { type: "admitted" };
    hosts.preflightGate = null;
    persist.inspectActiveDraftGuest.mockReturnValue({ type: "absent" });
    persist.loadDraftRoomLaunch.mockResolvedValue(null);
    net.joinRoom.mockImplementation((code: string, signal?: AbortSignal) => {
      const next = net.plan.shift();
      return next ? next(code, signal) : Promise.resolve(joinResult(code));
    });
  });

  afterEach(async () => {
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    await store().leave(true);
  });

  /** The next host's installation takes its turn and holds it until released; it then fails. */
  function holdNextInstallation(): { entered: () => boolean; release: () => void } {
    const gate = held();
    let entered = false;
    hosts.nextInitialize.push(async (_config, installation) => {
      const release = await installation.enter();
      try {
        entered = true;
        await gate.promise;
        throw new Error("held installation ended");
      } finally {
        release();
      }
    });
    return { entered: () => entered, release: () => gate.resolve() };
  }

  function startRoute(route: "hostDraft" | "joinDraft", signal: AbortSignal) {
    return route === "hostDraft"
      ? store().hostDraft({ ...hostConfig, persistenceId: "B-POD", signal })
      : store().joinDraft({ kind: "new", roomCode: "BJOIN", displayName: "B", signal });
  }

  /** Ends the waiting route's wait the way a test leg asks, before the held installation is released. */
  function endWait(how: "cancelled" | "offline", controller: AbortController): void {
    if (how === "cancelled") controller.abort();
    else useConnectivityStore.setState({ forcedOffline: true });
  }

  const legs = [
    ["hostDraft", "cancelled"],
    ["hostDraft", "offline"],
    ["joinDraft", "cancelled"],
    ["joinDraft", "offline"],
  ] as const;

  it.each(legs)(
    "a %s %s while it waits for a held installation leaves no host presentation behind",
    async (route, how) => {
      const first = holdNextInstallation();
      const hosting = store().hostDraft({ ...hostConfig, persistenceId: "A-POD" });
      await vi.waitFor(() => expect(first.entered()).toBe(true));
      // Reach: the held installation's host is the published session and no owner is installed.
      expect(published()).toMatchObject({ role: "host", phase: "connecting" });

      const controller = new AbortController();
      const starting = startRoute(route, controller.signal);
      const start = track(starting);
      await flush();
      // Reach: the route took the session over and waits for the installation's turn.
      expect(start.state()).toBe("pending");
      endWait(how, controller);
      first.release();

      await expect(hosting).resolves.toEqual({ status: "superseded" });
      await expect(starting).resolves.toEqual(
        how === "cancelled" ? { status: "superseded" } : { status: "failed", error: OFFLINE_ERROR },
      );
      expect(published()).toEqual({
        role: null,
        transport: null,
        phase: "idle",
        error: how === "cancelled" ? null : OFFLINE_ERROR,
      });
      expect(hosts.instances).toHaveLength(1);
      expect(guests.instances).toHaveLength(0);
    },
  );

  it.each(legs)(
    "a %s %s while it waits for a recovery's installation leaves the installed predecessor's session",
    async (route, how) => {
      await expect(store().hostDraft({ ...hostConfig, persistenceId: "A-POD" })).resolves.toEqual({ status: "opened" });
      const second = holdNextInstallation();
      const recovering = store().resumeHostedDraft(recoveryOf("C-POD"));
      await vi.waitFor(() => expect(second.entered()).toBe(true));

      const controller = new AbortController();
      const starting = startRoute(route, controller.signal);
      const start = track(starting);
      await flush();
      expect(start.state()).toBe("pending");
      endWait(how, controller);
      second.release();

      await expect(recovering).resolves.toBe("superseded");
      await expect(starting).resolves.toEqual(
        how === "cancelled" ? { status: "superseded" } : { status: "failed", error: OFFLINE_ERROR },
      );
      // The predecessor was never detached, so the session on screen is still its own.
      expect(published()).toMatchObject({ role: "host", transport: "p2p", phase: "lobby" });
      expect(store().hostPersistenceId).toBe("A-POD");
      expect(store().error).toBe(how === "cancelled" ? null : OFFLINE_ERROR);
      expect(hosts.instances[0]!.dispose).not.toHaveBeenCalled();
    },
  );

  it.each(["hostDraft", "joinDraft"] as const)(
    "a waiting %s that a newer route supersedes publishes nothing when its wait ends",
    async (route) => {
      const first = holdNextInstallation();
      const hosting = store().hostDraft({ ...hostConfig, persistenceId: "A-POD" });
      await vi.waitFor(() => expect(first.entered()).toBe(true));
      const superseded = startRoute(route, new AbortController().signal);
      const waiting = track(superseded);
      await flush();
      // Reach: the route waits for the held installation before the newer route starts.
      expect(waiting.state()).toBe("pending");
      const newer = store().joinDraft({ kind: "new", roomCode: "CJOIN", displayName: "C" });
      await flush();

      const sessions: Array<{ role: string | null; phase: string }> = [];
      const unsubscribe = useMultiplayerDraftStore.subscribe(({ role, phase }) => {
        sessions.push({ role, phase });
      });
      try {
        first.release();
        await expect(hosting).resolves.toEqual({ status: "superseded" });
        await expect(superseded).resolves.toEqual({ status: "superseded" });
        await expect(newer).resolves.toEqual({ status: "opened" });
      } finally {
        unsubscribe();
      }
      // Reach: the newer route's own publications were recorded.
      expect(sessions).toContainEqual({ role: "guest", phase: "connecting" });
      expect(sessions.filter(({ role }) => role === null)).toEqual([]);
      expect(published()).toMatchObject({ role: "guest", phase: "lobby" });
    },
  );

  it.each(["hostDraft", "joinDraft"] as const)(
    "a waiting %s that a reset ended publishes nothing when its wait ends",
    async (route) => {
      const first = holdNextInstallation();
      const hosting = store().hostDraft({ ...hostConfig, persistenceId: "A-POD" });
      await vi.waitFor(() => expect(first.entered()).toBe(true));
      const starting = startRoute(route, new AbortController().signal);
      const start = track(starting);
      await flush();
      expect(start.state()).toBe("pending");

      store().reset();
      expect(published()).toMatchObject({ role: null, phase: "idle" });
      const sessions: unknown[] = [];
      const unsubscribe = useMultiplayerDraftStore.subscribe((state) => {
        sessions.push(state);
      });
      try {
        first.release();
        await expect(hosting).resolves.toEqual({ status: "superseded" });
        await expect(starting).resolves.toEqual({ status: "superseded" });
      } finally {
        unsubscribe();
      }
      expect(sessions).toEqual([]);
      expect(guests.instances).toHaveLength(0);
    },
  );

  it.each(["hostDraft", "joinDraft"] as const)(
    "a waiting %s that a recovery's start ends while it waits leaves no host presentation",
    async (route) => {
      const first = holdNextInstallation();
      const hosting = store().hostDraft({ ...hostConfig, persistenceId: "A-POD" });
      await vi.waitFor(() => expect(first.entered()).toBe(true));
      const starting = startRoute(route, new AbortController().signal);
      const start = track(starting);
      await flush();
      expect(start.state()).toBe("pending");
      // The recovery begins to act, which ends the waiting route without moving the epoch;
      // it fails in its own installation, so it publishes nothing itself.
      hosts.nextInitialize.push(async () => {
        throw new Error("recovery installation failed");
      });
      const recovering = store().resumeHostedDraft(recoveryOf("C-POD"));
      await flush();
      first.release();

      await expect(hosting).resolves.toEqual({ status: "superseded" });
      await expect(recovering).resolves.toBe("initializationFailure");
      await expect(starting).resolves.toEqual({ status: "superseded" });
      expect(published()).toMatchObject({ role: null, phase: "idle" });
    },
  );
});

describe("a resume that a reset overtakes", () => {
  const store = () => useMultiplayerDraftStore.getState();
  const published = () => {
    const { role, transport, phase } = store();
    return { role, transport, phase };
  };

  beforeEach(() => {
    vi.clearAllMocks();
    net.plan = [];
    guests.instances = [];
    guests.nextInitialize = [];
    guests.nextLeave = [];
    hosts.instances = [];
    hosts.nextInitialize = [];
    hosts.nextDispose = [];
    hosts.preflight = { type: "admitted" };
    hosts.preflightGate = null;
    persist.inspectActiveDraftGuest.mockReturnValue({ type: "absent" });
    persist.loadDraftRoomLaunch.mockResolvedValue(null);
    net.joinRoom.mockImplementation((code: string, signal?: AbortSignal) => {
      const next = net.plan.shift();
      return next ? next(code, signal) : Promise.resolve(joinResult(code));
    });
  });

  afterEach(async () => {
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    await store().leave(true);
  });

  it.each([
    ["the recovery check", "a reset"],
    ["the recovery check", "nothing"],
    ["the wait for an earlier host's teardown", "a reset"],
    ["the wait for an earlier host's teardown", "nothing"],
  ] as const)("a host recovery held in %s ends with %s", async (hold, overtaken) => {
    const gate = held();
    let recovering: Promise<string>;
    let starting: Promise<unknown> | null = null;
    if (hold === "the recovery check") {
      hosts.preflightGate = gate.promise;
      storeLocatorOf("R-POD");
      recovering = store().resumeHostedDraft(recoveryOf("R-POD"));
      await flush();
    } else {
      hosts.nextDispose.push(() => gate.promise);
      await expect(store().hostDraft({ ...hostConfig, persistenceId: "R-POD" })).resolves.toEqual({ status: "opened" });
      starting = store().hostDraft({ ...hostConfig, persistenceId: "B-POD" });
      // Reach: the earlier host is retired and its teardown is held.
      await vi.waitFor(() => expect(hosts.instances[0]!.dispose).toHaveBeenCalledTimes(1));
      storeLocatorOf("R-POD");
      recovering = store().resumeHostedDraft(recoveryOf("R-POD"));
      await flush();
    }
    const built = hosts.instances.length;
    if (overtaken === "a reset") store().reset();
    gate.resolve();
    await starting;
    const outcome = await recovering;

    if (overtaken === "a reset") {
      expect(outcome).toBe("superseded");
      expect(hosts.instances).toHaveLength(built);
      expect(published()).toEqual({ role: null, transport: null, phase: "idle" });
    } else {
      // Reach: the same hold, left alone, lets the recovery commit its host.
      expect(outcome).toBe("resumed");
      expect(hosts.instances).toHaveLength(built + 1);
      expect(published()).toMatchObject({ role: "host", transport: "p2p", phase: "lobby" });
    }
  });

  it.each(["a reset", "nothing"] as const)("a guest resume reading its saved seat ends with %s", async (overtaken) => {
    persist.inspectActiveDraftGuest.mockReturnValue({ type: "present", meta: savedSeat, capture: savedSeat });
    const read = held<{ draftToken: string }>();
    persist.loadDraftGuestSession.mockImplementationOnce(() => read.promise);
    const resuming = store().resumeDraft();
    // Reach: the resume is reading its seat.
    await vi.waitFor(() => expect(persist.loadDraftGuestSession).toHaveBeenCalledTimes(1));
    if (overtaken === "a reset") store().reset();
    read.resolve({ draftToken: "tok" });

    if (overtaken === "a reset") {
      await expect(resuming).resolves.toBe("superseded");
      expect(guests.instances).toHaveLength(0);
      expect(published()).toEqual({ role: null, transport: null, phase: "idle" });
    } else {
      await expect(resuming).resolves.toBe("resumed");
      expect(guests.instances).toHaveLength(1);
      expect(published()).toMatchObject({ role: "guest", transport: "p2p", phase: "lobby" });
    }
  });

  /** A host start that holds before its installation takes its turn, then installs as an ordinary start. */
  function holdNextHostBeforeTurn(): () => void {
    const gate = held();
    hosts.nextInitialize.push(async (config, installation) => {
      await gate.promise;
      await driveHostInstallation(config, installation);
    });
    return () => gate.resolve();
  }

  it.each([
    ["the same persistence id", "resumes", "H-POD"],
    ["another persistence id", "is refused at its publication", "R-POD"],
  ] as const)("a host recovery registered during a host start's installation, for %s, %s after that host commits", async (_label, _ending, recoveryId) => {
    // The host start publishes its own readable locator over none, so the
    // stored locator leads to that host once it commits.
    localStorage.clear();
    const releaseHost = holdNextHostBeforeTurn();
    const hosting = store().hostDraft({ ...hostConfig, persistenceId: "H-POD", preferredRoomCode: "ABCDE" });
    await flush();
    const gate = held();
    hosts.preflightGate = gate.promise;
    const recovering = store().resumeHostedDraft(recoveryOf(recoveryId));
    await flush();

    releaseHost();
    await expect(hosting).resolves.toEqual({ status: "opened" });
    // Reach: the host start has committed before the recovery is released.
    expect(published()).toMatchObject({ role: "host", transport: "p2p", phase: "lobby" });
    gate.resolve();

    if (recoveryId === "H-POD") {
      await expect(recovering).resolves.toBe("resumed");
    } else {
      // The stored locator leads to the host that committed after this
      // recovery was registered, so the recovery writes nothing over it.
      await expect(recovering).resolves.toBe("initializationFailure");
      // Reach: the recovery built its own host, which ended at its refused publication.
      expect(hosts.instances).toHaveLength(2);
      expect(hosts.instances[1]!.dispose).toHaveBeenCalledTimes(1);
      expect(hosts.instances[0]!.dispose).not.toHaveBeenCalled();
      expect(store().hostPersistenceId).toBe("H-POD");
      expect(inspectActiveDraftPod()).toMatchObject({ type: "present", capture: { id: "H-POD" } });
    }
    expect(published()).toMatchObject({ role: "host", transport: "p2p", phase: "lobby" });
  });

  it("a guest resume reading its saved seat during a host start's installation resumes after that host commits", async () => {
    persist.inspectActiveDraftGuest.mockReturnValue({ type: "present", meta: savedSeat, capture: savedSeat });
    const releaseHost = holdNextHostBeforeTurn();
    const hosting = store().hostDraft({ ...hostConfig, persistenceId: "H-POD" });
    await flush();
    const read = held<{ draftToken: string }>();
    persist.loadDraftGuestSession.mockImplementationOnce(() => read.promise);
    const resuming = store().resumeDraft();
    await vi.waitFor(() => expect(persist.loadDraftGuestSession).toHaveBeenCalledTimes(1));

    releaseHost();
    await expect(hosting).resolves.toEqual({ status: "opened" });
    expect(published()).toMatchObject({ role: "host", transport: "p2p", phase: "lobby" });
    read.resolve({ draftToken: "tok" });

    await expect(resuming).resolves.toBe("resumed");
    expect(guests.instances).toHaveLength(1);
    expect(published()).toMatchObject({ role: "guest", transport: "p2p", phase: "lobby" });
  });
});

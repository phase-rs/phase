import "fake-indexeddb/auto";
import { clear as idbClear } from "idb-keyval";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { draftProcedureFixture } from "../../adapter/__tests__/draftProcedureFixture";

/*
 * Admitting a native setup, and the pod store's create and join under one, on
 * the real pod store, lifecycle store and storage (fake-indexeddb). The
 * doubles, each stated here:
 * - `ServerDraftAdapter`: the constructor records its URL; `createDraft` and
 *   `joinDraft` record their arguments and their settlers in `settles`, and
 *   settle only when a test settles them; `onEvent` returns a no-op removal;
 *   `credential` is `null`; `dispose` counts a call.
 * - `DraftAdapter.draftProcedure`: resolves `draftProcedureFixture()`.
 * - `network/connection`'s `hostRoom` and `joinRoom`: never settle.
 * - `fetch`: never settles.
 */
type NativeSettle = { resolve: (value?: unknown) => void; reject: (error: Error) => void };
const doubles = vi.hoisted(() => {
  const instances: Array<{
    readonly url: string;
    readonly createCalls: unknown[];
    readonly joinCalls: unknown[][];
    readonly settles: NativeSettle[];
    disposeCount: number;
  }> = [];
  class NativeDouble {
    readonly createCalls: unknown[] = [];
    readonly joinCalls: unknown[][] = [];
    readonly settles: NativeSettle[] = [];
    disposeCount = 0;
    readonly credential = null;
    constructor(readonly url: string) {
      instances.push(this);
    }
    onEvent(): () => void {
      return () => {};
    }
    createDraft(settings: unknown): Promise<void> {
      this.createCalls.push(settings);
      return new Promise((resolve, reject) => {
        this.settles.push({ resolve: () => resolve(), reject });
      });
    }
    joinDraft(...args: unknown[]): Promise<unknown> {
      this.joinCalls.push(args);
      return new Promise((resolve, reject) => {
        this.settles.push({ resolve, reject });
      });
    }
    dispose(): void {
      this.disposeCount += 1;
    }
  }
  return {
    instances,
    NativeDouble,
    draftProcedure: vi.fn(),
    hostRoom: vi.fn(() => new Promise(() => {})),
    joinRoom: vi.fn(() => new Promise(() => {})),
  };
});

vi.mock("../../adapter/server-draft-adapter", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../adapter/server-draft-adapter")>()),
  ServerDraftAdapter: doubles.NativeDouble,
}));

vi.mock("../../adapter/draft-adapter", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../adapter/draft-adapter")>()),
  // draft-core's workspace operations: contract-faithful fakes.
  ...(await import("../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports,
  DraftAdapter: class {
    draftProcedure = doubles.draftProcedure;
  },
}));

vi.mock("../../network/connection", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../network/connection")>()),
  hostRoom: doubles.hostRoom,
  joinRoom: doubles.joinRoom,
}));

import {
  nativeDraftSetupRouteToken,
  useDraftPodStore,
  type NativeDraftSetup,
  type NativeSetupEntry,
} from "../draftPodStore";
import { DRAFT_OFFLINE_ERROR, useMultiplayerDraftStore } from "../multiplayerDraftStore";
import { useConnectivityStore } from "../connectivityStore";
import { canonicalNativeDraftEndpoint, getDraftStore } from "../../services/draftPersistence";

const pod = () => useDraftPodStore.getState();
const fetchDouble = vi.fn(() => new Promise<Response>(() => {}));

/** Admits `endpoint` and answers the setup the store now holds. */
function admit(endpoint: string): NativeDraftSetup {
  const admission = pod().admitNativeDraftSetup(endpoint);
  expect(admission.type).toBe("admitted");
  const setup = pod().nativeSetup;
  expect(setup).not.toBeNull();
  return setup!;
}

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

/** Lets every pending continuation run. */
async function flush(): Promise<void> {
  for (let turn = 0; turn < 5; turn++) await new Promise((resolve) => setTimeout(resolve, 0));
}

describe("admitting a native draft setup", () => {
  beforeEach(async () => {
    vi.clearAllMocks();
    doubles.instances.length = 0;
    doubles.draftProcedure.mockReset().mockResolvedValue(draftProcedureFixture());
    vi.stubGlobal("fetch", fetchDouble);
    localStorage.clear();
    await idbClear(getDraftStore());
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    await useMultiplayerDraftStore.getState().leave(true);
    useMultiplayerDraftStore.getState().reset();
    pod().reset();
  });

  afterEach(async () => {
    await useMultiplayerDraftStore.getState().leave(true);
    pod().reset();
    vi.unstubAllGlobals();
  });

  it.each([
    "ws://h:1/ws?x=1",
    "ws://h:1/ws?",
    "ws://u:p@h:1/ws",
    "ws://h:1/ws#f",
    "https://h/ws",
    "",
  ])("refuses %j, writing nothing", (endpoint) => {
    const first = admit("ws://h:9374/ws");
    // Reach: an admitted setup is held before the refused one.
    expect(pod().nativeSetup).toBe(first);

    expect(pod().admitNativeDraftSetup(endpoint)).toEqual({ type: "refused" });
    expect(pod().nativeSetup).toBe(first);

    // The next admission names its setup by a token of its own.
    expect(admit("ws://h:9374/ws").token).not.toBe(first.token);
  });

  it("stores the canonical endpoint and answers the route to open", () => {
    const admission = pod().admitNativeDraftSetup(" WS://Host:9374/ws ");
    const setup = pod().nativeSetup;
    // Reach: admitted.
    expect(setup).not.toBeNull();

    expect(setup!.endpoint).toBe("ws://host:9374/ws");
    expect(admission).toEqual({
      type: "admitted",
      to: "/draft-pod?entry=native",
      state: { nativeDraftSetup: setup!.token },
    });
    expect(canonicalNativeDraftEndpoint(setup!.endpoint)).toBe(setup!.endpoint);
  });

  it("names its setup by a token no admission of an earlier page load names", async () => {
    // Each page load is a fresh module, so each admission is its load's first.
    vi.resetModules();
    const earlierLoad = await import("../draftPodStore");
    const earlier = earlierLoad.useDraftPodStore.getState().admitNativeDraftSetup("ws://h:9374/ws");
    vi.resetModules();
    const reloaded = await import("../draftPodStore");
    reloaded.useDraftPodStore.getState().admitNativeDraftSetup("ws://h:9374/ws");
    const held = reloaded.useDraftPodStore.getState().nativeSetup;
    // Reach: both loads admitted, and the reloaded store holds a setup.
    expect(earlier.type).toBe("admitted");
    expect(held).not.toBeNull();

    const earlierToken = earlier.type === "admitted" ? nativeDraftSetupRouteToken(earlier.state) : null;
    expect(earlierToken).not.toBeNull();
    expect(earlierToken).not.toBe(held!.token);
  });

  it("draws its token from the platform's cryptographic random source", () => {
    const drawn = "0b5c2a8e-3f41-4d8a-9c1e-7a2b6d4f8e10";
    const draw = vi.spyOn(crypto, "randomUUID").mockReturnValueOnce(drawn);
    try {
      const admission = pod().admitNativeDraftSetup("ws://h:9374/ws");
      // Reach: admitted.
      expect(admission.type).toBe("admitted");

      expect(pod().nativeSetup?.token).toBe(drawn);
      expect(admission).toEqual({ type: "admitted", to: "/draft-pod?entry=native", state: { nativeDraftSetup: drawn } });
    } finally {
      draw.mockRestore();
    }
  });

  it("is cleared by a reset", () => {
    admit("ws://h:9374/ws");
    // Reach: admitted.
    expect(pod().nativeSetup).not.toBeNull();

    pod().reset();
    expect(pod().nativeSetup).toBeNull();
  });

  describe("a setup the store no longer holds", () => {
    const seedForm = () => {
      useDraftPodStore.setState({
        hostDisplayName: "Host",
        guestDisplayName: "Alice",
        joinCode: "NAT123",
        config: {
          ...pod().config,
          packs: [{ code: "TST", name: "Test" }, { code: "TST", name: "Test" }, { code: "TST", name: "Test" }],
        },
      });
    };

    it("creates nothing", async () => {
      const stale = admit("ws://a:9374/ws");
      admit("ws://b:9374/ws");
      seedForm();

      void pod().createPod({ setup: stale, routeToken: 1 });
      // Reach: the create loaded and published its procedure.
      await vi.waitFor(() => expect(pod().procedureCacheKey).not.toBeNull());
      expect(doubles.draftProcedure).toHaveBeenCalledOnce();
      await flush();

      expect(doubles.instances).toHaveLength(0);
      expect(fetchDouble).not.toHaveBeenCalled();
      expect(doubles.hostRoom).not.toHaveBeenCalled();
      expect(doubles.joinRoom).not.toHaveBeenCalled();
    });

    it("joins nothing", async () => {
      const stale = admit("ws://a:9374/ws");
      admit("ws://b:9374/ws");
      seedForm();
      useDraftPodStore.setState({ configError: "stale" });

      void pod().joinPod({ setup: stale, routeToken: 1 });
      // Reach: the join form's checks passed and cleared the error it was seeded with.
      expect(pod().configError).toBeNull();
      await flush();

      expect(doubles.instances).toHaveLength(0);
      expect(fetchDouble).not.toHaveBeenCalled();
      expect(doubles.hostRoom).not.toHaveBeenCalled();
      expect(doubles.joinRoom).not.toHaveBeenCalled();
    });

    it.each(["create", "join"] as const)("leaves the setup the store holds to %s on its own server", async (start) => {
      admit("ws://a:9374/ws");
      const held = admit("ws://b:9374/ws");
      seedForm();
      useDraftPodStore.setState({ nativeEntryFailure: { step: "recovery", error: "Seat not found", routeToken: 1 } });

      if (start === "create") void pod().createPod({ setup: held, routeToken: 2 });
      else void pod().joinPod({ setup: held, routeToken: 2 });
      // A later explicit action supersedes the route entry's last failure.
      expect(pod().nativeEntryFailure).toBeNull();
      await vi.waitFor(() => expect(doubles.instances).toHaveLength(1));

      const double = doubles.instances[0]!;
      expect(double.url).toBe("ws://b:9374/ws");
      if (start === "create") expect(double.createCalls).toHaveLength(1);
      // The join carries the store's owner predicate (it fences the adapter's preparation).
      else expect(double.joinCalls).toEqual([["NAT123", "Alice", undefined, expect.any(Function)]]);
      expect(pod().nativeEntryFailure).toBeNull();
    });

    it("leaves a later entry recovery to clear the route entry's last failure", async () => {
      useDraftPodStore.setState({ nativeEntryFailure: { step: "create", error: "Draft is full", routeToken: 1 } });
      const resumeNativeDraft = useMultiplayerDraftStore.getState().resumeNativeDraft;
      const resume = vi.fn(async () => ({ status: "absent" as const }));
      useMultiplayerDraftStore.setState({ resumeNativeDraft: resume });
      try {
        const resuming = pod().resumeNativeDraftPod({ routeToken: 2, signal: new AbortController().signal });
        expect(pod().nativeEntryFailure).toBeNull();
        await resuming;
        // Reach: the recovery ran.
        expect(resume).toHaveBeenCalledOnce();
        expect(pod().nativeEntryFailure).toBeNull();
      } finally {
        useMultiplayerDraftStore.setState({ resumeNativeDraft });
      }
    });

    it.each(["create", "join"] as const)(
      "a native %s's failure is kept for its route entry through a setup refresh",
      async (start) => {
        seedForm();
        const setup = admit("ws://a:9374/ws");
        const entry: NativeSetupEntry = { setup, routeToken: 7 };
        const operating = start === "create" ? pod().createPod(entry) : pod().joinPod(entry);
        await vi.waitFor(() => expect(doubles.instances).toHaveLength(1));
        const double = doubles.instances[0]!;
        await vi.waitFor(() => expect(double.settles).toHaveLength(1));
        // Reach: the double's create or join ran.
        if (start === "create") expect(double.createCalls).toHaveLength(1);
        else expect(double.joinCalls).toHaveLength(1);

        // The setup refreshes its procedure before the outcome settles, as a
        // setup remounted in its place does.
        const reads = doubles.draftProcedure.mock.calls.length;
        await pod().refreshProcedure();
        // Reach: the refresh read the procedure again.
        expect(doubles.draftProcedure).toHaveBeenCalledTimes(reads + 1);

        double.settles[0]!.reject(new Error("Draft is full"));
        await operating;
        expect(pod().nativeEntryFailure).toEqual({ step: start, error: "Draft is full", routeToken: 7 });
        // A native outcome is the route entry's, never the forms' validation error.
        expect(pod().configError).toBeNull();
      },
    );

    it.each(["create", "join"] as const)("a %s that fails after its setup was replaced writes nothing into the new one", async (start) => {
      seedForm();
      const operate = (setup: NativeDraftSetup) => {
        const entry: NativeSetupEntry = { setup, routeToken: 1 };
        return start === "create" ? pod().createPod(entry) : pod().joinPod(entry);
      };
      const opened = async (count: number) => {
        await vi.waitFor(() => expect(doubles.instances).toHaveLength(count));
        const double = doubles.instances[count - 1]!;
        await vi.waitFor(() => expect(double.settles).toHaveLength(1));
        return double;
      };

      // Positive: the setup still held receives its own failure.
      const first = operate(admit("ws://a:9374/ws"));
      (await opened(1)).settles[0]!.reject(new Error("Draft is full"));
      await first;
      expect(pod().nativeEntryFailure).toEqual({ step: start, error: "Draft is full", routeToken: 1 });

      useDraftPodStore.setState({ nativeEntryFailure: null });
      const replaced = admit("ws://a:9374/ws");
      const second = operate(replaced);
      const double = await opened(2);
      // Reach: the second operation built its adapter on the replaced setup's server.
      expect(double.url).toBe("ws://a:9374/ws");
      const current = admit("ws://b:9374/ws");
      double.settles[0]!.reject(new Error("Draft is full"));
      await second;

      expect(pod().nativeSetup).toBe(current);
      expect(pod().nativeEntryFailure).toBeNull();
      expect(pod().configError).toBeNull();
    });

    it.each(["its procedure read fails", "it is offline when its procedure arrives"] as const)(
      "a create whose setup was replaced while %s writes nothing into the new one",
      async (leg) => {
        seedForm();
        const run = async (setup: NativeDraftSetup, replace: boolean) => {
          const read = held<unknown>();
          doubles.draftProcedure.mockImplementationOnce(() => read.promise);
          const calls = doubles.draftProcedure.mock.calls.length;
          const creating = pod().createPod({ setup, routeToken: 1 });
          // Reach: the create is reading its procedure.
          await vi.waitFor(() => expect(doubles.draftProcedure).toHaveBeenCalledTimes(calls + 1));
          if (replace) admit("ws://b:9374/ws");
          if (leg === "its procedure read fails") {
            read.reject(new Error("Procedure unavailable"));
          } else {
            useConnectivityStore.setState({ forcedOffline: true });
            read.resolve(draftProcedureFixture());
          }
          await creating;
          useConnectivityStore.setState({ forcedOffline: false });
        };
        const expected = leg === "its procedure read fails" ? "Procedure unavailable" : DRAFT_OFFLINE_ERROR;

        // Positive: with no re-admission the create records its own failure.
        await run(admit("ws://a:9374/ws"), false);
        expect(pod().configError).toBe(expected);

        useDraftPodStore.setState({ configError: null });
        await run(admit("ws://a:9374/ws"), true);
        expect(pod().configError).toBeNull();
        expect(doubles.instances).toHaveLength(0);
      },
    );
  });
});

import "fake-indexeddb/auto";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clear as idbClear } from "idb-keyval";
import { createElement, useEffect, type ReactNode } from "react";
import { MemoryRouter, Route, Routes, useLocation } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ACTIVE_DRAFT_POD_KEY } from "../../constants/storage";
import { DraftLandingPage } from "../../pages/DraftLandingPage";
import { getDraftStore, loadResolvedActiveDraftPod } from "../../services/draftPersistence";
import { FifoWebLocks } from "../../test/helpers/fifoWebLocks";
import { installRefusingWebLocks, uninstallWebLocks } from "../../test/helpers/webLocks";

type PersistenceModule = typeof import("../../services/draftPersistence");

/**
 * Separate browser contexts sharing one IndexedDB (fake-indexeddb) and one
 * `localStorage`: each context is its own module graph of the real lifecycle
 * store, pod store, host adapter and persistence. Only `P2PDraftHost` and the
 * connection layer are faked. The faked host reads the persistence module of
 * the context that built it, so a context stopped at a point of its
 * installation or its end stops there with its own storage.
 */
const harness = vi.hoisted(() => ({
  persistence: null as unknown,
  stopped: 0,
  gate: null as Promise<void> | null,
  ignorePreferredRoom: false,
  roomCodes: [] as string[],
  terminateEntered: 0,
  hosts: [] as Array<{ roomCode?: string; emit: (event: unknown) => void }>,
}));

vi.mock("@wasm/draft", async () => {
  const { draftLobbyMetadataFixture, draftProcedureFixture } = await import("../../adapter/__tests__/draftProcedureFixture");
  return {
    default: vi.fn(async () => {}),
    draft_procedure: vi.fn(() => draftProcedureFixture({
      pod_size: 8, human_seats: 8, min_pod_size: 2, max_pod_size: 8,
      allowed_pod_sizes: [2, 3, 4, 5, 6, 7, 8], packs_per_player: 3, cards_per_pick: 1,
      distribution: "PickAndPass", min_deck_size: 40, match_config: { match_type: "Bo1" },
    } as never)),
    draft_lobby_metadata: vi.fn(() => draftLobbyMetadataFixture()),
  };
});

vi.mock("../../network/connection", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../network/connection")>()),
  hostRoom: vi.fn(async (_signal: unknown, options?: { preferredRoomCode?: string }) => {
    const preferred = harness.ignorePreferredRoom ? undefined : options?.preferredRoomCode;
    const code = preferred ?? harness.roomCodes.shift() ?? "ZZZZZ";
    return {
      roomCode: code,
      peerId: `phase2-${code}`,
      peer: { id: `phase2-${code}`, destroy: vi.fn(), on: vi.fn() },
      onGuestConnected: vi.fn(() => () => {}),
      destroy: vi.fn(),
    };
  }),
}));

vi.mock("../../adapter/p2p-draft-host", async (importOriginal) => {
  type Owner = import("../../services/draftPersistence").DraftHostSessionOwner;
  type Transfer = import("../../services/draftPersistence").DraftHostSessionTransfer;
  class FakeP2PDraftHost {
    private readonly persistence = harness.persistence as PersistenceModule;
    private readonly persistenceId?: string;
    private readonly roomCode?: string;
    private storageOwner: Owner | null = null;
    private retired = false;
    private blocked = false;
    private listeners: Array<(event: unknown) => void> = [];
    get installedStorageOwner() { return this.storageOwner; }
    get storageId() { return this.persistenceId ?? null; }
    get canResumeInstallation() { return !this.retired && !this.blocked; }
    constructor(...args: unknown[]) {
      this.persistenceId = args[9] as string | undefined;
      this.roomCode = args[10] as string | undefined;
      harness.hosts.push({
        roomCode: this.roomCode,
        emit: (event) => this.listeners.forEach((listener) => listener(event)),
      });
    }
    onEvent(listener: (event: unknown) => void) {
      this.listeners.push(listener);
      return () => { this.listeners = this.listeners.filter((l) => l !== listener); };
    }
    async prepareProcedure() {}
    async quiesceInstallation() {}
    async captureInstallation() {}
    async prepareInstallation(_lease: unknown, transfer: Transfer | null) {
      if (!this.persistenceId || !transfer) return null;
      await transfer.save({
        persistenceId: this.persistenceId,
        roomCode: this.roomCode!,
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        seatTokens: { 0: "host-token" },
        seatNames: { 0: "Host" },
        kickedTokens: [],
        draftStarted: false,
        draftCode: "draft-12345678",
        draftSessionJson: null,
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      } as never);
      return null;
    }
    activateInstallation(owner: Owner | null) { this.storageOwner = owner; }
    publishInstallation() {}
    resumeInstallation(owner: Owner | null) { this.storageOwner = owner; }
    retireInstallation() {
      this.retired = true;
      this.releaseOwner();
    }
    blockInstallation() {
      this.blocked = true;
      this.releaseOwner();
    }
    async initialize() {}
    async restoreFromPersisted() { return null; }
    getHostWorkspaceState() { return null; }
    // The durable half of the real host's end: it deletes its own record, then disposes.
    async terminateDraft() {
      harness.terminateEntered += 1;
      if (this.storageOwner) await this.persistence.clearOwnedDraftHostSession(this.storageOwner);
      this.releaseOwner();
    }
    async dispose() { this.releaseOwner(); }
    private releaseOwner() {
      if (!this.storageOwner) return;
      this.persistence.releaseDraftHostSession(this.storageOwner);
      this.storageOwner = null;
    }
  }
  return {
    ...(await importOriginal<typeof import("../../adapter/p2p-draft-host")>()),
    P2PDraftHost: FakeP2PDraftHost,
  };
});

vi.mock("../../adapter/p2p-draft-guest", () => ({ P2PDraftGuest: vi.fn() }));
// The landing page's chrome reaches the account controls, which no row here reads.
vi.mock("../../components/chrome/ScreenChrome", () => ({ ScreenChrome: () => null }));
vi.mock("../../components/menu/MenuShell", () => ({
  MenuShell: ({ children }: { children: ReactNode }) => children,
}));
vi.mock("../../components/draft/HostControls", () => {
  const empty: readonly [] = [];
  return { HostControls: () => null, useHostDraftTopActions: () => empty };
});
vi.mock("../../components/draft/SetSelector", () => ({ SetSelector: () => null }));
vi.mock("../../adapter/p2p-adapter", () => ({ P2PHostAdapter: vi.fn(), P2PGuestAdapter: vi.fn() }));

/** Where a context stops: it never returns from the named step once its real write is done. */
type Stop =
  | "none"
  | "after-publication"
  | "gate-after-publication"
  | "gate-after-publication-then-after-delete"
  | "gate-after-promotion-then-after-delete"
  | "after-delete";

const never = () => new Promise<never>(() => {});

async function stopHere(gated: boolean): Promise<void> {
  harness.stopped += 1;
  await (gated ? harness.gate : never());
}

/**
 * Builds a context. `wrap` replaces persistence exports in this context only,
 * each wrapper calling the real function it is given.
 */
async function newContext(stop: Stop = "none", wrap?: (real: PersistenceModule) => Partial<PersistenceModule>) {
  vi.resetModules();
  if (stop === "none" && wrap === undefined) {
    vi.doUnmock("../../services/draftPersistence");
  } else {
    vi.doMock("../../services/draftPersistence", async (importOriginal) => {
      const real = await importOriginal<PersistenceModule>();
      const gatedPublication = stop === "gate-after-publication" || stop === "gate-after-publication-then-after-delete";
      const stopsAfterDelete = stop === "after-delete"
        || stop === "gate-after-publication-then-after-delete"
        || stop === "gate-after-promotion-then-after-delete";
      return {
        ...real,
        publishDraftHostLocator: async (...args: Parameters<PersistenceModule["publishDraftHostLocator"]>) => {
          await real.publishDraftHostLocator(...args);
          if (stop === "after-publication") await stopHere(false);
          if (gatedPublication) await stopHere(true);
        },
        prepareDraftHostSessionTransfer: async (...args: Parameters<PersistenceModule["prepareDraftHostSessionTransfer"]>) => {
          const transfer = await real.prepareDraftHostSessionTransfer(...args);
          if (stop !== "gate-after-promotion-then-after-delete") return transfer;
          return Object.freeze({
            ...transfer,
            promote: async (decide: () => void) => {
              await transfer.promote(decide);
              await stopHere(true);
            },
          });
        },
        clearOwnedDraftHostSession: async (...args: Parameters<PersistenceModule["clearOwnedDraftHostSession"]>) => {
          await real.clearOwnedDraftHostSession(...args);
          if (stopsAfterDelete) await stopHere(false);
        },
        ...wrap?.(real),
      };
    });
  }
  const persistence = await import("../../services/draftPersistence");
  harness.persistence = persistence;
  const lifecycle = await import("../multiplayerDraftStore");
  const pod = await import("../draftPodStore");
  return {
    lifecycle: lifecycle.useMultiplayerDraftStore,
    pod: pod.useDraftPodStore,
    persistence,
    // The failure check compares against this context's own pod orchestration.
    isHostedPodRecoveryFailureCurrent: pod.isHostedPodRecoveryFailureCurrent,
    connectionError: lifecycle.DRAFT_RECOVERY_CONNECTION_ERROR,
    hostedPodRouteIdentity: pod.hostedPodRouteIdentity,
    isHostedPodRecoveryInFlight: pod.isHostedPodRecoveryInFlight,
  };
}

type Context = Awaited<ReturnType<typeof newContext>>;

function hostIn(context: Context, persistenceId: string, roomCode: string) {
  harness.roomCodes.push(roomCode);
  return context.lifecycle.getState().hostDraft({
    poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
    kind: "Premier",
    podSize: 8,
    hostDisplayName: "Host",
    tournamentFormat: "Swiss",
    podPolicy: "Competitive",
    persistenceId,
  });
}

interface StoredLocator {
  id: string;
  roomCode: string;
  phase: string;
  predecessor?: { token?: unknown; pod?: Record<string, unknown> & { id?: string } };
}

function storedLocator(): StoredLocator | null {
  const raw = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
  return raw === null ? null : (JSON.parse(raw) as StoredLocator);
}

function tokenIn(text: string | null): unknown {
  return text === null ? undefined : (JSON.parse(text) as StoredLocator).predecessor?.token;
}

async function waitForStops(count: number) {
  await vi.waitFor(() => expect(harness.stopped).toBe(count), { timeout: 5000 });
}

function openGate(): () => void {
  let release!: () => void;
  harness.gate = new Promise<void>((resolve) => { release = resolve; });
  return release;
}

/** A hold a wrapper awaits until the test releases it. */
function hold(): { held: Promise<void>; release: () => void } {
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  return { held, release };
}

/**
 * Web Locks that grant the first host-locator lock request, the newer pod's
 * record promotion, and refuse every later one, its settles; other locks are
 * granted in order. Returns the locator requests as they were answered.
 */
function refuseLocatorStepsAfterTheLanding(): Array<{ refused: boolean }> {
  const fifo = new FifoWebLocks();
  const locatorRequests: Array<{ refused: boolean }> = [];
  Object.defineProperty(globalThis.navigator, "locks", {
    configurable: true,
    value: {
      request: (name: string, options: LockOptions, callback: () => Promise<unknown>) => {
        if (name === "phase-active-draft-pod") {
          const refused = locatorRequests.length > 0;
          locatorRequests.push({ refused });
          if (refused) return Promise.reject(new DOMException("refused", "AbortError"));
        }
        return fifo.request(name, options, callback);
      },
      query: () => fifo.query(),
    },
  });
  return locatorRequests;
}

/**
 * A context whose IndexedDB reads of `key` are held once armed: the next such
 * read waits for the returned release before it is taken. `wrap` arms it.
 */
async function newContextHoldingReads(
  key: string,
  wrap: (real: PersistenceModule, reads: { armed: boolean; held: number }) => Partial<PersistenceModule>,
) {
  const reads = { armed: false, held: 0 };
  const released = hold();
  vi.doMock("idb-keyval", async (importOriginal) => {
    const real = await importOriginal<typeof import("idb-keyval")>();
    const heldGet = async (...args: Parameters<typeof real.get>) => {
      if (reads.armed && args[0] === key) {
        reads.armed = false;
        reads.held += 1;
        await released.held;
      }
      return real.get(...args);
    };
    return { ...real, get: heldGet as typeof real.get };
  });
  try {
    const context = await newContext("none", (real) => wrap(real, reads));
    return { context, reads, release: released.release };
  } finally {
    vi.doUnmock("idb-keyval");
  }
}

/** FIFO Web Locks shared by every context. */
function installSharedLocks(): FifoWebLocks {
  const fifo = new FifoWebLocks();
  Object.defineProperty(globalThis.navigator, "locks", { configurable: true, value: fifo });
  return fifo;
}

/** Waits until a host-locator lock request is queued behind the step that holds it. */
async function waitForQueuedLocatorStep(fifo: FifoWebLocks) {
  await vi.waitFor(async () => {
    const { pending } = await fifo.query();
    expect(pending.some(({ name }) => name === "phase-active-draft-pod")).toBe(true);
  });
}

function settledFlag(promise: Promise<unknown>): { settled: boolean } {
  const flag = { settled: false };
  void promise.then(() => { flag.settled = true; }, () => { flag.settled = true; });
  return flag;
}

async function recordType(context: Context, id: string) {
  return (await context.persistence.loadDraftHostSession(id)).type;
}

/** The progress writer runs on the host's completion event and rewrites the stored locator. */
async function saveProgress(roomCode: string) {
  const before = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
  const host = [...harness.hosts].reverse().find((candidate) => candidate.roomCode === roomCode);
  if (!host) throw new Error(`No host for room ${roomCode}`);
  host.emit({ type: "draftComplete" });
  await vi.waitFor(() => expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).not.toBe(before));
}

/** The production saved-pod resume in a fresh context. */
async function freshReader(route?: { state: unknown }) {
  const reader = await newContext();
  const shownPod = route === undefined ? undefined : reader.hostedPodRouteIdentity(route.state) ?? undefined;
  const outcome = await reader.pod.getState().resumeHostedPod({ entry: "host", routeToken: 1, silent: true, shownPod });
  const { role, hostPersistenceId, roomCode } = reader.lifecycle.getState();
  return { outcome, state: { role, hostPersistenceId, roomCode } };
}

/**
 * The draft landing page over this context's shared storage, and the routes
 * its buttons opened.
 */
function renderLandingPage(): Visit[] {
  const opened: Visit[] = [];
  function Opened() {
    const { pathname, search, state } = useLocation();
    opened.push({ path: `${pathname}${search}`, state: state ?? null });
    return null;
  }
  render(createElement(
    MemoryRouter,
    { initialEntries: ["/draft"] },
    createElement(
      Routes,
      null,
      createElement(Route, { path: "/draft", element: createElement(DraftLandingPage) }),
      createElement(Route, { path: "/draft-pod", element: createElement(Opened) }),
    ),
  ));
  return opened;
}

/** A location a router showed, with the state its navigation carried. */
interface Visit { path: string; state: unknown }

/**
 * The landing page and the pod page of the context built last: import them
 * right after its `newContext`, before any other context is built, so they
 * run on that context's own stores and persistence.
 */
async function pagesOfLastContext() {
  const { DraftLandingPage: Landing } = await import("../../pages/DraftLandingPage");
  const { DraftPodPage } = await import("../../pages/DraftPodPage");
  return { Landing, DraftPodPage };
}

/** Renders the pages from the landing route, and records every location the router showed. */
function renderPages(pages: Awaited<ReturnType<typeof pagesOfLastContext>>): Visit[] {
  const visits: Visit[] = [];
  function Recorder() {
    const location = useLocation();
    useEffect(() => {
      visits.push({ path: `${location.pathname}${location.search}`, state: location.state ?? null });
    }, [location]);
    return null;
  }
  render(createElement(
    MemoryRouter,
    { initialEntries: ["/draft"] },
    createElement(Recorder),
    createElement(
      Routes,
      null,
      createElement(Route, { path: "/draft", element: createElement(pages.Landing) }),
      createElement(Route, { path: "/draft-pod", element: createElement(pages.DraftPodPage) }),
    ),
  ));
  return visits;
}

/** The `localStorage` text by key, to tell which keys another context's real writes changed. */
function storageSnapshot(): Map<string, string> {
  const snapshot = new Map<string, string>();
  for (let index = 0; index < localStorage.length; index += 1) {
    const key = localStorage.key(index)!;
    snapshot.set(key, localStorage.getItem(key)!);
  }
  return snapshot;
}

/**
 * Raises in this window the storage events a browser raises in another tab
 * for the keys that changed since `before`, which happy-dom does not; returns the keys.
 */
function deliverStorageEventsSince(before: Map<string, string>): string[] {
  const after = storageSnapshot();
  const keys = [...new Set([...before.keys(), ...after.keys()])]
    .filter((key) => before.get(key) !== after.get(key))
    .sort();
  for (const key of keys) {
    window.dispatchEvent(new StorageEvent("storage", {
      key,
      oldValue: before.get(key) ?? null,
      newValue: after.get(key) ?? null,
      storageArea: localStorage,
    }));
  }
  return keys;
}

async function activePodCard() {
  return screen.findByRole("button", { name: /Premier Pod/ });
}

const shownA = { hostedPod: { id: "pod-A", roomCode: "AAAAA" } };

/** Waits until the pod page's entry has ended: back on the landing route, or settled on a pod or a failure. */
async function entryEnded(reader: Context, visits: Visit[]) {
  await vi.waitFor(() => {
    expect(visits.length).toBeGreaterThanOrEqual(2);
    const back = visits.at(-1)?.path === "/draft";
    const settled = !reader.isHostedPodRecoveryInFlight()
      && (reader.lifecycle.getState().hostPersistenceId !== null || reader.pod.getState().hostRecoveryFailure !== null);
    expect(back || settled).toBe(true);
  }, { timeout: 3000 });
}

/**
 * Pod A committed; pod B published over it with its landing settle refused, so
 * B opens while its locator still names A as its predecessor; then B saves
 * progress. Returns B's context and the locator text B published.
 */
async function landWithRefusedSettleThenProgress(stop: Stop, refuseThroughEnd: boolean) {
  const a = await newContext();
  await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
  const release = openGate();
  const b = await newContext(stop);
  const hosting = hostIn(b, "pod-B", "BBBBB");
  await waitForStops(1);
  const published = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
  refuseLocatorStepsAfterTheLanding();
  release();
  await expect(hosting).resolves.toEqual({ status: "opened" });
  if (!refuseThroughEnd) uninstallWebLocks();
  await saveProgress("BBBBB");
  return { a, b, published };
}

describe("a saved-pod reader after an interrupted host installation", () => {
  beforeEach(async () => {
    localStorage.clear();
    await idbClear(getDraftStore());
    harness.stopped = 0;
    harness.gate = null;
    harness.ignorePreferredRoom = false;
    harness.roomCodes.length = 0;
    harness.terminateEntered = 0;
    harness.hosts.length = 0;
  });

  afterEach(() => {
    cleanup();
    vi.doUnmock("../../services/draftPersistence");
    uninstallWebLocks();
  });

  it("resumes the last committed pod when a newer installation stopped between its locator and its record", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    const b = await newContext("after-publication");
    void hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    expect(storedLocator()?.id).toBe("pod-B");
    expect(await recordType(a, "pod-B")).toBe("absent");
    expect(await recordType(a, "pod-A")).toBe("admitted");
    const predecessor = storedLocator()?.predecessor;

    const reader = await freshReader();

    expect(reader.outcome).toBe("resumed");
    expect(reader.state).toEqual({ role: "host", hostPersistenceId: "pod-A", roomCode: "AAAAA" });
    expect(storedLocator()?.id).toBe("pod-A");
    // Reach: the interrupted publication recorded the committed pod it replaced.
    expect(predecessor?.pod?.id).toBe("pod-A");
  });

  it("resumes the newer pod once its promotion lands", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    const release = openGate();
    const b = await newContext("gate-after-publication");
    const hosting = hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    release();
    await expect(hosting).resolves.toEqual({ status: "opened" });

    const reader = await freshReader();

    expect(reader.outcome).toBe("resumed");
    expect(reader.state).toMatchObject({ hostPersistenceId: "pod-B", roomCode: "BBBBB" });
  });

  it("shows the last committed pod on the landing card, and opens it, when a newer installation stopped between its locator and its record", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    await saveProgress("AAAAA");
    const b = await newContext("after-publication");
    void hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    // Reach: B's locator is stored over A's and records A, and B's record never landed.
    expect(storedLocator()).toMatchObject({ id: "pod-B", roomCode: "BBBBB", phase: "lobby" });
    expect(storedLocator()?.predecessor?.pod).toMatchObject({ id: "pod-A", roomCode: "AAAAA", phase: "deckbuilding" });
    expect(await recordType(a, "pod-B")).toBe("absent");
    const user = userEvent.setup();

    const opened = renderLandingPage();
    const card = await screen.findByRole("button", { name: /Premier Pod/ });

    expect(within(card).getByText("Room AAAAA")).toBeInTheDocument();
    expect(within(card).getByText("Deck Building")).toBeInTheDocument();
    expect(within(card).getByText("8 seats")).toBeInTheDocument();
    expect(within(card).queryByText("Room BBBBB")).toBeNull();
    expect(within(card).queryByText("Lobby")).toBeNull();
    await user.click(card);
    expect(opened).toEqual([{ path: "/draft-pod?entry=host", state: shownA }]);
    const reader = await freshReader(opened[0]);
    expect(reader.outcome).toBe("resumed");
    expect(reader.state).toEqual({ role: "host", hostPersistenceId: "pod-A", roomCode: "AAAAA" });
  });

  it("shows the newer pod on the landing card, and opens it, once its record lands", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    await saveProgress("AAAAA");
    const release = openGate();
    const b = await newContext("gate-after-publication");
    const hosting = hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    release();
    await expect(hosting).resolves.toEqual({ status: "opened" });
    // Reach: B's record landed under its own locator.
    expect(await recordType(a, "pod-B")).toBe("admitted");
    expect(storedLocator()).toMatchObject({ id: "pod-B", roomCode: "BBBBB" });
    const user = userEvent.setup();

    const opened = renderLandingPage();
    const card = await screen.findByRole("button", { name: /Premier Pod/ });

    expect(within(card).getByText("Room BBBBB")).toBeInTheDocument();
    expect(within(card).getByText("Lobby")).toBeInTheDocument();
    expect(within(card).getByText("8 seats")).toBeInTheDocument();
    expect(within(card).queryByText("Room AAAAA")).toBeNull();
    await user.click(card);
    expect(opened).toEqual([{ path: "/draft-pod?entry=host", state: { hostedPod: { id: "pod-B", roomCode: "BBBBB" } } }]);
    const reader = await freshReader(opened[0]);
    expect(reader.outcome).toBe("resumed");
    expect(reader.state).toMatchObject({ hostPersistenceId: "pod-B", roomCode: "BBBBB" });
  });

  it("shows the newer pod on the landing card, and opens it, once its record lands while its locator still names the older pod", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    await saveProgress("AAAAA");
    const release = openGate();
    const b = await newContext("gate-after-publication");
    const hosting = hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    // The landing settle is refused, so the predecessor stays stored.
    refuseLocatorStepsAfterTheLanding();
    release();
    await expect(hosting).resolves.toEqual({ status: "opened" });
    uninstallWebLocks();
    // Reach: B's record landed under a locator that still records A.
    expect(await recordType(a, "pod-B")).toBe("admitted");
    expect(storedLocator()).toMatchObject({ id: "pod-B", roomCode: "BBBBB", phase: "lobby" });
    expect(storedLocator()?.predecessor?.pod).toMatchObject({ id: "pod-A", roomCode: "AAAAA", phase: "deckbuilding" });
    const user = userEvent.setup();

    const opened = renderLandingPage();
    const card = await screen.findByRole("button", { name: /Premier Pod/ });

    expect(within(card).getByText("Room BBBBB")).toBeInTheDocument();
    expect(within(card).getByText("Lobby")).toBeInTheDocument();
    expect(within(card).queryByText("Room AAAAA")).toBeNull();
    expect(within(card).queryByText("Deck Building")).toBeNull();
    await user.click(card);
    expect(opened).toEqual([{ path: "/draft-pod?entry=host", state: { hostedPod: { id: "pod-B", roomCode: "BBBBB" } } }]);
    const reader = await freshReader(opened[0]);
    expect(reader.outcome).toBe("resumed");
    expect(reader.state).toMatchObject({ hostPersistenceId: "pod-B", roomCode: "BBBBB" });
  });

  it("reads no hosted pod when no locator is stored", async () => {
    // Reach: nothing is stored, and the same read answers once a pod is hosted.
    expect(storedLocator()).toBeNull();

    await expect(loadResolvedActiveDraftPod()).resolves.toBeNull();

    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    await expect(loadResolvedActiveDraftPod()).resolves.toMatchObject({ id: "pod-A", roomCode: "AAAAA" });
  });

  it("resumes the newer pod whose record landed while its locator still names a predecessor", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    const release = openGate();
    const b = await newContext("gate-after-publication");
    const hosting = hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    const published = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
    // The landing settle is refused, so the predecessor stays stored.
    refuseLocatorStepsAfterTheLanding();
    release();
    await expect(hosting).resolves.toEqual({ status: "opened" });
    uninstallWebLocks();
    const stored = storedLocator();
    const recordB = await recordType(a, "pod-B");
    const recordA = await recordType(a, "pod-A");

    const reader = await freshReader();

    expect(reader.outcome).toBe("resumed");
    expect(reader.state).toMatchObject({ hostPersistenceId: "pod-B", roomCode: "BBBBB" });
    // Reach: the reader met a landed record behind a locator that still names a predecessor it could follow.
    expect(stored?.id).toBe("pod-B");
    expect(stored?.predecessor?.token).toEqual(expect.any(String));
    expect(stored?.predecessor?.token).not.toBe("");
    expect(stored?.predecessor?.token).toBe(tokenIn(published));
    expect(recordB).toBe("admitted");
    expect(recordA).toBe("admitted");
  });

  it("resumes the committed pod in its own room when the same pod's resume stopped after publishing another room", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    const b = await newContext("after-publication");
    harness.ignorePreferredRoom = true;
    harness.roomCodes.push("CCCCC");
    void b.pod.getState().resumeHostedPod({ entry: "host", routeToken: 1, silent: true });
    await waitForStops(1);
    harness.ignorePreferredRoom = false;
    expect(storedLocator()).toMatchObject({ id: "pod-A", roomCode: "CCCCC" });
    const recordA = await a.persistence.loadDraftHostSession("pod-A");
    expect(recordA).toMatchObject({ type: "admitted", session: { roomCode: "AAAAA" } });

    const reader = await freshReader();

    expect(reader.outcome).toBe("resumed");
    expect(reader.state).toMatchObject({ hostPersistenceId: "pod-A", roomCode: "AAAAA" });
  });

  it("records one predecessor level across two interrupted installations and resumes the committed pod", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    const b = await newContext("after-publication");
    void hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    const c = await newContext("after-publication");
    void hostIn(c, "pod-C", "CCCCC");
    await waitForStops(2);
    const stored = storedLocator();

    const reader = await freshReader();

    expect(reader.outcome).toBe("resumed");
    expect(reader.state).toMatchObject({ hostPersistenceId: "pod-A", roomCode: "AAAAA" });
    expect(stored?.id).toBe("pod-C");
    expect(stored?.predecessor?.pod?.id).toBe("pod-A");
    expect("predecessor" in (stored?.predecessor?.pod ?? {})).toBe(false);
  });

  it("resumes neither pod after a landed pod ends between its record delete and its locator clear", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    const b = await newContext("after-delete");
    await expect(hostIn(b, "pod-B", "BBBBB")).resolves.toEqual({ status: "opened" });
    await saveProgress("BBBBB");
    // The end settle is refused; the landing settle already ran.
    installRefusingWebLocks(new DOMException("refused", "AbortError"));
    void b.lifecycle.getState().leave(false);
    await waitForStops(1);
    uninstallWebLocks();
    // Reach: the ended record is gone while the committed pod a fallback could reach is present.
    expect(await recordType(a, "pod-B")).toBe("absent");
    expect(await recordType(a, "pod-A")).toBe("admitted");

    const reader = await freshReader();

    expect(reader.outcome).toBe("absent");
    expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBeNull();
    expect(reader.state.role).toBeNull();
  });

  it("resumes neither pod when a pod whose landing settle was refused saves progress, then ends and stops before its locator clear", async () => {
    const { a, b, published } = await landWithRefusedSettleThenProgress("gate-after-publication-then-after-delete", false);
    expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).not.toBe(published);
    void b.lifecycle.getState().leave(false);
    await waitForStops(2);
    expect(await recordType(a, "pod-B")).toBe("absent");
    expect(await recordType(a, "pod-A")).toBe("admitted");

    const reader = await freshReader();

    expect(reader.outcome).toBe("absent");
    expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBeNull();
  });

  it("carries the publication's predecessor and token through a progress write", async () => {
    const { published } = await landWithRefusedSettleThenProgress("gate-after-publication", false);
    const stored = storedLocator();

    expect(stored?.predecessor?.token).toEqual(expect.any(String));
    expect(stored?.predecessor?.token).toBe(tokenIn(published));
    expect(stored?.phase).toBe("deckbuilding");
  });

  it("resumes neither pod when both settles of the ended pod were refused and it stopped before its locator clear", async () => {
    const { a, b } = await landWithRefusedSettleThenProgress("gate-after-publication-then-after-delete", true);
    void b.lifecycle.getState().leave(false);
    await waitForStops(2);
    uninstallWebLocks();
    expect(await recordType(a, "pod-B")).toBe("absent");
    expect(await recordType(a, "pod-A")).toBe("admitted");
    // Reach: the ended pod's locator still names the pod it replaced.
    expect(storedLocator()?.predecessor?.pod?.id).toBe("pod-A");
    const hostsBefore = harness.hosts.length;

    const reader = await freshReader();

    expect(reader.outcome).not.toBe("resumed");
    expect(reader.outcome).toBe("absent");
    expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBeNull();
    expect(harness.hosts.length - hostsBefore).toBe(0);
  });

  it("settles the locator before the record delete of a Leave that started while the promotion was landing", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    const release = openGate();
    const b = await newContext("gate-after-promotion-then-after-delete");
    void hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    expect(await recordType(a, "pod-B")).toBe("admitted");
    expect(harness.terminateEntered).toBe(0);

    // The first locator lock request is refused; every other request is granted in order.
    const fifo = new FifoWebLocks();
    const locatorRequests: Array<{ refused: boolean }> = [];
    Object.defineProperty(globalThis.navigator, "locks", {
      configurable: true,
      value: {
        request: (name: string, options: LockOptions, callback: () => Promise<unknown>) => {
          if (name === "phase-active-draft-pod") {
            const refused = locatorRequests.length === 0;
            locatorRequests.push({ refused });
            if (refused) return Promise.reject(new DOMException("refused", "AbortError"));
          }
          return fifo.request(name, options, callback);
        },
        query: () => Promise.resolve({ held: [], pending: [] }),
      },
    });
    void b.lifecycle.getState().leave(false);
    await new Promise((resolve) => setTimeout(resolve, 30));
    // The Leave waits for the landing initialization before it ends the pod.
    expect(harness.terminateEntered).toBe(0);
    release();
    await waitForStops(2);
    uninstallWebLocks();
    expect(harness.terminateEntered).toBe(1);
    expect(await recordType(a, "pod-B")).toBe("absent");
    expect(await recordType(a, "pod-A")).toBe("admitted");
    const requests = [...locatorRequests];

    const reader = await freshReader();

    expect(reader.outcome).toBe("absent");
    expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBeNull();
    // Reach: the landing settle was refused and the end settle ran before the delete.
    expect(requests).toEqual([{ refused: true }, { refused: false }]);
  });

  it.each(["let through", "refused"] as const)(
    "keeps the newer pod's locator when a resume that resolved to the committed pod publishes after the newer record landed, its landing settle %s",
    async (settle) => {
      const a = await newContext();
      await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
      const releaseB = openGate();
      const b = await newContext("gate-after-publication");
      const hosting = hostIn(b, "pod-B", "BBBBB");
      await waitForStops(1);
      const resolved = hold();
      let resolution: unknown = null;
      const reader = await newContext("none", (real) => ({
        resolveActiveDraftPod: async (...args: Parameters<PersistenceModule["resolveActiveDraftPod"]>) => {
          const result = await real.resolveActiveDraftPod(...args);
          if (resolution === null) {
            resolution = result;
            await resolved.held;
          }
          return result;
        },
      }));
      const resuming = reader.pod.getState().resumeHostedPod({ entry: "host", routeToken: 1, silent: true });
      await vi.waitFor(() => expect(resolution).not.toBeNull());
      if (settle === "refused") refuseLocatorStepsAfterTheLanding();
      releaseB();
      await expect(hosting).resolves.toEqual({ status: "opened" });
      uninstallWebLocks();
      expect(await recordType(b, "pod-B")).toBe("admitted");
      const landed = storedLocator();
      resolved.release();
      const outcome = await resuming;

      expect(outcome).not.toBe("resumed");
      expect(storedLocator()?.id).toBe("pod-B");
      const fresh = await freshReader();
      expect(fresh.outcome).toBe("resumed");
      expect(fresh.state).toMatchObject({ hostPersistenceId: "pod-B", roomCode: "BBBBB" });
      // Reach: the resume resolved to the committed pod while the newer record was absent.
      expect(resolution).toMatchObject({ via: "predecessor", pod: { id: "pod-A" }, loaded: { type: "admitted" } });
      expect(landed?.id).toBe("pod-B");
      expect(landed?.predecessor === undefined).toBe(settle === "let through");
    },
  );

  it("does not bring back the committed pod when a resume that resolved to it publishes after the newer pod landed and ended", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    const releaseB = openGate();
    const b = await newContext("gate-after-publication-then-after-delete");
    const hosting = hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    const resolved = hold();
    let resolution: unknown = null;
    const publications: unknown[] = [];
    const reader = await newContext("none", (real) => ({
      resolveActiveDraftPod: async (...args: Parameters<PersistenceModule["resolveActiveDraftPod"]>) => {
        const result = await real.resolveActiveDraftPod(...args);
        if (resolution === null) {
          resolution = result;
          await resolved.held;
        }
        return result;
      },
      publishDraftHostLocator: (...args: Parameters<PersistenceModule["publishDraftHostLocator"]>) => {
        publications.push(JSON.parse(args[0].next));
        return real.publishDraftHostLocator(...args);
      },
    }));
    const resuming = reader.pod.getState().resumeHostedPod({ entry: "host", routeToken: 1, silent: true });
    await vi.waitFor(() => expect(resolution).not.toBeNull());
    // Both settles of the newer pod are refused, so its locator still names the committed pod.
    refuseLocatorStepsAfterTheLanding();
    releaseB();
    await expect(hosting).resolves.toEqual({ status: "opened" });
    void b.lifecycle.getState().leave(false);
    await waitForStops(2);
    uninstallWebLocks();
    const ended = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
    resolved.release();
    const outcome = await resuming;

    // Reach: the resume resolved to the committed pod while the newer record was absent, and reached its publication.
    expect(resolution).toMatchObject({ via: "predecessor", pod: { id: "pod-A" }, loaded: { type: "admitted" } });
    expect(publications).toMatchObject([{ id: "pod-A" }]);
    expect(JSON.parse(ended!)).toMatchObject({ id: "pod-B", predecessor: { pod: { id: "pod-A" } } });
    expect(await recordType(a, "pod-B")).toBe("absent");
    expect(await recordType(a, "pod-A")).toBe("admitted");
    expect(outcome).not.toBe("resumed");
    expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(ended);
    const fresh = await freshReader();
    expect(fresh.outcome).toBe("absent");
    expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBeNull();
  });

  it("records the newer pod as the predecessor when its record landed after a later installation's turn read its locator", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    const releaseB = openGate();
    const b = await newContext("gate-after-publication");
    const hostingB = hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    const predicted = hold();
    let prediction: unknown;
    const c = await newContext("after-publication", (real) => ({
      resolveDraftHostLocatorPredecessor: async (...args: Parameters<PersistenceModule["resolveDraftHostLocatorPredecessor"]>) => {
        const result = await real.resolveDraftHostLocatorPredecessor(...args);
        prediction = result;
        await predicted.held;
        return result;
      },
    }));
    void hostIn(c, "pod-C", "CCCCC");
    await vi.waitFor(() => expect(prediction).toBeDefined());
    refuseLocatorStepsAfterTheLanding();
    releaseB();
    await expect(hostingB).resolves.toEqual({ status: "opened" });
    uninstallWebLocks();
    const landed = storedLocator();
    predicted.release();
    await waitForStops(2);
    const stored = storedLocator();

    expect(stored?.predecessor?.pod?.id).toBe("pod-B");
    const reader = await freshReader();
    expect(reader.outcome).toBe("resumed");
    expect(reader.state).toMatchObject({ hostPersistenceId: "pod-B", roomCode: "BBBBB" });
    // Reach: the turn read the newer locator while its record was absent, and
    // the newer pod landed with its predecessor still recorded.
    expect(prediction).toMatchObject({ id: "pod-A" });
    expect(landed?.id).toBe("pod-B");
    expect(landed?.predecessor?.pod?.id).toBe("pod-A");
    expect(stored?.id).toBe("pod-C");
    expect(await recordType(c, "pod-C")).toBe("absent");
  });

  it("still lands an installation whose predecessor was decided again at its locator write", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    const releaseB = openGate();
    const b = await newContext("gate-after-publication");
    const hostingB = hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    const predicted = hold();
    let prediction: unknown;
    const c = await newContext("none", (real) => ({
      resolveDraftHostLocatorPredecessor: async (...args: Parameters<PersistenceModule["resolveDraftHostLocatorPredecessor"]>) => {
        const result = await real.resolveDraftHostLocatorPredecessor(...args);
        prediction = result;
        await predicted.held;
        return result;
      },
    }));
    const hostingC = hostIn(c, "pod-C", "CCCCC");
    await vi.waitFor(() => expect(prediction).toBeDefined());
    refuseLocatorStepsAfterTheLanding();
    releaseB();
    await expect(hostingB).resolves.toEqual({ status: "opened" });
    uninstallWebLocks();
    const landed = storedLocator();
    predicted.release();

    await expect(hostingC).resolves.toEqual({ status: "opened" });
    expect(await recordType(c, "pod-C")).toBe("admitted");
    expect(storedLocator()?.id).toBe("pod-C");
    // Reach: the turn read the newer locator while its record was absent, and
    // the newer pod landed with its predecessor still recorded.
    expect(prediction).toMatchObject({ id: "pod-A" });
    expect(landed?.id).toBe("pod-B");
    expect(landed?.predecessor?.pod?.id).toBe("pod-A");
  });

  it("keeps a newer pod's locator when its record lands while a resume that read it absent is held before its clear", async () => {
    const releaseB = openGate();
    const b = await newContext("gate-after-publication");
    const hosting = hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    const firstLoad = hold();
    let firstResult: unknown = null;
    let loadsOfB = 0;
    const reader = await newContext("none", (real) => ({
      loadDraftHostSession: async (id: string) => {
        if (id !== "pod-B" || ++loadsOfB !== 1) return real.loadDraftHostSession(id);
        const result = await real.loadDraftHostSession(id);
        firstResult = result;
        await firstLoad.held;
        return result;
      },
    }));
    const resuming = reader.pod.getState().resumeHostedPod({ entry: "host", routeToken: 1, silent: true });
    await vi.waitFor(() => expect(firstResult).not.toBeNull());
    releaseB();
    await expect(hosting).resolves.toEqual({ status: "opened" });
    expect(await recordType(b, "pod-B")).toBe("admitted");
    firstLoad.release();
    const outcome = await resuming;

    expect(JSON.parse(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)!).id).toBe("pod-B");
    expect(outcome).toBe("initializationFailure");
    const { hostRecoveryFailure, configError } = reader.pod.getState();
    expect(hostRecoveryFailure?.kind).toBe("initializationFailure");
    expect(configError).toBe(reader.connectionError);
    expect(reader.isHostedPodRecoveryFailureCurrent(hostRecoveryFailure, 1)).toBe(true);
    const fresh = await freshReader();
    expect(fresh.outcome).toBe("resumed");
    expect(fresh.state).toMatchObject({ hostPersistenceId: "pod-B", roomCode: "BBBBB" });
    // Reach: the resume read the newer pod's record as absent before it landed.
    expect(firstResult).toMatchObject({ type: "absent" });
  });

  it("records a kept clear's failure against the locator as it stands when a progress write moved it during the clear", async () => {
    const releaseB = openGate();
    const b = await newContext("gate-after-publication");
    const hosting = hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    const firstLoad = hold();
    const secondLoad = hold();
    let firstResult: unknown = null;
    let loadsOfB = 0;
    let enteredAt = 0;
    let answeredAt = 0;
    const reader = await newContext("none", (real) => ({
      loadDraftHostSession: async (id: string) => {
        if (id !== "pod-B") return real.loadDraftHostSession(id);
        loadsOfB += 1;
        if (loadsOfB === 1) {
          const result = await real.loadDraftHostSession(id);
          firstResult = result;
          await firstLoad.held;
          return result;
        }
        if (loadsOfB === 2) {
          enteredAt = Date.now();
          await secondLoad.held;
          const result = await real.loadDraftHostSession(id);
          answeredAt = Date.now();
          return result;
        }
        return real.loadDraftHostSession(id);
      },
    }));
    const resuming = reader.pod.getState().resumeHostedPod({ entry: "host", routeToken: 1, silent: true });
    await vi.waitFor(() => expect(firstResult).not.toBeNull());
    releaseB();
    await expect(hosting).resolves.toEqual({ status: "opened" });
    expect(await recordType(b, "pod-B")).toBe("admitted");
    firstLoad.release();
    await vi.waitFor(() => expect(enteredAt).toBeGreaterThan(0));
    await saveProgress("BBBBB");
    secondLoad.release();
    const outcome = await resuming;

    // Reach: the held read answered within the bound, so the kept result comes from the landed record.
    expect(answeredAt - enteredAt).toBeLessThan(reader.persistence.DRAFT_HOST_LOCATOR_READ_BOUND_MS);
    expect(outcome).toBe("initializationFailure");
    expect(storedLocator()?.id).toBe("pod-B");
    const active = reader.persistence.inspectActiveDraftPod();
    const failure = reader.pod.getState().hostRecoveryFailure;
    expect(failure?.capture).toEqual(active.type === "present" ? active.capture : null);
    expect(reader.isHostedPodRecoveryFailureCurrent(failure, 1)).toBe(true);
    await expect(reader.pod.getState().resumeHostedPod({ routeToken: 2, expectedFailure: failure! }))
      .resolves.toBe("resumed");
    expect(reader.lifecycle.getState()).toMatchObject({ role: "host", hostPersistenceId: "pod-B" });
  });

  it("keeps a newer pod's locator when it lands and saves progress after the clear's read answered absent", async () => {
    const releaseB = openGate();
    const b = await newContext("gate-after-publication");
    const hosting = hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    const secondLoad = hold();
    let secondResult: unknown = null;
    let loadsOfB = 0;
    let answeredAt = 0;
    let releasedAt = 0;
    const reader = await newContext("none", (real) => ({
      loadDraftHostSession: async (id: string) => {
        if (id !== "pod-B") return real.loadDraftHostSession(id);
        loadsOfB += 1;
        if (loadsOfB !== 2) return real.loadDraftHostSession(id);
        const result = await real.loadDraftHostSession(id);
        secondResult = result;
        answeredAt = Date.now();
        await secondLoad.held;
        return result;
      },
    }));
    const resuming = reader.pod.getState().resumeHostedPod({ entry: "host", routeToken: 1, silent: true });
    await vi.waitFor(() => expect(secondResult).not.toBeNull());
    releaseB();
    await expect(hosting).resolves.toEqual({ status: "opened" });
    expect(await recordType(b, "pod-B")).toBe("admitted");
    await saveProgress("BBBBB");
    releasedAt = Date.now();
    secondLoad.release();
    const outcome = await resuming;

    // Reach: the clear's read answered absent before the record landed, and was released inside the bound.
    expect(secondResult).toMatchObject({ type: "absent" });
    expect(releasedAt - answeredAt).toBeLessThan(reader.persistence.DRAFT_HOST_LOCATOR_READ_BOUND_MS);
    expect(storedLocator()?.id).toBe("pod-B");
    expect(outcome).toBe("initializationFailure");
    const failure = reader.pod.getState().hostRecoveryFailure;
    expect(reader.isHostedPodRecoveryFailureCurrent(failure, 1)).toBe(true);
    const fresh = await freshReader();
    expect(fresh.outcome).toBe("resumed");
    expect(fresh.state).toMatchObject({ hostPersistenceId: "pod-B", roomCode: "BBBBB" });
  });

  it("keeps a newer pod's locator and reports a connection failure when the resume's clear is refused its transaction", async () => {
    const b = await newContext("after-publication");
    void hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    const published = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
    const reader = await newContext();
    installRefusingWebLocks(new DOMException("refused", "AbortError"));
    const outcome = await reader.pod.getState().resumeHostedPod({ entry: "host", routeToken: 1, silent: true });
    uninstallWebLocks();

    // Reach: the newer pod's record is absent, so only the refused transaction keeps its locator.
    expect(await recordType(reader, "pod-B")).toBe("absent");
    expect(outcome).toBe("initializationFailure");
    expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(published);
    const failure = reader.pod.getState().hostRecoveryFailure;
    expect(reader.isHostedPodRecoveryFailureCurrent(failure, 1)).toBe(true);
    expect(reader.pod.getState().configError).toBe(reader.connectionError);
  });

  it("keeps a newer pod's landing out of a resume's locator publication held after reading its record and the landing mark", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    const releaseB = openGate();
    const b = await newContext("gate-after-publication");
    const hostingB = hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    const published = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
    const fifo = installSharedLocks();
    const resumer = await newContextHoldingReads("phase-draft-host:pod-A", (real, reads) => ({
      publishDraftHostLocator: (...args: Parameters<PersistenceModule["publishDraftHostLocator"]>) => {
        reads.armed = true;
        return real.publishDraftHostLocator(...args);
      },
    }));
    try {
      const resuming = resumer.context.pod.getState().resumeHostedPod({ entry: "host", routeToken: 1, silent: true });
      await vi.waitFor(() => expect(resumer.reads.held).toBe(1));
      const started = settledFlag(hostingB);
      releaseB();
      await waitForQueuedLocatorStep(fifo);

      // While the resume's step is held, the newer record does not land and its start does not return.
      expect(await recordType(a, "pod-B")).toBe("absent");
      expect(started.settled).toBe(false);
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(published);
      resumer.release();
      const outcome = await resuming;
      const startedB = await hostingB;
      const stored = storedLocator();
      const recordB = await recordType(a, "pod-B");
      const fresh = await freshReader();

      expect(fresh.outcome).toBe("resumed");
      expect(fresh.state.hostPersistenceId).toBe(stored?.id);
      expect(recordB === "admitted").toBe(stored?.id === "pod-B");
      // Reach: the resume recovered the committed pod and the newer start was refused before it landed.
      expect(outcome).toBe("resumed");
      expect(stored?.id).toBe("pod-A");
      expect(startedB).toMatchObject({ status: "failed" });
      expect(JSON.parse(published!)).toMatchObject({ id: "pod-B", predecessor: { pod: { id: "pod-A" } } });
    } finally {
      resumer.release();
      releaseB();
    }
  });

  it.each([
    ["the landing mark", "phase-active-draft-pod-landing"],
    ["the committed pod's record", "phase-draft-host:pod-A"],
  ] as const)(
    "leads to no committed pod but the newer one when it lands while a later start's locator publication is held before reading %s",
    async (_read, key) => {
      const a = await newContext();
      await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
      const releaseB = openGate();
      const b = await newContext("gate-after-publication");
      const hostingB = hostIn(b, "pod-B", "BBBBB");
      await waitForStops(1);
      const published = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
      const fifo = installSharedLocks();
      const starter = await newContextHoldingReads(key, (real, reads) => ({
        publishDraftHostLocator: async (...args: Parameters<PersistenceModule["publishDraftHostLocator"]>) => {
          reads.armed = true;
          await real.publishDraftHostLocator(...args);
          await stopHere(false);
        },
      }));
      try {
        void hostIn(starter.context, "pod-C", "CCCCC");
        await vi.waitFor(() => expect(starter.reads.held).toBe(1));
        const started = settledFlag(hostingB);
        releaseB();
        await waitForQueuedLocatorStep(fifo);

        expect(await recordType(a, "pod-B")).toBe("absent");
        expect(started.settled).toBe(false);
        expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(published);
        starter.release();
        await waitForStops(2);
        const startedB = await hostingB;
        const stored = storedLocator();
        const recordB = await recordType(a, "pod-B");
        const fresh = await freshReader();

        // A reader leads to the newer pod whenever its record is admitted, and never to the committed pod then.
        expect(recordB === "admitted" && fresh.state.hostPersistenceId !== "pod-B").toBe(false);
        // Reach: the later start published over the newer locator and stopped before its own record landed.
        expect(stored?.id).toBe("pod-C");
        expect(await recordType(a, "pod-C")).toBe("absent");
        expect(stored?.predecessor?.pod?.id).toBe("pod-A");
        expect(startedB).toMatchObject({ status: "failed" });
        expect(recordB).toBe("absent");
        expect(fresh.outcome).toBe("resumed");
        expect(fresh.state.hostPersistenceId).toBe("pod-A");
      } finally {
        starter.release();
        releaseB();
      }
    },
  );

  it.each([
    ["the landing mark", "phase-active-draft-pod-landing"],
    ["the ended pod's record", "phase-draft-host:pod-A"],
  ] as const)(
    "never removes a newer pod's locator over its landed record when it lands while a resume's clear is held before reading %s",
    async (_read, key) => {
      const a = await newContext();
      await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
      const releaseB = openGate();
      const b = await newContext("gate-after-publication");
      const hostingB = hostIn(b, "pod-B", "BBBBB");
      await waitForStops(1);
      const published = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
      // The pod the newer locator names as its predecessor ends, so a reader finds nothing to resume behind it.
      await a.lifecycle.getState().leave(false);
      expect(await recordType(a, "pod-A")).toBe("absent");
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(published);
      const fifo = installSharedLocks();
      const resumer = await newContextHoldingReads(key, (real, reads) => ({
        clearActiveDraftPodIfUnresumable: (...args: Parameters<PersistenceModule["clearActiveDraftPodIfUnresumable"]>) => {
          reads.armed = true;
          return real.clearActiveDraftPodIfUnresumable(...args);
        },
      }));
      try {
        const resuming = resumer.context.pod.getState().resumeHostedPod({ entry: "host", routeToken: 1, silent: true });
        await vi.waitFor(() => expect(resumer.reads.held).toBe(1));
        const started = settledFlag(hostingB);
        releaseB();
        await waitForQueuedLocatorStep(fifo);

        expect(await recordType(a, "pod-B")).toBe("absent");
        expect(started.settled).toBe(false);
        expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(published);
        resumer.release();
        const outcome = await resuming;
        const startedB = await hostingB;
        const recordB = await recordType(a, "pod-B");
        const stored = storedLocator();
        const fresh = await freshReader();

        // A locator whose record is admitted stays: a reader resumes the newer pod whenever its record landed.
        expect(recordB === "admitted" && fresh.state.hostPersistenceId !== "pod-B").toBe(false);
        // Reach: the clear removed the newer locator while its record was absent, and the newer start was refused.
        expect(outcome).toBe("absent");
        expect(stored).toBeNull();
        expect(startedB).toMatchObject({ status: "failed" });
        expect(recordB).toBe("absent");
        expect(fresh.outcome).toBe("absent");
      } finally {
        resumer.release();
        releaseB();
      }
    },
  );

  it("refuses a newer pod's landing whose locator step waits past the lock wait, and restores the locator it published", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    const committed = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
    const releaseB = openGate();
    const b = await newContext("gate-after-publication");
    const bTransactions = await import("../../services/crossTabTransaction");
    const hostingB = hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    const published = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
    const holder = await newContext();
    const held = hold();
    const fifo = new FifoWebLocks();
    const locatorRequests: string[] = [];
    Object.defineProperty(globalThis.navigator, "locks", {
      configurable: true,
      value: {
        request: (name: string, options: LockOptions, callback: () => Promise<unknown>) => {
          const answered = fifo.request(name, options, callback);
          if (name === "phase-active-draft-pod") {
            const index = locatorRequests.push("pending") - 1;
            // Only the request after the holder's waits with the short lock wait.
            if (index === 1) bTransactions.setCrossTabTxnLockWaitForTests(null);
            void answered.then(
              () => { locatorRequests[index] = "done"; },
              () => {
                locatorRequests[index] = "refused";
                if (index === 1) held.release();
              },
            );
          }
          return answered;
        },
        query: () => fifo.query(),
      },
    });
    let holderRead = false;
    const capture = holder.persistence.inspectActiveDraftPod();
    if (capture.type !== "present") throw new Error("No stored locator");
    const holding = holder.persistence.clearActiveDraftPodIfUnresumable(capture.capture, async (id) => {
      holderRead = true;
      await held.held;
      return holder.persistence.loadDraftHostSession(id);
    });
    await vi.waitFor(() => expect(holderRead).toBe(true));
    bTransactions.setCrossTabTxnLockWaitForTests(100);
    try {
      releaseB();
      const startedB = await hostingB;

      expect(startedB).toMatchObject({ status: "failed" });
      expect(await recordType(a, "pod-B")).toBe("absent");
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(committed);
      const fresh = await freshReader();
      expect(fresh.outcome).toBe("resumed");
      expect(fresh.state).toMatchObject({ hostPersistenceId: "pod-A", roomCode: "AAAAA" });
      // Reach: the newer pod's locator step was refused while another context held the locator's transaction.
      expect(locatorRequests.slice(0, 2)).toEqual(["done", "refused"]);
      await expect(holding).resolves.toMatchObject({ type: "kept" });
      expect(JSON.parse(published!)).toMatchObject({ id: "pod-B", predecessor: { pod: { id: "pod-A" } } });
    } finally {
      bTransactions.setCrossTabTxnLockWaitForTests(null);
      held.release();
      releaseB();
    }
  });

  it("ends a resume whose clear finds the locator gone with nothing to resume and the setup procedure", async () => {
    const b = await newContext("after-publication");
    void hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    const secondLoad = hold();
    let loadsOfB = 0;
    let enteredAt = 0;
    let answeredAt = 0;
    const held = await newContext("none", (real) => ({
      loadDraftHostSession: async (id: string) => {
        if (id !== "pod-B" || ++loadsOfB !== 2) return real.loadDraftHostSession(id);
        enteredAt = Date.now();
        await secondLoad.held;
        const result = await real.loadDraftHostSession(id);
        answeredAt = Date.now();
        return result;
      },
    }));
    const other = await newContext();
    const resuming = held.pod.getState().resumeHostedPod({ entry: "host", routeToken: 1, silent: true });
    await vi.waitFor(() => expect(enteredAt).toBeGreaterThan(0));
    await expect(other.pod.getState().resumeHostedPod({ entry: "host", routeToken: 1, silent: true }))
      .resolves.toBe("absent");
    expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBeNull();
    secondLoad.release();
    const outcome = await resuming;

    // Reach: the held read answered within the bound, so the result comes from the removed locator.
    expect(answeredAt - enteredAt).toBeLessThan(held.persistence.DRAFT_HOST_LOCATOR_READ_BOUND_MS);
    expect(outcome).toBe("absent");
    expect(held.pod.getState().hostRecoveryFailure).toBeNull();
    await vi.waitFor(() => expect(held.pod.getState().allowedPodSizes).not.toBeNull());
  });
  it.each(["let through", "refused"] as const)(
    "opens nothing and shows the newer pod when the card showed the committed pod and the newer record landed before the click, its landing settle %s",
    async (settle) => {
      const a = await newContext();
      await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
      const releaseB = openGate();
      const b = await newContext("gate-after-publication");
      const hosting = hostIn(b, "pod-B", "BBBBB");
      await waitForStops(1);
      const reader = await newContext();
      const visits = renderPages(await pagesOfLastContext());
      const card = await activePodCard();
      expect(within(card).getByText("Room AAAAA")).toBeInTheDocument();
      if (settle === "refused") refuseLocatorStepsAfterTheLanding();
      releaseB();
      await expect(hosting).resolves.toEqual({ status: "opened" });
      uninstallWebLocks();
      // Reach: the newer record landed after the card read, and the card has not read again.
      expect(await recordType(b, "pod-B")).toBe("admitted");
      expect(storedLocator()?.predecessor === undefined).toBe(settle === "let through");
      expect(within(card).getByText("Room AAAAA")).toBeInTheDocument();

      await userEvent.setup().click(card);
      await entryEnded(reader, visits);

      expect(reader.lifecycle.getState().hostPersistenceId).toBeNull();
      expect(harness.hosts.filter((host) => host.roomCode === "BBBBB")).toHaveLength(1);
      expect(reader.pod.getState().hostRecoveryFailure).toBeNull();
      expect(visits).toEqual([
        { path: "/draft", state: null },
        { path: "/draft-pod?entry=host", state: shownA },
        { path: "/draft", state: null },
      ]);
      const shown = await activePodCard();
      await vi.waitFor(() => expect(within(shown).getByText("Room BBBBB")).toBeInTheDocument());
      expect(storedLocator()?.id).toBe("pod-B");
    },
    10_000,
  );

  it("opens the committed pod the card showed when the newer installation is still interrupted at the click", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    const b = await newContext("after-publication");
    void hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    const reader = await newContext();
    const visits = renderPages(await pagesOfLastContext());
    const card = await activePodCard();
    expect(within(card).getByText("Room AAAAA")).toBeInTheDocument();
    // Reach: the newer locator is stored and its record never landed.
    expect(storedLocator()?.id).toBe("pod-B");
    expect(await recordType(b, "pod-B")).toBe("absent");

    await userEvent.setup().click(card);
    await entryEnded(reader, visits);

    expect(reader.lifecycle.getState()).toMatchObject({ role: "host", hostPersistenceId: "pod-A", roomCode: "AAAAA" });
    expect(reader.pod.getState().hostRecoveryFailure).toBeNull();
    expect(visits).toEqual([
      { path: "/draft", state: null },
      { path: "/draft-pod?entry=host", state: shownA },
    ]);
  });

  it.each([
    ["refused", "after its resolution"],
    ["let through", "after its resolution"],
    ["refused", "before its locator publication"],
    ["let through", "before its locator publication"],
  ] as const)(
    "opens nothing and records no failure when the newer record lands, its landing settle %s, while the entry the card bound to the committed pod is held %s",
    async (settle, where) => {
      const a = await newContext();
      await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
      const releaseB = openGate();
      const b = await newContext("gate-after-publication");
      const hosting = hostIn(b, "pod-B", "BBBBB");
      await waitForStops(1);
      const held = hold();
      let reached = false;
      let resolution: unknown = null;
      const refusals: unknown[] = [];
      const reader = await newContext("none", (real) => ({
        resolveActiveDraftPod: async (...args: Parameters<PersistenceModule["resolveActiveDraftPod"]>) => {
          const result = await real.resolveActiveDraftPod(...args);
          if (where === "after its resolution" && resolution === null) {
            resolution = result;
            reached = true;
            await held.held;
          }
          return result;
        },
        publishDraftHostLocator: async (...args: Parameters<PersistenceModule["publishDraftHostLocator"]>) => {
          if (where === "before its locator publication" && !reached) {
            reached = true;
            await held.held;
          }
          try {
            return await real.publishDraftHostLocator(...args);
          } catch (error) {
            refusals.push(error);
            throw error;
          }
        },
      }));
      const visits = renderPages(await pagesOfLastContext());
      const card = await activePodCard();
      expect(within(card).getByText("Room AAAAA")).toBeInTheDocument();
      await userEvent.setup().click(card);
      await vi.waitFor(() => expect(reached).toBe(true));
      if (settle === "refused") refuseLocatorStepsAfterTheLanding();
      releaseB();
      await expect(hosting).resolves.toEqual({ status: "opened" });
      uninstallWebLocks();
      expect(await recordType(b, "pod-B")).toBe("admitted");
      held.release();
      await entryEnded(reader, visits);

      expect(reader.pod.getState().hostRecoveryFailure).toBeNull();
      expect(reader.lifecycle.getState().hostPersistenceId).toBeNull();
      expect(harness.hosts.filter((host) => host.roomCode === "BBBBB")).toHaveLength(1);
      expect(visits).toEqual([
        { path: "/draft", state: null },
        { path: "/draft-pod?entry=host", state: shownA },
        { path: "/draft", state: null },
      ]);
      const shown = await activePodCard();
      await vi.waitFor(() => expect(within(shown).getByText("Room BBBBB")).toBeInTheDocument());
      expect(storedLocator()?.id).toBe("pod-B");
      // Reach: the entry went on to publish the committed pod's locator and the publication refused it.
      if (where === "after its resolution") expect(resolution).toMatchObject({ via: "predecessor", pod: { id: "pod-A" } });
      expect(refusals).toHaveLength(1);
      expect(String(refusals[0])).toContain("Draft host locator changed");
    },
  );

  it.each(["refused", "let through"] as const)(
    "opens nothing and records no failure when the newer record lands, its landing settle %s, and its host saves progress while the entry the card bound to the committed pod is held after its resolution",
    async (settle) => {
      const a = await newContext();
      await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
      const releaseB = openGate();
      const b = await newContext("gate-after-publication");
      const hosting = hostIn(b, "pod-B", "BBBBB");
      await waitForStops(1);
      const held = hold();
      let reached = false;
      let resolution: unknown = null;
      const refusals: unknown[] = [];
      const reader = await newContext("none", (real) => ({
        resolveActiveDraftPod: async (...args: Parameters<PersistenceModule["resolveActiveDraftPod"]>) => {
          const result = await real.resolveActiveDraftPod(...args);
          if (resolution === null) {
            resolution = result;
            reached = true;
            await held.held;
          }
          return result;
        },
        publishDraftHostLocator: async (...args: Parameters<PersistenceModule["publishDraftHostLocator"]>) => {
          try {
            return await real.publishDraftHostLocator(...args);
          } catch (error) {
            refusals.push(error);
            throw error;
          }
        },
      }));
      const visits = renderPages(await pagesOfLastContext());
      const card = await activePodCard();
      expect(within(card).getByText("Room AAAAA")).toBeInTheDocument();
      await userEvent.setup().click(card);
      await vi.waitFor(() => expect(reached).toBe(true));
      if (settle === "refused") refuseLocatorStepsAfterTheLanding();
      releaseB();
      await expect(hosting).resolves.toEqual({ status: "opened" });
      uninstallWebLocks();
      expect(await recordType(b, "pod-B")).toBe("admitted");
      const updatedAt = () => (JSON.parse(localStorage.getItem(ACTIVE_DRAFT_POD_KEY) ?? "{}") as { updatedAt?: unknown }).updatedAt;
      const landedAt = updatedAt();
      await saveProgress("BBBBB");
      held.release();
      await entryEnded(reader, visits);

      expect(reader.pod.getState().hostRecoveryFailure).toBeNull();
      expect(reader.lifecycle.getState().hostPersistenceId).toBeNull();
      expect(harness.hosts.filter((host) => host.roomCode === "BBBBB")).toHaveLength(1);
      expect(visits).toEqual([
        { path: "/draft", state: null },
        { path: "/draft-pod?entry=host", state: shownA },
        { path: "/draft", state: null },
      ]);
      const shown = await activePodCard();
      await vi.waitFor(() => expect(within(shown).getByText("Room BBBBB")).toBeInTheDocument());
      expect(storedLocator()?.id).toBe("pod-B");
      // Reach: the entry resolved to the committed pod, the progress write moved
      // the locator it captured, and no publication was attempted.
      expect(resolution).toMatchObject({ via: "predecessor", pod: { id: "pod-A" } });
      expect(updatedAt()).not.toBe(landedAt);
      expect(refusals).toHaveLength(0);
    },
  );

  it("opens nothing and returns to the landing page when the newer pod lands and ends while the entry the card bound to the committed pod is held after its resolution", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    const releaseB = openGate();
    const b = await newContext("gate-after-publication");
    const hosting = hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    const held = hold();
    let reached = false;
    let resolution: unknown = null;
    const reader = await newContext("none", (real) => ({
      resolveActiveDraftPod: async (...args: Parameters<PersistenceModule["resolveActiveDraftPod"]>) => {
        const result = await real.resolveActiveDraftPod(...args);
        if (resolution === null) {
          resolution = result;
          reached = true;
          await held.held;
        }
        return result;
      },
    }));
    try {
      const visits = renderPages(await pagesOfLastContext());
      const card = await activePodCard();
      expect(within(card).getByText("Room AAAAA")).toBeInTheDocument();
      await userEvent.setup().click(card);
      await vi.waitFor(() => expect(reached).toBe(true));
      releaseB();
      await expect(hosting).resolves.toEqual({ status: "opened" });
      expect(await recordType(b, "pod-B")).toBe("admitted");
      await b.lifecycle.getState().leave(false);
      // Reach: the newer pod ended, so the stored locator leads nowhere.
      expect(storedLocator()).toBeNull();
      held.release();
      await entryEnded(reader, visits);

      expect(resolution).toMatchObject({ via: "predecessor", pod: { id: "pod-A" } });
      expect(reader.lifecycle.getState().hostPersistenceId).toBeNull();
      expect(reader.pod.getState().hostRecoveryFailure).toBeNull();
      expect(visits.at(-1)?.path).toBe("/draft");
      await vi.waitFor(() => expect(screen.queryByRole("button", { name: /Premier Pod/ })).toBeNull());
    } finally {
      held.release();
      releaseB();
    }
  });

  it("opens nothing on a retry the card bound to the committed pod when the newer record landed after the failure", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    const releaseB = openGate();
    const b = await newContext("gate-after-publication");
    const hosting = hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    const reader = await newContext();
    const visits = renderPages(await pagesOfLastContext());
    const card = await activePodCard();
    expect(within(card).getByText("Room AAAAA")).toBeInTheDocument();
    const user = userEvent.setup();
    // The entry's own locator step is refused, so its recovery of the committed pod fails while the locator still leads to it.
    installRefusingWebLocks(new DOMException("refused", "AbortError"));
    await user.click(card);
    const retry = await screen.findByRole("button", { name: "Try Reconnecting" });
    expect(reader.pod.getState().hostRecoveryFailure).not.toBeNull();
    uninstallWebLocks();
    releaseB();
    await expect(hosting).resolves.toEqual({ status: "opened" });
    expect(await recordType(b, "pod-B")).toBe("admitted");

    await user.click(retry);
    await vi.waitFor(() => expect(visits.at(-1)?.path === "/draft" || reader.lifecycle.getState().hostPersistenceId !== null).toBe(true), { timeout: 5000 });

    expect(reader.lifecycle.getState().hostPersistenceId).toBeNull();
    expect(harness.hosts.filter((host) => host.roomCode === "BBBBB")).toHaveLength(1);
    expect(reader.pod.getState().hostRecoveryFailure).toBeNull();
    expect(visits).toEqual([
      { path: "/draft", state: null },
      { path: "/draft-pod?entry=host", state: shownA },
      { path: "/draft", state: null },
    ]);
    const shown = await activePodCard();
    await vi.waitFor(() => expect(within(shown).getByText("Room BBBBB")).toBeInTheDocument());
  });

  it.each(["let through", "refused"] as const)(
    "shows the newer pod on the card without a remount when its record lands in another context, its landing settle %s",
    async (settle) => {
      const a = await newContext();
      await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
      const releaseB = openGate();
      const b = await newContext("gate-after-publication");
      const hosting = hostIn(b, "pod-B", "BBBBB");
      await waitForStops(1);
      await newContext();
      renderPages(await pagesOfLastContext());
      const card = await activePodCard();
      expect(within(card).getByText("Room AAAAA")).toBeInTheDocument();
      const before = storageSnapshot();
      if (settle === "refused") refuseLocatorStepsAfterTheLanding();
      else installSharedLocks();
      releaseB();
      await expect(hosting).resolves.toEqual({ status: "opened" });
      uninstallWebLocks();
      expect(await recordType(b, "pod-B")).toBe("admitted");

      const changed = deliverStorageEventsSince(before);

      await vi.waitFor(() => expect(within(card).getByText("Room BBBBB")).toBeInTheDocument());
      expect(within(card).queryByText("Room AAAAA")).toBeNull();
      expect(screen.getByRole("button", { name: /Premier Pod/ })).toBe(card);
      // Reach: with the settle refused only the locator resource's generation announced the landing.
      expect(changed).toEqual(settle === "refused"
        ? ["phase-active-draft-pod-generation"]
        : ["phase-active-draft-pod", "phase-active-draft-pod-generation"]);
    },
  );

  it("shows the newer pod on the card of the context whose record lands, with no storage event", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    const releaseB = openGate();
    const b = await newContext("gate-after-publication");
    const pages = await pagesOfLastContext();
    const hosting = hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    renderPages(pages);
    const card = await activePodCard();
    expect(within(card).getByText("Room AAAAA")).toBeInTheDocument();
    const dispatched = vi.spyOn(window, "dispatchEvent");

    releaseB();
    await expect(hosting).resolves.toEqual({ status: "opened" });

    await vi.waitFor(() => expect(within(card).getByText("Room BBBBB")).toBeInTheDocument());
    expect(dispatched.mock.calls.filter(([event]) => event instanceof StorageEvent)).toEqual([]);
    dispatched.mockRestore();
    // Reach: the record landed with no lock manager, so no generation was published either.
    expect(await recordType(b, "pod-B")).toBe("admitted");
    expect(localStorage.getItem("phase-active-draft-pod-generation")).toBeNull();
  });
  it("opens nothing in the context hosting the newer pod when its card still showed the committed pod at the click", async () => {
    const a = await newContext();
    await expect(hostIn(a, "pod-A", "AAAAA")).resolves.toEqual({ status: "opened" });
    const releaseB = openGate();
    const reread = hold();
    let reads = 0;
    const b = await newContext("gate-after-publication", (real) => ({
      loadResolvedActiveDraftPod: async () => {
        reads += 1;
        if (reads >= 2) await reread.held;
        return real.loadResolvedActiveDraftPod();
      },
    }));
    const pages = await pagesOfLastContext();
    const hosting = hostIn(b, "pod-B", "BBBBB");
    await waitForStops(1);
    const visits = renderPages(pages);
    const card = await activePodCard();
    expect(within(card).getByText("Room AAAAA")).toBeInTheDocument();
    releaseB();
    await expect(hosting).resolves.toEqual({ status: "opened" });
    // Any later read of the card is held, so the card still shows what it read before the landing.
    expect(within(card).getByText("Room AAAAA")).toBeInTheDocument();
    expect(b.lifecycle.getState()).toMatchObject({ role: "host", hostPersistenceId: "pod-B", roomCode: "BBBBB" });

    const entry = vi.spyOn(b.pod.getState(), "resumeHostedPod");
    await userEvent.setup().click(card);
    await vi.waitFor(() => expect(entry).toHaveBeenCalledTimes(1));
    const outcome = await entry.mock.results[0]!.value;

    expect(outcome).toBe("moved");
    await vi.waitFor(() => expect(visits).toHaveLength(3));
    expect(visits).toEqual([
      { path: "/draft", state: null },
      { path: "/draft-pod?entry=host", state: shownA },
      { path: "/draft", state: null },
    ]);
    expect(b.lifecycle.getState()).toMatchObject({ role: "host", hostPersistenceId: "pod-B", roomCode: "BBBBB" });
    expect(b.pod.getState().hostRecoveryFailure).toBeNull();
    reread.release();
    const shown = await activePodCard();
    await vi.waitFor(() => expect(within(shown).getByText("Room BBBBB")).toBeInTheDocument());
  });
});

import "fake-indexeddb/auto";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clear as idbClear } from "idb-keyval";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import type { ReactNode } from "react";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { draftProcedureFixture } from "../../adapter/__tests__/draftProcedureFixture";
import type { RestorableDraftSessionVerdict } from "../../adapter/draft-adapter";
import type { ActiveDraftPodMeta, PersistedDraftHostSession } from "../../services/draftPersistence";

/**
 * Drives host recovery through the real page, pod store, lifecycle store,
 * host wrapper and saved pod storage: the active pod record lives in
 * localStorage and the host session in IndexedDB. Only the peer, the
 * engine-backed host, the guest seat, the procedure loader and the page chrome are stubbed.
 */
const mocks = vi.hoisted(() => ({
  draftProcedure: vi.fn(),
  checkRestorableSession: vi.fn(),
  hostRoom: vi.fn(),
  restoreRefusal: null as string | null,
  hosts: [] as Array<{
    dispose: ReturnType<typeof vi.fn>;
    startDraft: ReturnType<typeof vi.fn>;
  }>,
}));

vi.mock("@wasm/draft", () => ({ default: vi.fn(async () => {}) }));

vi.mock("../../network/connection", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../network/connection")>()),
  hostRoom: mocks.hostRoom,
  joinRoom: vi.fn(async () => ({
    conn: { peer: "held-host-peer" },
    peer: { id: "guest-peer", destroy: vi.fn() },
    closeConn: vi.fn(),
    destroyPeer: vi.fn(),
  })),
}));

vi.mock("../../adapter/p2p-draft-guest", () => ({
  P2PDraftGuest: vi.fn().mockImplementation(function () {
    return {
      onEvent: () => () => {},
      initialize: vi.fn(async () => {}),
      leave: vi.fn(async () => {}),
      dispose: vi.fn(),
      get isRecoveryRevoked() {
        return false;
      },
      view: null,
      seat: null,
      token: null,
    };
  }),
}));

vi.mock("../../adapter/p2p-draft-host", async () => {
  const persistence = await import("../../services/draftPersistence");
  return {
    P2PDraftHost: class {
      private persistenceId?: string;
      private storageOwner: import("../../services/draftPersistence").DraftHostSessionOwner | null = null;
      private retired = false;
      private blocked = false;
      readonly dispose = vi.fn(async () => {
        if (this.storageOwner) {
          persistence.releaseDraftHostSession(this.storageOwner);
          this.storageOwner = null;
        }
      });
      readonly startDraft = vi.fn(async () => {});
      readonly onEvent = vi.fn(() => vi.fn());

      constructor(...args: unknown[]) {
        this.persistenceId = args[9] as string | undefined;
        mocks.hosts.push(this);
      }

      get installedStorageOwner() { return this.storageOwner; }
      get storageId() { return this.persistenceId ?? null; }
      get canResumeInstallation() { return !this.retired && !this.blocked; }

      async prepareProcedure() {}
      async quiesceInstallation() {}
      async captureInstallation() {}
      async prepareInstallation(_lease: unknown, _transfer: unknown, session: PersistedDraftHostSession | null) {
        if (session) {
          await this.restoreFromPersisted();
        }
        await this.initialize();
        return null;
      }
      activateInstallation(owner: import("../../services/draftPersistence").DraftHostSessionOwner | null) {
        this.storageOwner = owner;
      }
      publishInstallation() {}
      resumeInstallation(owner: import("../../services/draftPersistence").DraftHostSessionOwner | null) {
        this.storageOwner = owner;
      }
      retireInstallation() {
        this.retired = true;
        if (this.storageOwner) {
          persistence.releaseDraftHostSession(this.storageOwner);
          this.storageOwner = null;
        }
      }
      blockInstallation() {
        this.blocked = true;
        if (this.storageOwner) {
          persistence.releaseDraftHostSession(this.storageOwner);
          this.storageOwner = null;
        }
      }
      async initialize() {}
      async restoreFromPersisted() {
        // draft-wasm's import throws its refusal text as a string.
        if (mocks.restoreRefusal !== null) throw mocks.restoreRefusal;
        return null;
      }
      getHostWorkspaceState() { return null; }
      async terminateDraft() {
        if (this.storageOwner) {
          await persistence.clearOwnedDraftHostSession(this.storageOwner);
          persistence.releaseDraftHostSession(this.storageOwner);
          this.storageOwner = null;
        }
        await this.dispose();
      }
    },
  };
});

vi.mock("../../adapter/draft-adapter", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../adapter/draft-adapter")>()),
  DraftAdapter: class {
    draftProcedure = mocks.draftProcedure;
    checkRestorableSession = mocks.checkRestorableSession;
  },
}));

vi.mock("../../components/chrome/ScreenChrome", () => ({ ScreenChrome: () => null }));
vi.mock("../../components/menu/MenuShell", () => ({
  MenuShell: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
vi.mock("../../components/draft/HostControls", () => {
  const empty: readonly [] = [];
  return { HostControls: () => null, useHostDraftTopActions: () => empty };
});
vi.mock("../../components/draft/SetSelector", () => ({ SetSelector: () => null }));

import { DraftPodPage } from "../DraftPodPage";
import { isHostedPodRecoveryInFlight, useDraftPodStore } from "../../stores/draftPodStore";
import {
  DRAFT_RECOVERY_CONNECTION_ERROR,
  DRAFT_RECOVERY_INCOMPATIBLE_ERROR,
  DRAFT_RECOVERY_UNREADABLE_ERROR,
  useMultiplayerDraftStore,
} from "../../stores/multiplayerDraftStore";
import { useConnectivityStore } from "../../stores/connectivityStore";
import {
  getDraftStore,
  inspectActiveDraftPod,
  loadDraftHostSession,
  saveActiveDraftPod,
  saveDraftHostSession,
} from "../../services/draftPersistence";

const savedPod: PersistedDraftHostSession = {
  persistenceId: "owner-b",
  roomCode: "BBBBB",
  kind: "Premier",
  podSize: 4,
  hostDisplayName: "Host",
  tournamentFormat: "Swiss",
  podPolicy: "Competitive",
  seatTokens: { 0: "host" },
  seatNames: { 0: "Host" },
  kickedTokens: [],
  draftStarted: false,
  draftCode: "BBBBB",
  draftSessionJson: null,
  poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
};

let seededAt = 0;

function savedRecord(overrides: Partial<ActiveDraftPodMeta> = {}): ActiveDraftPodMeta {
  return {
    id: savedPod.persistenceId,
    roomCode: savedPod.roomCode,
    kind: savedPod.kind,
    podSize: savedPod.podSize,
    hostDisplayName: savedPod.hostDisplayName,
    tournamentFormat: savedPod.tournamentFormat,
    podPolicy: savedPod.podPolicy,
    phase: "lobby",
    pickCount: 0,
    updatedAt: seededAt,
    ...overrides,
  };
}

function peerFor(roomCode: string) {
  return {
    roomCode,
    peerId: `peer-${roomCode}`,
    peer: { destroy: vi.fn() },
    onGuestConnected: vi.fn(() => vi.fn()),
    destroy: vi.fn(),
  };
}

function renderAt(path: string) {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <DraftPodPage />
    </MemoryRouter>,
  );
}

/**
 * A saved draft session from the fixture draft-wasm's own test checks:
 * draft-core's serialization of a session, and the draft engine's answer to the
 * saved-session check.
 */
function savedSession(name: string): { text: string; verdict: RestorableDraftSessionVerdict } {
  const fixture = JSON.parse(readFileSync(resolve(
    dirname(fileURLToPath(import.meta.url)),
    "../../../../fixtures/draft-contract/fifo_legacy_admission.json",
  ), "utf8")) as { saved_sessions: Record<string, { verdict: RestorableDraftSessionVerdict; session: unknown }> };
  const saved = fixture.saved_sessions[name];
  if (!saved) throw new Error(`The fixture has no saved session named ${name}`);
  return { text: JSON.stringify(saved.session), verdict: saved.verdict };
}

/** What the current recovery failure records, by name. */
function recordedFailureKeys(): string[] {
  return Object.keys(useDraftPodStore.getState().hostRecoveryFailure ?? {}).sort();
}

/** A recovery failure records its kind and the attempt that showed it, and nothing of the saved pod. */
const failureKeys = ["capture", "kind", "orchestrationGeneration", "routeToken"];

describe("DraftPodPage host recovery on the saved pod storage", () => {
  beforeEach(async () => {
    vi.clearAllMocks();
    await useMultiplayerDraftStore.getState().leave(true);
    useMultiplayerDraftStore.getState().reset();
    useDraftPodStore.getState().reset();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    mocks.hosts.length = 0;
    mocks.restoreRefusal = null;
    mocks.checkRestorableSession.mockReset().mockResolvedValue({ type: "Admitted" });
    mocks.hostRoom.mockReset().mockImplementation(async () => peerFor(savedPod.roomCode));
    mocks.draftProcedure.mockResolvedValue(draftProcedureFixture({
      allowed_pod_sizes: [3, 4, 5, 6, 7, 8],
      distribution: "PickAndPass",
    }));
    localStorage.clear();
    await idbClear(getDraftStore());
    await saveDraftHostSession(savedPod.persistenceId, savedPod);
    // The record was saved a minute before this recovery reads it.
    seededAt = Date.now() - 60_000;
    saveActiveDraftPod(savedRecord());
  });

  afterEach(async () => {
    cleanup();
    await useMultiplayerDraftStore.getState().leave(true);
    localStorage.clear();
  });

  it("publishes the recovered setup on entry and lets its lobby start the draft", async () => {
    const user = userEvent.setup();
    renderAt("/draft-pod?entry=host");

    await waitFor(() => expect(useMultiplayerDraftStore.getState().role).toBe("host"));
    expect(mocks.hostRoom).toHaveBeenCalledOnce();
    expect(mocks.hostRoom).toHaveBeenLastCalledWith(expect.anything(), { preferredRoomCode: savedPod.roomCode, bufferGuestFirstFrame: true });
    expect(useMultiplayerDraftStore.getState().hostPersistenceId).toBe(savedPod.persistenceId);
    expect(mocks.hosts).toHaveLength(1);
    const stored = inspectActiveDraftPod();
    expect(stored).toMatchObject({ type: "present", capture: { id: savedPod.persistenceId, roomCode: savedPod.roomCode } });
    expect(stored.type === "present" ? stored.capture.updatedAt : null).toBeGreaterThan(seededAt);

    await waitFor(() => expect(useDraftPodStore.getState().procedureCacheKey).toEqual({
      kind: "Premier",
      tournamentFormat: "Swiss",
    }));
    expect(useDraftPodStore.getState().config).toMatchObject({
      setCode: "TST",
      packs: [{ code: "TST", name: "TST" }],
      podSize: 4,
    });
    expect(useDraftPodStore.getState().allowedPodSizes).toEqual([3, 4, 5, 6, 7, 8]);
    expect(useDraftPodStore.getState().hostRecoveryFailure).toBeNull();
    const start = await screen.findByRole("button", { name: "Start Draft" });
    expect(start).toBeEnabled();

    await user.click(start);

    await waitFor(() => expect(mocks.hosts[0]?.startDraft).toHaveBeenCalledOnce());
    expect(mocks.hosts[0]?.startDraft).toHaveBeenCalledWith(true);
  });

  /** Holds the saved pod in this tab, off any route, after a Leave whose first delete was refused. */
  async function leaveRefused() {
    await expect(useMultiplayerDraftStore.getState().resumeHostedDraft({
      config: {
        poolInput: savedPod.poolInput, kind: savedPod.kind, podSize: savedPod.podSize, hostDisplayName: savedPod.hostDisplayName,
        tournamentFormat: savedPod.tournamentFormat, podPolicy: savedPod.podPolicy, persistenceId: savedPod.persistenceId,
        preferredRoomCode: savedPod.roomCode, recovery: { session: savedPod },
      },
      isCurrent: () => true,
    })).resolves.toBe("resumed");
    const host = mocks.hosts[0] as unknown as { terminateDraft: () => Promise<void>; terminalOutcome: Promise<"deleted" | "kept"> };
    const end = host.terminateDraft.bind(host);
    let settle!: (outcome: "deleted" | "kept") => void;
    host.terminalOutcome = new Promise((resolve) => { settle = resolve; });
    host.terminateDraft = () => Promise.reject(new Error("delete failed"));
    await expect(useMultiplayerDraftStore.getState().leave(false)).rejects.toThrow("delete failed");
    return async (outcome: "deleted" | "kept") => {
      if (outcome === "deleted") await end();
      settle(outcome);
    };
  }
  const endingMessage = "This draft is still being closed. Try again shortly.";

  it("says a left pod is still being closed, and opens it again once its record was kept", async () => {
    const settle = await leaveRefused();
    const user = userEvent.setup();
    renderAt("/draft-pod?entry=host");
    expect(await screen.findByText(endingMessage)).toBeInTheDocument();

    await settle("kept");
    await waitFor(() => expect(useMultiplayerDraftStore.getState().role).toBeNull());
    await user.click(screen.getByRole("button", { name: "Try Reconnecting" }));

    await waitFor(() => expect(useMultiplayerDraftStore.getState().role).toBe("host"));
    expect(mocks.hostRoom).toHaveBeenCalledTimes(2);
    expect(screen.queryByText(endingMessage)).toBeNull();
  });

  it("shows the setup without an error once a left pod's record was deleted", async () => {
    const settle = await leaveRefused();
    renderAt("/draft-pod?entry=host");
    expect(await screen.findByText(endingMessage)).toBeInTheDocument();
    // Nothing that the setup forms would show afterwards.
    expect(useDraftPodStore.getState().configError).toBeNull();

    await settle("deleted");

    await waitFor(() => expect(inspectActiveDraftPod().type).toBe("absent"));
    expect(useMultiplayerDraftStore.getState().role).toBeNull();
    await waitFor(() => expect(screen.queryByText(endingMessage)).toBeNull());
  });

  it("shows the setup once the record of a pod whose page was left first was deleted", async () => {
    const visit = renderAt("/draft-pod?entry=host");
    await waitFor(() => expect(useMultiplayerDraftStore.getState().role).toBe("host"));
    const host = mocks.hosts[0] as unknown as { terminateDraft: () => Promise<void>; terminalOutcome: Promise<"deleted" | "kept"> };
    let settle!: (outcome: "deleted" | "kept") => void;
    host.terminalOutcome = new Promise((resolve) => { settle = resolve; });
    host.terminateDraft = () => Promise.reject(new Error("delete failed"));
    await expect(useMultiplayerDraftStore.getState().leave(false)).rejects.toThrow("delete failed");
    visit.unmount();
    expect(useMultiplayerDraftStore.getState().role).toBeNull();
    renderAt("/draft-pod?entry=host");
    expect(await screen.findByText(endingMessage)).toBeInTheDocument();

    settle("deleted");

    await waitFor(() => expect(inspectActiveDraftPod().type).toBe("absent"));
    await waitFor(() => expect(screen.queryByText(endingMessage)).toBeNull());
    expect(useDraftPodStore.getState().configError).toBeNull();
    await waitFor(() => expect(useDraftPodStore.getState().procedureCacheKey).not.toBeNull());
  });

  it("publishes the recovered setup after Try Reconnecting", async () => {
    mocks.hostRoom.mockRejectedValueOnce(new Error("peer server unavailable"));
    const user = userEvent.setup();
    renderAt("/draft-pod?entry=host");
    const retry = await screen.findByRole("button", { name: "Try Reconnecting" });
    expect(useDraftPodStore.getState().hostRecoveryFailure?.kind).toBe("initializationFailure");

    await user.click(retry);

    await waitFor(() => expect(useMultiplayerDraftStore.getState().role).toBe("host"));
    expect(mocks.hostRoom).toHaveBeenCalledTimes(2);
    expect(mocks.hostRoom).toHaveBeenLastCalledWith(expect.anything(), { preferredRoomCode: savedPod.roomCode, bufferGuestFirstFrame: true });
    expect(useMultiplayerDraftStore.getState().hostPersistenceId).toBe(savedPod.persistenceId);
    const stored = inspectActiveDraftPod();
    expect(stored).toMatchObject({ type: "present", capture: { id: savedPod.persistenceId, roomCode: savedPod.roomCode } });
    expect(stored.type === "present" ? stored.capture.updatedAt : null).toBeGreaterThan(seededAt);

    await waitFor(() => expect(useDraftPodStore.getState().procedureCacheKey).toEqual({
      kind: "Premier",
      tournamentFormat: "Swiss",
    }));
    expect(useDraftPodStore.getState().config).toMatchObject({
      setCode: "TST",
      packs: [{ code: "TST", name: "TST" }],
      podSize: 4,
    });
    expect(useDraftPodStore.getState().allowedPodSizes).toEqual([3, 4, 5, 6, 7, 8]);
    expect(useDraftPodStore.getState().hostRecoveryFailure).toBeNull();
    expect(screen.queryByRole("button", { name: "Try Reconnecting" })).toBeNull();
  });

  it("ends the host Try Reconnecting recovered when its page route ends", async () => {
    mocks.hostRoom.mockRejectedValueOnce(new Error("peer server unavailable"));
    const user = userEvent.setup();
    const rendered = renderAt("/draft-pod?entry=host");
    await user.click(await screen.findByRole("button", { name: "Try Reconnecting" }));

    await waitFor(() => expect(useMultiplayerDraftStore.getState().role).toBe("host"));
    expect(mocks.hostRoom).toHaveBeenCalledTimes(2);
    expect(mocks.hostRoom).toHaveBeenLastCalledWith(expect.anything(), { preferredRoomCode: savedPod.roomCode, bufferGuestFirstFrame: true });
    expect(useMultiplayerDraftStore.getState().hostPersistenceId).toBe(savedPod.persistenceId);
    expect(mocks.hosts).toHaveLength(1);
    const stored = inspectActiveDraftPod();
    expect(stored).toMatchObject({ type: "present", capture: { id: savedPod.persistenceId, roomCode: savedPod.roomCode } });
    expect(stored.type === "present" ? stored.capture.updatedAt : null).toBeGreaterThan(seededAt);
    // The recovery has settled, so the page has kept its retry.
    await waitFor(() => expect(isHostedPodRecoveryInFlight()).toBe(false));

    rendered.unmount();

    await waitFor(() => expect(useMultiplayerDraftStore.getState().role).toBeNull());
    await waitFor(() => expect(mocks.hosts[0]?.dispose).toHaveBeenCalled());
  });

  it("ends the host an entry recovered when its page route ends", async () => {
    const rendered = renderAt("/draft-pod?entry=host");

    await waitFor(() => expect(useMultiplayerDraftStore.getState().role).toBe("host"));
    expect(mocks.hostRoom).toHaveBeenCalledOnce();
    expect(mocks.hostRoom).toHaveBeenLastCalledWith(expect.anything(), { preferredRoomCode: savedPod.roomCode, bufferGuestFirstFrame: true });
    expect(useMultiplayerDraftStore.getState().hostPersistenceId).toBe(savedPod.persistenceId);
    expect(mocks.hosts).toHaveLength(1);
    const stored = inspectActiveDraftPod();
    expect(stored).toMatchObject({ type: "present", capture: { id: savedPod.persistenceId, roomCode: savedPod.roomCode } });
    expect(stored.type === "present" ? stored.capture.updatedAt : null).toBeGreaterThan(seededAt);
    await waitFor(() => expect(isHostedPodRecoveryInFlight()).toBe(false));

    rendered.unmount();

    await waitFor(() => expect(useMultiplayerDraftStore.getState().role).toBeNull());
    await waitFor(() => expect(mocks.hosts[0]?.dispose).toHaveBeenCalled());
  });

  it("publishes the recovered setup when host entry switches from a held guest seat", async () => {
    await useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "ABCDE", displayName: "Alice" });
    expect(useMultiplayerDraftStore.getState().role).toBe("guest");

    renderAt("/draft-pod?entry=host");

    await waitFor(() => expect(useMultiplayerDraftStore.getState().role).toBe("host"));
    expect(mocks.hostRoom).toHaveBeenCalledOnce();
    expect(mocks.hostRoom).toHaveBeenLastCalledWith(expect.anything(), { preferredRoomCode: savedPod.roomCode, bufferGuestFirstFrame: true });
    expect(useMultiplayerDraftStore.getState().hostPersistenceId).toBe(savedPod.persistenceId);
    const stored = inspectActiveDraftPod();
    expect(stored).toMatchObject({ type: "present", capture: { id: savedPod.persistenceId, roomCode: savedPod.roomCode } });
    expect(stored.type === "present" ? stored.capture.updatedAt : null).toBeGreaterThan(seededAt);

    await waitFor(() => expect(useDraftPodStore.getState().procedureCacheKey).toEqual({
      kind: "Premier",
      tournamentFormat: "Swiss",
    }));
    expect(useDraftPodStore.getState().config).toMatchObject({
      setCode: "TST",
      packs: [{ code: "TST", name: "TST" }],
      podSize: 4,
    });
  });

  it.each([
    ["another pod's record", { id: "owner-c" }],
    ["a newer save of the same pod's record", {}],
  ] as const)("does not take over when %s is saved before the handoff", async (_record, overrides) => {
    let releasePeer!: () => void;
    const pending = peerFor(savedPod.roomCode);
    mocks.hostRoom.mockImplementationOnce(() => new Promise((resolve) => {
      releasePeer = () => resolve(pending);
    }));
    renderAt("/draft-pod?entry=host");
    await waitFor(() => expect(mocks.hostRoom).toHaveBeenCalledOnce());
    expect(mocks.hostRoom).toHaveBeenLastCalledWith(expect.anything(), { preferredRoomCode: savedPod.roomCode, bufferGuestFirstFrame: true });
    expect(isHostedPodRecoveryInFlight()).toBe(true);
    const replacement = savedRecord({ ...overrides, updatedAt: Date.now() });
    saveActiveDraftPod(replacement);

    releasePeer();

    await waitFor(() => expect(isHostedPodRecoveryInFlight()).toBe(false));
    expect(pending.destroy).toHaveBeenCalledOnce();
    expect(useMultiplayerDraftStore.getState().role).toBeNull();
    expect(mocks.hosts).toHaveLength(0);
    expect(useDraftPodStore.getState().procedureCacheKey).toBeNull();
    expect(useDraftPodStore.getState().hostRecoveryFailure).toBeNull();
    expect(inspectActiveDraftPod()).toMatchObject({
      type: "present",
      capture: { id: replacement.id, roomCode: replacement.roomCode, updatedAt: replacement.updatedAt },
    });
  });

  describe("with a started saved pod whose session the draft engine checks", () => {
    // The client's top-level check admits this session; the engine decides it.
    const saved = { ...savedPod, draftStarted: true, draftSessionJson: JSON.stringify({ status: "Drafting", config: { rng_seed: 7 } }) };

    beforeEach(async () => {
      await saveDraftHostSession(savedPod.persistenceId, saved);
      saveActiveDraftPod(savedRecord({ phase: "drafting" }));
      // draft-wasm's import throws its refusal text as a string.
      mocks.restoreRefusal = "FIFO drafting is not supported by this runtime";
    });

    it("reports the pod as incompatible before any peer when the engine refuses its session", async () => {
      mocks.checkRestorableSession.mockResolvedValue({ type: "Incompatible" });

      renderAt("/draft-pod?entry=host");

      // Reach: the recovery settled with a recorded failure for the saved pod.
      await waitFor(() => expect(useDraftPodStore.getState().hostRecoveryFailure).not.toBeNull());
      expect(useDraftPodStore.getState().hostRecoveryFailure?.capture).toMatchObject({ id: savedPod.persistenceId });
      expect(useDraftPodStore.getState().hostRecoveryFailure?.kind).toBe("incompatible");
      expect(recordedFailureKeys()).toEqual(failureKeys);
      expect(useDraftPodStore.getState().configError).toBe(DRAFT_RECOVERY_INCOMPATIBLE_ERROR);
      expect(await screen.findByText("This draft is incompatible with your protocol version.")).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Try Reconnecting" })).toBeEnabled();
      expect(mocks.hostRoom).not.toHaveBeenCalled();
      expect(mocks.hosts).toHaveLength(0);
      expect(mocks.checkRestorableSession).toHaveBeenCalledWith(saved.draftSessionJson);
      expect(inspectActiveDraftPod()).toMatchObject({ type: "present", capture: { id: savedPod.persistenceId } });
      await expect(loadDraftHostSession(savedPod.persistenceId)).resolves.toMatchObject({ type: "admitted", session: saved });
    });

    it("ends the recovery as a connection failure before any peer when the engine cannot answer", async () => {
      mocks.checkRestorableSession.mockRejectedValue(new Error("draft engine unavailable"));

      renderAt("/draft-pod?entry=host");

      // Reach: the recovery settled with a recorded failure for the saved pod.
      await waitFor(() => expect(useDraftPodStore.getState().hostRecoveryFailure).not.toBeNull());
      expect(useDraftPodStore.getState().hostRecoveryFailure?.capture).toMatchObject({ id: savedPod.persistenceId });
      expect(useDraftPodStore.getState().hostRecoveryFailure?.kind).toBe("initializationFailure");
      expect(recordedFailureKeys()).toEqual(failureKeys);
      expect(useDraftPodStore.getState().configError).toBe(DRAFT_RECOVERY_CONNECTION_ERROR);
      expect(mocks.hostRoom).not.toHaveBeenCalled();
      expect(mocks.hosts).toHaveLength(0);
      expect(inspectActiveDraftPod()).toMatchObject({ type: "present", capture: { id: savedPod.persistenceId } });
      await expect(loadDraftHostSession(savedPod.persistenceId)).resolves.toMatchObject({ type: "admitted", session: saved });
    });
  });

  describe("with a started saved pod whose session the draft engine refuses", () => {
    it.each([
      ["a FIFO flow", "fifo_drafting"],
      ["Review", "legacy_review"],
      ["residual FIFO state", "legacy_carrying_fifo"],
    ] as const)("reports a saved pod with %s as incompatible before any peer once the draft engine refuses it", async (_label, name) => {
      const { text, verdict } = savedSession(name);
      const saved = { ...savedPod, draftStarted: true, draftSessionJson: text };
      await saveDraftHostSession(savedPod.persistenceId, saved);
      saveActiveDraftPod(savedRecord({ phase: "drafting" }));
      mocks.checkRestorableSession.mockResolvedValue(verdict);

      renderAt("/draft-pod?entry=host");

      // Reach: the recovery settled with a recorded failure for the saved pod.
      await waitFor(() => expect(useDraftPodStore.getState().hostRecoveryFailure).not.toBeNull());
      expect(useDraftPodStore.getState().hostRecoveryFailure?.capture).toMatchObject({ id: savedPod.persistenceId });
      expect(mocks.checkRestorableSession).toHaveBeenCalledOnce();
      expect(mocks.checkRestorableSession).toHaveBeenCalledWith(text);
      expect(useDraftPodStore.getState().hostRecoveryFailure?.kind).toBe("incompatible");
      expect(recordedFailureKeys()).toEqual(failureKeys);
      expect(useDraftPodStore.getState().configError).toBe(DRAFT_RECOVERY_INCOMPATIBLE_ERROR);
      expect(await screen.findByText("This draft is incompatible with your protocol version.")).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Try Reconnecting" })).toBeEnabled();
      expect(mocks.hostRoom).not.toHaveBeenCalled();
      expect(mocks.hosts).toHaveLength(0);
      expect(inspectActiveDraftPod()).toMatchObject({ type: "present", capture: { id: savedPod.persistenceId } });
      await expect(loadDraftHostSession(savedPod.persistenceId)).resolves.toMatchObject({ type: "admitted", session: saved });
    });
  });

  describe("with a started saved pod whose session the draft engine cannot read", () => {
    const { text, verdict } = savedSession("legacy_review_unknown_flow");
    const saved = { ...savedPod, draftStarted: true, draftSessionJson: text };
    const unreadableMessage = "This saved draft cannot be read, so it cannot be resumed.";

    beforeEach(async () => {
      await saveDraftHostSession(savedPod.persistenceId, saved);
      saveActiveDraftPod(savedRecord({ phase: "drafting" }));
      mocks.checkRestorableSession.mockResolvedValue(verdict);
      // draft-wasm's import throws its refusal text as a string; its
      // restore's refusal for this session begins with this text.
      mocks.restoreRefusal = "Failed to deserialize draft session: unknown variant `FutureFlow`";
    });

    it("reports the pod with its own message and no retry, before any peer", async () => {
      // Reach: the draft engine's recorded answer for this saved session is that
      // it cannot read it.
      expect(verdict).toEqual({ type: "Unreadable" });

      renderAt("/draft-pod?entry=host");

      expect(await screen.findByText(unreadableMessage)).toBeInTheDocument();
      // Reach: the recovery settled with a recorded failure for the saved pod.
      expect(useDraftPodStore.getState().hostRecoveryFailure).not.toBeNull();
      expect(useDraftPodStore.getState().hostRecoveryFailure?.capture).toMatchObject({ id: savedPod.persistenceId });
      expect(useDraftPodStore.getState().hostRecoveryFailure?.kind).toBe("unreadable");
      expect(recordedFailureKeys()).toEqual(failureKeys);
      expect(useDraftPodStore.getState().configError).toBe(DRAFT_RECOVERY_UNREADABLE_ERROR);
      expect(screen.getByRole("button", { name: "Return to Menu" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Try Reconnecting" })).toBeNull();
      expect(mocks.hostRoom).not.toHaveBeenCalled();
      expect(mocks.hosts).toHaveLength(0);
      expect(mocks.checkRestorableSession).toHaveBeenCalledOnce();
      expect(mocks.checkRestorableSession).toHaveBeenCalledWith(text);
      expect(inspectActiveDraftPod()).toMatchObject({ type: "present", capture: { id: savedPod.persistenceId } });
      await expect(loadDraftHostSession(savedPod.persistenceId)).resolves.toMatchObject({ type: "admitted", session: saved });
    });

    it("keeps a held guest seat running through the failure and its Return to Menu", async () => {
      const user = userEvent.setup();
      await expect(
        useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "ABCDE", displayName: "Alice" }),
      ).resolves.toEqual({ status: "opened" });
      // Reach: this tab holds a guest seat in another pod.
      expect(useMultiplayerDraftStore.getState().role).toBe("guest");

      renderAt("/draft-pod?entry=host");

      expect(await screen.findByText(unreadableMessage)).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Try Reconnecting" })).toBeNull();
      expect(useDraftPodStore.getState().hostRecoveryFailure?.kind).toBe("unreadable");
      expect(recordedFailureKeys()).toEqual(failureKeys);
      expect(useDraftPodStore.getState().configError).toBe(DRAFT_RECOVERY_UNREADABLE_ERROR);
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "guest", phase: "lobby" });

      await user.click(screen.getByRole("button", { name: "Return to Menu" }));

      await waitFor(() => expect(useDraftPodStore.getState().hostRecoveryFailure).toBeNull());
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "guest", phase: "lobby" });
      expect(mocks.hostRoom).not.toHaveBeenCalled();
      expect(inspectActiveDraftPod()).toMatchObject({ type: "present", capture: { id: savedPod.persistenceId } });
      await expect(loadDraftHostSession(savedPod.persistenceId)).resolves.toMatchObject({ type: "admitted", session: saved });
    });
  });
});

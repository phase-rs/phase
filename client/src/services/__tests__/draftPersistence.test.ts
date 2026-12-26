import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { draftLobbyMetadataFixture } from "../../adapter/__tests__/draftProcedureFixture";

// Mock idb-keyval before importing the module under test
const mockStore = new Map<string, unknown>();
const idb = vi.hoisted(() => ({
  get: vi.fn<(key: string) => Promise<unknown>>(),
  set: vi.fn<(key: string, value: unknown) => Promise<void>>(),
  del: vi.fn<(key: string) => Promise<void>>(),
}));
// draft-core's workspace operations cannot load under vitest; contract-faithful
// fakes stand in for them (and for the preparation that loads them).
vi.mock("../../adapter/draft-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../adapter/draft-adapter")>(),
  ...(await import("../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports,
}));
vi.mock("idb-keyval", () => {
  const fakeStore = (_mode: string, run: (store: unknown) => unknown) => {
    const writes: Array<Promise<unknown>> = [];
    const transaction = { get done() { return Promise.all(writes).then(() => undefined); } };
    const objectStore = {
      transaction,
      get(key: string) {
        const request: { result?: unknown; error?: unknown; onsuccess?: () => void; onerror?: () => void } = {};
        void idb.get(key).then(
          (value) => { request.result = value; request.onsuccess?.(); },
          (error: unknown) => { request.error = error; request.onerror?.(); },
        );
        return request;
      },
      put(value: unknown, key: string) { writes.push(idb.set(key, value)); },
      delete(key: string) { writes.push(idb.del(key)); },
    };
    return run(objectStore);
  };
  return {
    createStore: vi.fn(() => fakeStore),
    get: idb.get,
    set: idb.set,
    del: idb.del,
    promisifyRequest: (transaction: { done: Promise<void> }) => transaction.done,
  };
});

import {
  ACTIVE_DRAFT_POD_LANDING_KEY,
  DraftHostRecordConflictError,
  captureDraftHostLocator,
  clearActiveDraftPod,
  clearActiveDraftPodFor,
  clearActiveDraftPodIfCurrent,
  clearActiveDraftPodIfUnresumable,
  clearDraftHostSession,
  clearOwnedDraftHostSession,
  loadActiveDraftPod,
  inspectActiveDraftPod,
  loadDraftHostSession,
  loadDraftIntergameCommands,
  loadDraftSettlementOutbox,
  onActiveDraftPodChange,
  prepareDraftHostLocator,
  prepareDraftHostSessionTransfer,
  publishDraftHostLocator,
  releaseDraftHostSession,
  reserveDraftHostSession,
  resolveActiveDraftPod,
  resolveDraftHostLocatorPredecessor,
  restoreDraftHostLocator,
  saveActiveDraftPod,
  saveDraftHostSession,
  saveOwnedDraftHostSession,
  persistedDraftHostSessionState,
  saveDraftIntergameCommands,
  saveDraftSettlementOutbox,
} from "../draftPersistence";
import { ACTIVE_DRAFT_POD_KEY } from "../../constants/storage";
import { draftIntergameDigest } from "../intergameCommandLedger";
import type { DraftHostSessionLoadResult, PersistedDraftHostSession } from "../draftPersistence";
import { P2PDraftHost } from "../../adapter/p2p-draft-host";
import {
  preflightDraftPodHostRecovery,
  UnreadableSavedDraftError,
  type DraftPodHostRecoveryInput,
} from "../../adapter/draftPodHostAdapter";
import { DRAFT_KINDS, DraftAdapter, type RestorableDraftSessionVerdict } from "../../adapter/draft-adapter";
import * as compatibility from "../../adapter/draft-compatibility";
import { Draft27IncompatibilityError, classifyDraft27Compatibility } from "../../adapter/draft-compatibility";
import {
  MAX_MATERIALIZED_VIRTUAL_BASICS,
  validateWorkspaceState,
  type DraftWorkspaceState,
} from "../../components/draft/workspace/types";

const validWorkspace = (): DraftWorkspaceState => ({
  schemaVersion: 1 as const,
  placements: {
    "card-1": { zone: "deck" as const, row: 0, column: 0, order: 0 },
  },
  virtualBasics: [{ instanceId: "basic-1", name: "Island" }],
});

/**
 * The session the tagged host loader yields, or `null` where the untagged
 * loader returned `null`.
 */
function loadedSession(result: Awaited<ReturnType<typeof loadDraftHostSession>>): PersistedDraftHostSession | null {
  return "session" in result ? result.session : null;
}

/** The fields of a saved draft session that the draft engine's legacy admission reads. */
type SavedSessionFields = { status?: unknown; fifo?: unknown; config: { flow?: unknown } };

/**
 * A saved draft session from the fixture draft-wasm's own test checks:
 * draft-core's serialization of a session, or that serialization with one field
 * set to a value draft-core cannot read, and the draft engine's answer to the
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

describe("draftPersistence", () => {
  beforeEach(() => {
    mockStore.clear();
    localStorage.clear();
    idb.get.mockReset();
    idb.get.mockImplementation((key) => Promise.resolve(mockStore.get(key) ?? undefined));
    idb.set.mockReset();
    idb.set.mockImplementation((key, value) => {
      mockStore.set(key, value);
      return Promise.resolve();
    });
    idb.del.mockReset();
    idb.del.mockImplementation((key) => {
      mockStore.delete(key);
      return Promise.resolve();
    });
  });

  describe("host session", () => {
    const testSession: PersistedDraftHostSession = {
      persistenceId: "test-draft-1",
      roomCode: "ABCDE",
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Alice",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      seatTokens: { 0: "host-token", 1: "guest-1-token" },
      seatNames: { 0: "Alice", 1: "Bob" },
      kickedTokens: [],
      draftStarted: true,
      draftCode: "draft-12345678",
      draftSessionJson: '{"status":"Drafting"}',
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
    };

    it("saves and loads a host session", async () => {
      await saveDraftHostSession("test-draft-1", testSession);
      const loaded = await loadDraftHostSession("test-draft-1");
      expect(loaded).toEqual({
        type: "admitted",
        session: { ...testSession, perSeatWorkspaceSnapshots: {} },
      });
    });

    it("types a loaded saved host as its parsed session alone", () => {
      // @ts-expect-error a loaded saved host carries its parsed session alone
      const loaded: DraftHostSessionLoadResult = { type: "admitted", session: testSession, raw: testSession };
      expect(loaded.type).toBe("admitted");

      // @ts-expect-error the saved-host loader carries no compatibility outcome
      const incompatible: DraftHostSessionLoadResult = { type: "incompatible", error: new Error("x") };
      expect(incompatible.type).toBe("incompatible");
    });

    it("retains validated absolute reconnect deadlines", async () => {
      const deadline = Date.now() + 60_000;
      await saveDraftHostSession("deadline-session", {
        ...testSession,
        reconnectDeadlines: { 1: deadline },
      });

      await expect(loadDraftHostSession("deadline-session")).resolves.toMatchObject({
        type: "admitted",
        session: { reconnectDeadlines: { 1: deadline } },
      });
    });

    it("rejects malformed reconnect deadlines", async () => {
      mockStore.set("phase-draft-host:bad-deadline", {
        ...testSession,
        reconnectDeadlines: { 1: "later" },
      });

      await expect(loadDraftHostSession("bad-deadline")).resolves.toMatchObject({ type: "invalid" });
    });

    // V33. The guard that decides this is `isDraftKind`, and a hand-written
    // enumeration inside it would compile unchanged after `DRAFT_KINDS` grew —
    // TypeScript never checks a type-guard BODY against the union in its
    // `value is` clause. The failure is silent: the snapshot is classified
    // corrupt and discarded, and the host resumes into nothing. Pairing the
    // new kind with Premier is what makes this discriminate a narrow guard
    // from a broken loader.
    it.each([["Winston"], ["Premier"]] as const)(
      "survives load for a persisted %s host session",
      async (kind) => {
        const session: PersistedDraftHostSession = {
          ...testSession,
          persistenceId: `kind-${kind}`,
          kind,
          podSize: kind === "Winston" ? 2 : 8,
        };
        await saveDraftHostSession(session.persistenceId, session);

        await expect(loadDraftHostSession(session.persistenceId).then(loadedSession)).resolves.toEqual({
          ...session,
          perSeatWorkspaceSnapshots: {},
        });
      },
    );

    // The derivation sibling of V33: the guard folds `DRAFT_KINDS`, so every
    // kind the union admits EXCEPT the deliberately excluded `"Quick"` must
    // load, and a kind the union does not admit must not. Asserting over the
    // tuple rather than over a copied list is the point — a list here would
    // reintroduce exactly the enumeration the repair removed.
    it("admits every persistable kind the DraftKind tuple names, and nothing else", async () => {
      for (const kind of DRAFT_KINDS) {
        const persistenceId = `derived-${kind}`;
        mockStore.set(`phase-draft-host:${persistenceId}`, { ...testSession, persistenceId, kind });
        const loaded = loadedSession(await loadDraftHostSession(persistenceId));
        if (kind === "Quick") {
          expect(loaded, "Quick is the solo path and is never a persisted pod").toBeNull();
        } else {
          expect(loaded?.kind, `${kind} must survive resume`).toBe(kind);
        }
      }

      mockStore.set("phase-draft-host:not-a-kind", {
        ...testSession,
        persistenceId: "not-a-kind",
        kind: "Winstonian",
      });
      await expect(loadDraftHostSession("not-a-kind").then(loadedSession)).resolves.toBeNull();
    });

    it("returns tagged absence for non-existent session", async () => {
      const loaded = await loadDraftHostSession("nonexistent");
      expect(loaded).toEqual({ type: "absent" });
    });

    it.each([
      ["undefined", undefined],
      ["null", null],
    ])("treats only %s as an absent host record", async (_label, raw) => {
      idb.get.mockResolvedValueOnce(raw);

      await expect(loadDraftHostSession("nullish-absence")).resolves.toEqual({ type: "absent" });
    });

    it.each([
      ["false", false],
      ["zero", 0],
      ["empty string", ""],
    ])("keeps malformed falsy %s as tagged invalid source", async (_label, raw) => {
      idb.get.mockResolvedValueOnce(raw);

      await expect(loadDraftHostSession("falsy-invalid")).resolves.toEqual({ type: "invalid" });
    });

    it.each([
      [
        "a FIFO draft in progress",
        "admitted",
        "fifo_drafting",
        (session: SavedSessionFields) => session.config.flow === "FifoAsync" && session.fifo !== undefined && session.status === "Drafting",
      ],
      [
        "a legacy draft in Review",
        "admitted",
        "legacy_review",
        (session: SavedSessionFields) => session.config.flow === undefined && session.fifo === undefined && session.status === "Review",
      ],
      [
        "a legacy draft carrying FIFO state",
        "admitted",
        "legacy_carrying_fifo",
        (session: SavedSessionFields) => session.config.flow === undefined && session.fifo !== undefined && session.status === "Drafting",
      ],
      [
        "a completed FIFO draft",
        "terminal",
        "fifo_complete",
        (session: SavedSessionFields) => session.config.flow === "FifoAsync" && session.fifo !== undefined && session.status === "Complete",
      ],
      [
        "an abandoned FIFO draft",
        "invalid",
        "fifo_abandoned",
        (session: SavedSessionFields) => session.config.flow === "FifoAsync" && session.fifo !== undefined && session.status === "Abandoned",
      ],
    ] as const)("loads a saved host whose draft session is %s by its status alone, as %s", async (_label, type, name, carried) => {
      const { text } = savedSession(name);
      const raw = { ...testSession, draftSessionJson: text };
      // Reach: the saved session carries the fields the draft engine's
      // admission reads, and the stored record holds its exact text.
      expect(carried(JSON.parse(text) as SavedSessionFields)).toBe(true);
      await saveDraftHostSession("saved-session", raw);
      expect((mockStore.get("phase-draft-host:saved-session") as PersistedDraftHostSession).draftSessionJson).toBe(text);

      await expect(loadDraftHostSession("saved-session")).resolves.toEqual(
        type === "invalid" ? { type } : { type, session: { ...raw, perSeatWorkspaceSnapshots: {} } },
      );
    });

    describe("the recovery preflight", () => {
      afterEach(() => {
        vi.restoreAllMocks();
      });

      /** A started saved host whose session carries draft-core's `status` and `config` fields. */
      const startedHost = (config: Record<string, unknown> = {}, status = "Drafting") => ({
        ...testSession,
        draftSessionJson: JSON.stringify({ status, config: { rng_seed: 7, ...config } }),
      });
      /** The draft engine's answer through the WASM bridge, or its failure to answer. */
      const engineAnswers = (answer: RestorableDraftSessionVerdict | Error) =>
        vi.spyOn(DraftAdapter.prototype, "checkRestorableSession").mockImplementation(async () => {
          if (answer instanceof Error) throw answer;
          return answer;
        });

      it("refuses a saved session the draft engine refuses, though the client admits it", async () => {
        const raw = startedHost();
        // Reach: the client's top-level check admits the saved host.
        expect(classifyDraft27Compatibility(raw).ok).toBe(true);
        const check = engineAnswers({ type: "Incompatible" });

        const preflight = await preflightDraftPodHostRecovery({ session: raw });

        expect(preflight).toMatchObject({ type: "incompatible", error: { code: "engine_refusal" } });
        expect(preflight.type === "incompatible" && preflight.error).toBeInstanceOf(Draft27IncompatibilityError);
        expect(check).toHaveBeenCalledOnce();
        expect(check).toHaveBeenCalledWith(raw.draftSessionJson);
      });

      it("refuses a saved session the draft engine refuses, whatever the client classifier admits", async () => {
        const fifo = savedSession("fifo_drafting");
        const raw = { ...testSession, draftSessionJson: fifo.text };
        const realClassifier = compatibility.classifyDraft27Compatibility;
        // Reach: the client's top-level check admits the saved host.
        expect(realClassifier(raw).ok).toBe(true);
        // A classifier that admits a FIFO flow value without a session.
        const classifier = vi.spyOn(compatibility, "classifyDraft27Compatibility").mockImplementation(((value: unknown) => {
          const record = value as Record<string, unknown> | null;
          if (record?.flow === "FifoAsync" && !("draftSessionJson" in record)) return { ok: true };
          return realClassifier(value);
        }) as typeof realClassifier);
        const check = engineAnswers(fifo.verdict);

        const preflight = await preflightDraftPodHostRecovery({ session: raw });

        // Reach: the engine was asked once, with the record's exact session.
        expect(check).toHaveBeenCalledOnce();
        expect(check).toHaveBeenCalledWith(raw.draftSessionJson);
        expect(preflight.type).toBe("incompatible");
        expect(preflight.type === "incompatible" && preflight.error).toBeInstanceOf(Draft27IncompatibilityError);
        expect(classifier.mock.calls.map(([value]) => value)).toEqual([]);
      });

      it("names the draft engine's refusal of a legacy-flow session with a burn policy", async () => {
        const raw = startedHost({ selection_policy: { burns_per_pick: 1, discard_threshold: 0 } });
        const config = JSON.parse(raw.draftSessionJson).config as Record<string, unknown>;
        // Reach: the parsed session has no flow, carries the policy, and the client admits it.
        expect(config.flow).toBeUndefined();
        expect(config.selection_policy).toEqual({ burns_per_pick: 1, discard_threshold: 0 });
        expect(classifyDraft27Compatibility(raw).ok).toBe(true);
        engineAnswers({ type: "Incompatible" });

        const preflight = await preflightDraftPodHostRecovery({ session: raw });

        expect(preflight.type).toBe("incompatible");
        const error = preflight.type === "incompatible" ? preflight.error : null;
        expect(error?.code).not.toBe("fifo_flow");
        expect(error).toMatchObject({ code: "engine_refusal", message: "The draft engine cannot restore this saved draft." });
      });

      it("admits a saved session whose Off pick clock carries a duration when the draft engine admits it", async () => {
        const raw = startedHost({ clock_policy: { pick: { type: "Off", duration_ms: 1000 }, review_duration_ms: 0 } });
        // Reach: the saved session carries that pick clock.
        expect(JSON.parse(raw.draftSessionJson).config.clock_policy.pick).toEqual({ type: "Off", duration_ms: 1000 });
        engineAnswers({ type: "Admitted" });
        await saveDraftHostSession("engine-checked", raw);

        await expect(loadDraftHostSession("engine-checked")).resolves.toEqual({
          type: "admitted",
          session: { ...raw, perSeatWorkspaceSnapshots: {} },
        });
        expect(await preflightDraftPodHostRecovery({ session: raw })).toEqual({ type: "admitted" });
      });

      it("rejects with the check's own error when the draft engine cannot answer", async () => {
        const raw = startedHost();
        // Reach: the client's top-level check admits the saved host.
        expect(classifyDraft27Compatibility(raw).ok).toBe(true);
        engineAnswers(new Error("draft engine unavailable"));

        await expect(async () => preflightDraftPodHostRecovery({ session: raw })).rejects.toThrow("draft engine unavailable");
      });

      it("asks no engine for a host whose draft has not started", async () => {
        const raw = { ...testSession, draftStarted: false, draftSessionJson: null };
        const check = engineAnswers({ type: "Incompatible" });

        expect(await preflightDraftPodHostRecovery({ session: raw })).toEqual({ type: "admitted" });
        expect(check).not.toHaveBeenCalled();
      });

      it.each([
        ["in Review", "legacy_review", (session: SavedSessionFields) => session.status === "Review"],
        ["with a FIFO flow", "fifo_drafting", (session: SavedSessionFields) => session.config.flow === "FifoAsync"],
        ["carrying FIFO state", "legacy_carrying_fifo", (session: SavedSessionFields) => session.config.flow === undefined && session.fifo !== undefined],
      ] as const)("asks the draft engine about a saved session %s and refuses what it refuses", async (_label, name, carried) => {
        const { text, verdict } = savedSession(name);
        const raw = { ...testSession, draftSessionJson: text };
        // Reach: the saved session carries what the draft engine refuses, and
        // the engine's recorded answer is that refusal.
        expect(carried(JSON.parse(text) as SavedSessionFields)).toBe(true);
        expect(verdict).toEqual({ type: "Incompatible" });
        const check = engineAnswers(verdict);

        const preflight = await preflightDraftPodHostRecovery({ session: raw });

        expect(preflight).toMatchObject({ type: "incompatible", error: { code: "engine_refusal" } });
        expect(check).toHaveBeenCalledOnce();
        expect(check).toHaveBeenCalledWith(text);
      });

      it("refuses as unreadable a saved session in Review whose flow the draft engine cannot read", async () => {
        const { text, verdict } = savedSession("legacy_review_unknown_flow");
        const raw = { ...testSession, draftSessionJson: text };
        const session = JSON.parse(text) as SavedSessionFields;
        // Reach: the saved session is in Review, its flow is one the draft engine
        // cannot read, and the engine's recorded answer is that it cannot read it.
        expect(session.status).toBe("Review");
        expect(session.config.flow).toBe("FutureFlow");
        expect(verdict).toEqual({ type: "Unreadable" });
        const check = engineAnswers(verdict);

        const preflight = await preflightDraftPodHostRecovery({ session: raw });
        expect(preflight.type).toBe("unreadable");
        expect(preflight.type === "unreadable" && preflight.error).toBeInstanceOf(UnreadableSavedDraftError);
        expect(check).toHaveBeenCalledOnce();
        expect(check).toHaveBeenCalledWith(text);
      });

      it("refuses as unreadable a saved session the client admits and the draft engine cannot read", async () => {
        const raw = startedHost();
        // Reach: the client's top-level check admits the saved host.
        expect(classifyDraft27Compatibility(raw).ok).toBe(true);
        engineAnswers({ type: "Unreadable" });

        const preflight = await preflightDraftPodHostRecovery({ session: raw });
        expect(preflight.type).toBe("unreadable");
        expect(preflight.type === "unreadable" && preflight.error).toBeInstanceOf(UnreadableSavedDraftError);
      });

      it.each([
        ["an unknown flow", { flow: "Foo" }, (config: Record<string, unknown>) => config.flow === "Foo"],
        [
          "a non-integer burn count",
          { selection_policy: { burns_per_pick: "x", discard_threshold: 0 } },
          (config: Record<string, unknown>) => (config.selection_policy as Record<string, unknown>).burns_per_pick === "x",
        ],
        [
          "an extra clock policy member",
          { clock_policy: { pick: { type: "Off" }, review_duration_ms: 0, extra: 1 } },
          (config: Record<string, unknown>) => (config.clock_policy as Record<string, unknown>).extra === 1,
        ],
      ] as const)("loads a saved session with %s by its status, then refuses it as unreadable once the draft engine cannot read it", async (_label, config, carried) => {
        const raw = startedHost(config);
        // Reach: the saved session carries that configuration.
        expect(carried(JSON.parse(raw.draftSessionJson).config)).toBe(true);
        engineAnswers({ type: "Unreadable" });
        await saveDraftHostSession("engine-checked", raw);

        await expect(loadDraftHostSession("engine-checked")).resolves.toEqual({
          type: "admitted",
          session: { ...raw, perSeatWorkspaceSnapshots: {} },
        });
        const preflight = await preflightDraftPodHostRecovery({ session: raw });
        expect(preflight.type).toBe("unreadable");
        expect(preflight.type === "unreadable" && preflight.error).toBeInstanceOf(UnreadableSavedDraftError);
      });

      it("types the recovery input as the parsed session alone", () => {
        // @ts-expect-error the recovery input carries the parsed session alone
        const recovery: DraftPodHostRecoveryInput = { session: testSession, raw: testSession };
        expect(recovery.session).toBe(testSession);
      });
    });

    it("returns a read failure without converting it to missing or invalid", async () => {
      const failure = new Error("IndexedDB unavailable");
      idb.get.mockRejectedValueOnce(failure);

      await expect(loadDraftHostSession("read-failure")).resolves.toEqual({
        type: "readFailure",
        error: failure,
      });
    });

    it.each([
      [
        "pick-and-pass",
        "Premier",
        8,
        {
          status: "Drafting",
          config: { rng_seed: 7 },
          packs_by_seat: [["unopened booster"]],
          pools: [["picked card"]],
          current_pack: ["held card"],
        },
      ],
      [
        "shared-stack",
        "Winston",
        2,
        {
          status: "Drafting",
          config: { rng_seed: 987654321 },
          shared_stack: {
            main_stack: [{ instance_id: "draw-order" }],
            piles: [[], [], []],
            starting_seat: 0,
            active_seat: 0,
            cursor: 0,
            inspected: [0, 0, 0],
            decisions: 0,
          },
          pools: [[], []],
        },
      ],
    ] as const)("restores a host-written %s snapshot through the typed host boundary", async (_label, kind, podSize, core) => {
      const persistenceId = `host-written-${kind}`;
      const draftSessionJson = JSON.stringify(core);
      const writer = new P2PDraftHost(
        { id: "host-peer" } as never,
        () => () => {},
        testSession.poolInput,
        kind,
        podSize,
        "Alice",
        "Swiss",
        "Competitive",
        undefined,
        persistenceId,
        "ABCDE",
      ) as unknown as {
        adapter: { exportSession: () => Promise<string> };
        draftStarted: boolean;
        draftCode: string;
        persistSessionStrict: () => Promise<void>;
      };
      writer.adapter = { exportSession: vi.fn(async () => draftSessionJson) };
      writer.draftStarted = true;
      writer.draftCode = "draft-written";

      await writer.persistSessionStrict();

      // Reach: the host's own snapshot writer produced the stored record.
      const stored = mockStore.get(`phase-draft-host:${persistenceId}`) as PersistedDraftHostSession;
      expect(stored).toMatchObject({
        persistenceId,
        roomCode: "ABCDE",
        kind,
        podSize,
        hostDisplayName: "Alice",
        seatNames: { 0: "Alice" },
        draftStarted: true,
        draftCode: "draft-written",
        draftSessionJson,
        poolInput: testSession.poolInput,
      });
      expect(JSON.parse(stored.draftSessionJson as string)).toEqual(core);

      const loaded = await loadDraftHostSession(persistenceId);
      expect(loaded).toEqual({ type: "admitted", session: stored });
      const admitted = loaded as Extract<typeof loaded, { type: "admitted" }>;
      // The draft engine's answer through the WASM bridge: it admits this session.
      const check = vi.spyOn(DraftAdapter.prototype, "checkRestorableSession").mockResolvedValue({ type: "Admitted" });
      expect(await preflightDraftPodHostRecovery({ session: admitted.session })).toEqual({ type: "admitted" });
      check.mockRestore();

      const restoredView = { status: "Deckbuilding", seats: [], pairings: [], pool: [] };
      const importSession = vi.fn(async () => restoredView);
      const restorer = new P2PDraftHost(
        { id: "host-peer" } as never,
        () => () => {},
        testSession.poolInput,
        kind,
        podSize,
        "Alice",
        "Swiss",
        "Casual",
      );
      Reflect.set(restorer, "adapter", { importSession, draftLobbyMetadata: vi.fn(async () => draftLobbyMetadataFixture()) });
      await expect(restorer.restoreFromPersisted(admitted.session)).resolves.toEqual(restoredView);
      expect(importSession).toHaveBeenCalledWith(draftSessionJson, 2);
    });

    it("rethrows a host write failure so callers cannot continue on a lost receipt", async () => {
      idb.set.mockRejectedValueOnce(new Error("IndexedDB unavailable"));

      await expect(saveDraftHostSession("write-failure", testSession))
        .rejects.toThrow("IndexedDB unavailable");
    });

    it("clears a host session", async () => {
      await saveDraftHostSession("test-draft-1", testSession);
      await clearDraftHostSession("test-draft-1");
      const loaded = await loadDraftHostSession("test-draft-1");
      expect(loaded).toEqual({ type: "absent" });
    });

    it("overwrites existing session on re-save", async () => {
      await saveDraftHostSession("test-draft-1", testSession);
      const updated = { ...testSession, draftStarted: false, draftSessionJson: null, draftCode: "" };
      await saveDraftHostSession("test-draft-1", updated);
      const loaded = await loadDraftHostSession("test-draft-1");
      expect(loaded).toMatchObject({ type: "admitted", session: { draftStarted: false } });
    });

    it("accepts a live pre-draft lobby before it has generated a draft code", async () => {
      const lobby = { ...testSession, draftStarted: false, draftSessionJson: null, draftCode: "" };
      await saveDraftHostSession(lobby.persistenceId, lobby);

      await expect(loadDraftHostSession(lobby.persistenceId)).resolves.toMatchObject({
        type: "admitted",
        session: { ...lobby, perSeatWorkspaceSnapshots: {} },
      });
      expect(persistedDraftHostSessionState(lobby)).toBe("live");
    });

    it("returns invalid for legacy snapshots missing poolInput (C6 shape guard)", async () => {
      // Simulate a pre-#1253 snapshot with the flat setPoolJson field.
      const legacy = {
        ...testSession,
        // Intentionally drop poolInput; carry the legacy field instead.
        setPoolJson: '{"code":"LEGACY"}',
      } as unknown as PersistedDraftHostSession;
      // Bypass the typed write — direct mockStore population mirrors how a
      // pre-migration snapshot would have been written to IDB.
      mockStore.set("phase-draft-host:legacy", legacy);
      delete (mockStore.get("phase-draft-host:legacy") as Record<string, unknown>).poolInput;

      const loaded = await loadDraftHostSession("legacy");
      expect(loaded).toMatchObject({ type: "invalid" });
    });

    it("loads a Cube poolInput snapshot intact", async () => {
      const cubeSession: PersistedDraftHostSession = {
        ...testSession,
        poolInput: {
          type: "Cube",
          data: {
            cube_list_text: "1 Lightning Bolt\n",
            cube_name: "Test Cube",
            cube_draft_settings: {
              pod_size: 2,
              pack_count: 1,
              cards_per_pack: 2,
              min_deck_size: 4,
              addable_cards: { policy: "StandardBasics", custom: [] },
            },
          },
        },
      };
      await saveDraftHostSession("cube-1", cubeSession);
      const loaded = await loadDraftHostSession("cube-1");
      expect(loaded).toMatchObject({ type: "admitted", session: { ...cubeSession, perSeatWorkspaceSnapshots: {} } });
      expect(loaded.type === "admitted" && loaded.session.poolInput.type).toBe("Cube");
    });

    it("retains a Chaos candidate input for host-local recovery", async () => {
      const chaosSession: PersistedDraftHostSession = {
        ...testSession,
        poolInput: {
          type: "Chaos",
          data: {
            pools: [{ code: "ISD" }, { code: "DKA" }],
            candidate_codes: ["ISD", "DKA"],
          },
        },
      };
      await saveDraftHostSession("chaos-1", chaosSession);

      await expect(loadDraftHostSession("chaos-1")).resolves.toMatchObject({
        type: "admitted",
        session: { ...chaosSession, perSeatWorkspaceSnapshots: {} },
      });
    });

    it("retains durable deck-submission receipts alongside workspace snapshots", async () => {
      const session = {
        ...testSession,
        deckSubmissionReceipts: [{
          seat: 1,
          submissionId: "submission-1",
          payloadFingerprint: "[[\\\"Island\\\",1]]",
        }],
        perSeatWorkspaceSnapshots: { 1: validWorkspace() },
      };
      await saveDraftHostSession("receipt-and-workspace", session);

      await expect(loadDraftHostSession("receipt-and-workspace")).resolves.toMatchObject({
        type: "admitted",
        session,
      });
    });

    it("rejects persisted Set, Chaos, and Cube snapshots missing data used by resume", async () => {
      mockStore.set("phase-draft-host:bad-set", {
        ...testSession,
        poolInput: { type: "Set", data: {} },
      });
      mockStore.set("phase-draft-host:bad-cube", {
        ...testSession,
        poolInput: {
          type: "Cube",
          data: {
            cube_list_text: "1 Lightning Bolt",
            cube_name: "Cube",
            cube_draft_settings: { pod_size: 8 },
          },
        },
      });
      mockStore.set("phase-draft-host:bad-chaos", {
        ...testSession,
        poolInput: { type: "Chaos", data: { pools: [], candidate_codes: [] } },
      });

      await expect(loadDraftHostSession("bad-set")).resolves.toMatchObject({ type: "invalid" });
      await expect(loadDraftHostSession("bad-cube")).resolves.toMatchObject({ type: "invalid" });
      await expect(loadDraftHostSession("bad-chaos")).resolves.toMatchObject({ type: "invalid" });
    });

    /**
     * The guard admits both spellings a Set pod may be stored in: the live
     * `SetPackSequence`, and the single serialized pool a pre-multi-set host
     * wrote. Rejecting either would discard a resumable pod as corrupt.
     */
    it("accepts both the pack-sequence and legacy single-pool Set snapshots", async () => {
      mockStore.set("phase-draft-host:sequence", {
        ...testSession,
        poolInput: {
          type: "Set",
          data: { pools: [{ code: "ISD" }, { code: "DKA" }], sequence: ["ISD", "DKA", "ISD"] },
        },
      });
      mockStore.set("phase-draft-host:legacy", {
        ...testSession,
        poolInput: { type: "Set", data: { set_pool_json: '{"code":"TST"}' } },
      });

      const sequence = await loadDraftHostSession("sequence");
      expect(sequence).toMatchObject({ type: "admitted", session: { poolInput: {
        type: "Set",
        data: { pools: [{ code: "ISD" }, { code: "DKA" }], sequence: ["ISD", "DKA", "ISD"] },
      } } });
      await expect(loadDraftHostSession("legacy")).resolves.toMatchObject({ type: "admitted" });
    });

    /**
     * A sequence that names no booster, or whose entries are not set codes, has
     * no pod to restore — draft-wasm would refuse it, so the snapshot is junk.
     */
    it("rejects a Set snapshot whose pack sequence is empty or mistyped", async () => {
      mockStore.set("phase-draft-host:empty-seq", {
        ...testSession,
        poolInput: { type: "Set", data: { pools: [{ code: "ISD" }], sequence: [] } },
      });
      mockStore.set("phase-draft-host:bad-seq", {
        ...testSession,
        poolInput: { type: "Set", data: { pools: [{ code: "ISD" }], sequence: [7] } },
      });

      await expect(loadDraftHostSession("empty-seq")).resolves.toMatchObject({ type: "invalid" });
      await expect(loadDraftHostSession("bad-seq")).resolves.toMatchObject({ type: "invalid" });
    });

    it("rejects a persisted Cube snapshot whose pack_count exceeds the u8 wire ceiling", async () => {
      mockStore.set("phase-draft-host:huge-cube", {
        ...testSession,
        poolInput: {
          type: "Cube",
          data: {
            cube_list_text: "1 Lightning Bolt\n",
            cube_name: "Oversized Cube",
            cube_draft_settings: {
              pod_size: 2,
              pack_count: 300,
              cards_per_pack: 15,
              min_deck_size: 40,
              addable_cards: { policy: "StandardBasics", custom: [] },
            },
          },
        },
      });

      await expect(loadDraftHostSession("huge-cube")).resolves.toMatchObject({ type: "invalid" });
    });

    it("round-trips per-seat workspace snapshots", async () => {
      const session = {
        ...testSession,
        perSeatWorkspaceSnapshots: { 0: validWorkspace() },
      };
      await saveDraftHostSession("workspace", session);

      const loaded = await loadDraftHostSession("workspace");

      expect(loaded).toMatchObject({ type: "admitted", session: { perSeatWorkspaceSnapshots: session.perSeatWorkspaceSnapshots } });
      expect(loaded.type === "admitted" && loaded.session).not.toBe(session);
    });

    it("normalizes a missing workspace map without mutating the stored session", async () => {
      mockStore.set("phase-draft-host:missing-workspace", testSession);

      const loaded = await loadDraftHostSession("missing-workspace");

      expect(loaded).toMatchObject({ type: "admitted", session: { perSeatWorkspaceSnapshots: {} } });
      expect(testSession.perSeatWorkspaceSnapshots).toBeUndefined();
    });

    it.each([
      ["array map", []],
      ["custom-prototype map", Object.create({ inherited: true })],
      ["invalid snapshot", { 0: { ...validWorkspace(), schemaVersion: 2 } }],
    ])("returns invalid for a malformed workspace map: %s", async (_label, value) => {
      mockStore.set("phase-draft-host:malformed-workspace", {
        ...testSession,
        perSeatWorkspaceSnapshots: value,
      });

      expect(await loadDraftHostSession("malformed-workspace")).toMatchObject({ type: "invalid" });
    });

    it.each(["", " ", "-1", "+1", "01", "1.0", "1e0", "0.5", "abc", String(Number.MAX_SAFE_INTEGER + 1)])(
      "returns invalid for non-canonical workspace seat key %j",
      async (key) => {
        const snapshots = Object.create(null) as Record<string, unknown>;
        snapshots[key] = validWorkspace();
        mockStore.set("phase-draft-host:bad-seat", {
          ...testSession,
          perSeatWorkspaceSnapshots: snapshots,
        });

        expect(await loadDraftHostSession("bad-seat")).toMatchObject({ type: "invalid" });
      },
    );

    it("accepts the largest canonical safe-integer seat key", async () => {
      const key = String(Number.MAX_SAFE_INTEGER);
      mockStore.set("phase-draft-host:max-seat", {
        ...testSession,
        perSeatWorkspaceSnapshots: { [key]: validWorkspace() },
      });

      const loaded = await loadDraftHostSession("max-seat");

      expect(loaded).toMatchObject({
        type: "admitted",
        session: { perSeatWorkspaceSnapshots: { [Number.MAX_SAFE_INTEGER]: validWorkspace() } },
      });
    });

    it("saves and loads active host resume metadata", () => {
      saveActiveDraftPod({
        id: "test-draft-1",
        roomCode: "ABCDE",
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Alice",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        phase: "drafting",
        pickCount: 12,
        updatedAt: Date.now(),
      });

      const loaded = loadActiveDraftPod();

      expect(loaded?.roomCode).toBe("ABCDE");
      expect(loaded?.phase).toBe("drafting");
      expect(loaded?.pickCount).toBe(12);
    });

    // The SECOND site of C.1's class: `isActiveDraftPodMeta` used to repeat
    // the kind chain inline instead of calling `isDraftKind`. Its silent
    // failure is the resume banner disappearing for a Winston pod, which no
    // type error would have named.
    it("keeps active resume metadata for every kind the DraftKind tuple names", () => {
      for (const kind of DRAFT_KINDS) {
        if (kind === "Quick") continue;
        saveActiveDraftPod({
          id: `active-${kind}`,
          roomCode: "ABCDE",
          kind,
          podSize: kind === "Winston" ? 2 : 8,
          hostDisplayName: "Alice",
          tournamentFormat: "Swiss",
          podPolicy: "Competitive",
          phase: "drafting",
          pickCount: 1,
          updatedAt: Date.now(),
        });

        expect(loadActiveDraftPod()?.kind, `${kind} must survive resume`).toBe(kind);
      }
    });

    it("clears active host resume metadata", () => {
      saveActiveDraftPod({
        id: "test-draft-1",
        roomCode: "ABCDE",
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Alice",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        phase: "lobby",
        pickCount: 0,
        updatedAt: Date.now(),
      });

      clearActiveDraftPod();

      expect(loadActiveDraftPod()).toBeNull();
    });

    it("does not clear metadata replaced while an older resume was loading", () => {
      const older = {
        id: "test-draft-1", roomCode: "ABCDE", updatedAt: Date.now(),
      };
      saveActiveDraftPod({
        id: older.id,
        roomCode: older.roomCode,
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Alice",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        phase: "drafting",
        pickCount: 1,
        updatedAt: older.updatedAt,
      });
      saveActiveDraftPod({
        id: "new-draft",
        roomCode: "FGHJK",
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Alice",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        phase: "lobby",
        pickCount: 0,
        updatedAt: older.updatedAt + 1,
      });

      clearActiveDraftPodIfCurrent(older);

      expect(loadActiveDraftPod()).toMatchObject({ id: "new-draft", roomCode: "FGHJK" });
    });

    it("clears the active host locator only while it names the given pod", () => {
      const meta = (id: string, updatedAt: number) => ({
        id,
        roomCode: "ABCDE",
        kind: "Premier" as const,
        podSize: 8,
        hostDisplayName: "Alice",
        tournamentFormat: "Swiss" as const,
        podPolicy: "Competitive" as const,
        phase: "drafting" as const,
        pickCount: 1,
        updatedAt,
      });
      saveActiveDraftPod(meta("newer-pod", Date.now()));
      clearActiveDraftPodFor("left-pod");
      expect(loadActiveDraftPod()).toMatchObject({ id: "newer-pod" });

      clearActiveDraftPodFor("newer-pod");
      expect(inspectActiveDraftPod()).toEqual({ type: "absent" });

      saveActiveDraftPod(meta("left-pod", 1));
      expect(inspectActiveDraftPod()).toMatchObject({ type: "invalid", capture: { id: "left-pod" } });
      clearActiveDraftPodFor("left-pod");
      expect(inspectActiveDraftPod()).toEqual({ type: "absent" });
    });

    it("classifies only live snapshot states as host-resumable", () => {
      expect(persistedDraftHostSessionState({ ...testSession, draftStarted: false, draftSessionJson: null })).toBe("live");
      expect(persistedDraftHostSessionState(testSession)).toBe("live");
      expect(persistedDraftHostSessionState({ ...testSession, draftSessionJson: '{"status":"Complete"}' })).toBe("terminal");
      expect(persistedDraftHostSessionState({ ...testSession, draftSessionJson: '{"status":"Abandoned"}' })).toBe("invalid");
      expect(persistedDraftHostSessionState({ ...testSession, draftSessionJson: "not json" })).toBe("invalid");
    });

    it("reports malformed active metadata as invalid", () => {
      localStorage.setItem("phase-active-draft-pod", JSON.stringify({ id: "draft", roomCode: "lower", updatedAt: 1 }));

      expect(inspectActiveDraftPod()).toMatchObject({ type: "invalid" });
    });

    it.each(["lobby", "drafting", "review", "deckbuilding", "pairing", "matchInProgress", "complete"] as const)(
      "reads back an active host record saved in the %s phase",
      (phase) => {
        const meta = {
          id: `active-${phase}`,
          roomCode: "ABCDE",
          kind: "Premier" as const,
          podSize: 8,
          hostDisplayName: "Alice",
          tournamentFormat: "Swiss" as const,
          podPolicy: "Competitive" as const,
          phase,
          pickCount: 3,
          updatedAt: Date.now(),
        };
        saveActiveDraftPod(meta);
        expect(localStorage.getItem("phase-active-draft-pod")).toBe(JSON.stringify(meta));

        expect(inspectActiveDraftPod()).toEqual({
          type: "present",
          meta,
          capture: { id: meta.id, roomCode: meta.roomCode, updatedAt: meta.updatedAt },
        });
        expect(loadActiveDraftPod()).toEqual(meta);
      },
    );

    it.each(["Review", "roundComplete"])(
      "keeps an active host record saved in the unknown %s phase unread and in storage",
      (phase) => {
        const updatedAt = Date.now();
        const raw = JSON.stringify({
          id: "active-unknown",
          roomCode: "ABCDE",
          kind: "Premier",
          podSize: 8,
          hostDisplayName: "Alice",
          tournamentFormat: "Swiss",
          podPolicy: "Competitive",
          phase,
          pickCount: 3,
          updatedAt,
        });
        localStorage.setItem("phase-active-draft-pod", raw);
        expect(localStorage.getItem("phase-active-draft-pod")).toBe(raw);

        expect(inspectActiveDraftPod()).toEqual({
          type: "invalid",
          capture: { id: "active-unknown", roomCode: "ABCDE", updatedAt },
        });
        expect(loadActiveDraftPod()).toBeNull();
        expect(localStorage.getItem("phase-active-draft-pod")).toBe(raw);
      },
    );

    it("publishes, guards, and restores exact host locator receipts including write-then-throw", async () => {
      const makeMeta = (id: string, roomCode: string) => ({
        id,
        roomCode,
        kind: "Premier" as const,
        podSize: 8,
        hostDisplayName: "Alice",
        tournamentFormat: "Swiss" as const,
        podPolicy: "Competitive" as const,
        phase: "drafting" as const,
        pickCount: 2,
        updatedAt: Date.now(),
      });

      // Normal publish writes exact next value and readback matches
      expect(captureDraftHostLocator()).toBeNull();
      const firstPub = prepareDraftHostLocator(captureDraftHostLocator(), makeMeta("pod-1", "AAAAA"));
      await publishDraftHostLocator(firstPub);
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(firstPub.next);

      // Concurrent overwrite before publish throws without writing
      const prev = captureDraftHostLocator();
      const secondPub = prepareDraftHostLocator(prev, makeMeta("pod-2", "BBBBB"));
      const concurrent = JSON.stringify(makeMeta("pod-other", "CCCCC"));
      localStorage.setItem(ACTIVE_DRAFT_POD_KEY, concurrent);
      await expect(publishDraftHostLocator(secondPub)).rejects.toThrow("Draft host locator changed");
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(concurrent);

      // Restore after third-party overwrite preserves third-party value. The
      // receipt is the publication as written: it records the plain locator
      // it replaced as its predecessor, decided at the write.
      let thirdPartyPub = prepareDraftHostLocator(concurrent, makeMeta("pod-3", "DDDDD"));
      await publishDraftHostLocator(thirdPartyPub, (written) => { thirdPartyPub = written; });
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(thirdPartyPub.next);
      expect(JSON.parse(thirdPartyPub.next).predecessor?.pod).toEqual(JSON.parse(concurrent));
      const newerThirdParty = JSON.stringify(makeMeta("pod-newer", "EEEEE"));
      localStorage.setItem(ACTIVE_DRAFT_POD_KEY, newerThirdParty);
      await restoreDraftHostLocator(thirdPartyPub);
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(newerThirdParty);

      // Write-then-throw on setItem restores prior string value
      const priorString = captureDraftHostLocator();
      expect(priorString).toBe(newerThirdParty);
      let writeThrowPub = prepareDraftHostLocator(priorString, makeMeta("pod-4", "FFFFF"));
      const origSetItem = localStorage.setItem.bind(localStorage);
      const setItemSpy = vi.spyOn(localStorage, "setItem").mockImplementationOnce((key: string, value: string) => {
        origSetItem(key, value);
        throw new Error("quota after write");
      });
      await expect(publishDraftHostLocator(writeThrowPub, (written) => { writeThrowPub = written; }))
        .rejects.toThrow("quota after write");
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(writeThrowPub.next);
      expect(JSON.parse(writeThrowPub.next).predecessor?.pod).toEqual(JSON.parse(priorString!));
      setItemSpy.mockRestore();
      await restoreDraftHostLocator(writeThrowPub);
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(priorString);

      // Write-then-throw when previous === null removes the key on restore
      localStorage.removeItem(ACTIVE_DRAFT_POD_KEY);
      const nullPrevPub = prepareDraftHostLocator(null, makeMeta("pod-5", "GGGGG"));
      const nullSpy = vi.spyOn(localStorage, "setItem").mockImplementationOnce((key: string, value: string) => {
        origSetItem(key, value);
        throw new Error("quota after initial write");
      });
      await expect(publishDraftHostLocator(nullPrevPub)).rejects.toThrow("quota after initial write");
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(nullPrevPub.next);
      nullSpy.mockRestore();
      await restoreDraftHostLocator(nullPrevPub);
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBeNull();

      // Readback mismatch during restore throws compensation failure
      let mismatchPub = prepareDraftHostLocator(priorString, makeMeta("pod-6", "HHHHH"));
      localStorage.setItem(ACTIVE_DRAFT_POD_KEY, priorString!);
      await publishDraftHostLocator(mismatchPub, (written) => { mismatchPub = written; });
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(mismatchPub.next);
      expect(JSON.parse(mismatchPub.next).predecessor?.pod).toEqual(JSON.parse(priorString!));
      const noopRestore = vi.spyOn(localStorage, "setItem").mockImplementationOnce(() => {});
      await expect(restoreDraftHostLocator(mismatchPub)).rejects.toThrow(
        "Draft host locator compensation failed",
      );
      noopRestore.mockRestore();
    });

    describe("a host locator's recorded predecessor", () => {
      const podMeta = (id: string, roomCode: string) => ({
        id,
        roomCode,
        kind: "Premier" as const,
        podSize: 8,
        hostDisplayName: "Alice",
        tournamentFormat: "Swiss" as const,
        podPolicy: "Competitive" as const,
        phase: "drafting" as const,
        pickCount: 2,
        updatedAt: Date.now(),
      });
      const sessionNaming = (id: string, roomCode: string, draftSessionJson = '{"status":"Drafting"}') => ({
        ...testSession,
        persistenceId: id,
        roomCode,
        draftSessionJson,
      });
      const admitted = (id: string, roomCode: string): DraftHostSessionLoadResult => ({
        type: "admitted",
        session: sessionNaming(id, roomCode),
      });
      const loaderFrom = (results: Record<string, DraftHostSessionLoadResult>) =>
        vi.fn(async (id: string): Promise<DraftHostSessionLoadResult> => results[id] ?? { type: "absent" });

      it("records a locator without a predecessor as it is, without reading its record", async () => {
        const committed = podMeta("pod-A", "AAAAA");
        const load = loaderFrom({});
        await expect(resolveDraftHostLocatorPredecessor(JSON.stringify(committed), load)).resolves.toEqual(committed);
        expect(load).not.toHaveBeenCalled();
      });

      it("records what a reader would find behind a locator that carries a predecessor, without that predecessor", async () => {
        const committed = podMeta("pod-A", "AAAAA");
        const unfinished = podMeta("pod-B", "BBBBB");
        const previous = prepareDraftHostLocator(null, unfinished, committed).next;
        expect(JSON.parse(previous)).toHaveProperty("predecessor.pod.id", "pod-A");

        const fallback = await resolveDraftHostLocatorPredecessor(previous, loaderFrom({ "pod-A": admitted("pod-A", "AAAAA") }));
        expect(fallback).toEqual(committed);
        expect(fallback).not.toHaveProperty("predecessor");

        const landed = await resolveDraftHostLocatorPredecessor(previous, loaderFrom({
          "pod-A": admitted("pod-A", "AAAAA"),
          "pod-B": admitted("pod-B", "BBBBB"),
        }));
        expect(landed).toEqual(unfinished);
        expect(landed).not.toHaveProperty("predecessor");
      });

      it("refuses to record a predecessor it cannot read and records none behind an ended one", async () => {
        const previous = prepareDraftHostLocator(null, podMeta("pod-B", "BBBBB"), podMeta("pod-A", "AAAAA")).next;
        const unreadable = new Error("predecessor unreadable");
        await expect(resolveDraftHostLocatorPredecessor(previous, loaderFrom({
          "pod-A": { type: "readFailure", error: unreadable },
        }))).rejects.toBe(unreadable);
        const ended = loaderFrom({
          "pod-A": { type: "terminal", session: sessionNaming("pod-A", "AAAAA", '{"status":"Complete"}') },
        });
        await expect(resolveDraftHostLocatorPredecessor(previous, ended)).resolves.toBeNull();
        // A reader does not follow the ended predecessor either.
        await expect(resolveActiveDraftPod(JSON.parse(previous), ended))
          .resolves.toMatchObject({ via: "locator", pod: { id: "pod-B" }, loaded: { type: "absent" } });
      });

      it("reads a locator an earlier build wrote, with no predecessor, through its own record", async () => {
        const meta = podMeta("pod-A", "AAAAA");
        await saveDraftHostSession("pod-A", sessionNaming("pod-A", "AAAAA"));
        localStorage.setItem(ACTIVE_DRAFT_POD_KEY, JSON.stringify(meta));
        const active = inspectActiveDraftPod();
        expect(active.type).toBe("present");
        if (active.type !== "present") return;

        const resolution = await resolveActiveDraftPod(active.meta, loadDraftHostSession);

        expect(resolution.via).toBe("locator");
        expect(resolution.pod).toEqual(meta);
        expect(resolution.loaded).toEqual(await loadDraftHostSession("pod-A"));
        expect(resolution.loaded.type).toBe("admitted");
      });

      it("keeps a locator that carries a predecessor readable and clearable by its capture", async () => {
        const unfinished = podMeta("pod-B", "BBBBB");
        const committed = prepareDraftHostLocator(null, podMeta("pod-A", "AAAAA"));
        await publishDraftHostLocator(committed);
        let publication = prepareDraftHostLocator(committed.next, unfinished, podMeta("pod-A", "AAAAA"));
        await publishDraftHostLocator(publication, (written) => { publication = written; });
        expect(captureDraftHostLocator()).toBe(publication.next);

        const active = inspectActiveDraftPod();
        expect(active).toMatchObject({
          type: "present",
          capture: { id: "pod-B", roomCode: "BBBBB", updatedAt: unfinished.updatedAt },
        });
        if (active.type !== "present") return;
        clearActiveDraftPodIfCurrent(active.capture);
        expect(captureDraftHostLocator()).toBeNull();
      });

      it("reads an ended record behind a locator as that pod's end, not as an unfinished publication", async () => {
        await saveDraftHostSession("pod-B", sessionNaming("pod-B", "BBBBB", '{"status":"Complete"}'));
        await saveDraftHostSession("pod-A", sessionNaming("pod-A", "AAAAA"));
        const committed = prepareDraftHostLocator(null, podMeta("pod-A", "AAAAA"));
        await publishDraftHostLocator(committed);
        await publishDraftHostLocator(prepareDraftHostLocator(committed.next, podMeta("pod-B", "BBBBB"), podMeta("pod-A", "AAAAA")));
        const active = inspectActiveDraftPod();
        expect(active.type).toBe("present");
        if (active.type !== "present") return;
        expect(await loadDraftHostSession("pod-A")).toMatchObject({ type: "admitted" });

        const resolution = await resolveActiveDraftPod(active.meta, loadDraftHostSession);

        expect(resolution.via).toBe("locator");
        expect(resolution.loaded.type).toBe("terminal");
      });

      /** A locator recording `pod-A` as the predecessor of the unfinished `pod-B`, with `pod-A` committed. */
      async function unfinishedOverCommitted() {
        await saveDraftHostSession("pod-A", sessionNaming("pod-A", "AAAAA"));
        const publication = prepareDraftHostLocator(null, podMeta("pod-B", "BBBBB"), podMeta("pod-A", "AAAAA"));
        return JSON.parse(publication.next) as Parameters<typeof resolveActiveDraftPod>[0];
      }

      it("follows a recorded predecessor when no landing is marked, as for a locator an earlier build wrote", async () => {
        const meta = await unfinishedOverCommitted();
        expect(mockStore.has(ACTIVE_DRAFT_POD_LANDING_KEY)).toBe(false);

        await expect(resolveActiveDraftPod(meta, loadDraftHostSession)).resolves.toMatchObject({
          via: "predecessor",
          pod: { id: "pod-A" },
          loaded: { type: "admitted" },
        });
      });

      it.each([
        ["a number", 42],
        ["an object", {}],
        ["an empty string", ""],
      ])("reads a landing mark holding %s as no mark and follows the predecessor", async (_label, value) => {
        const meta = await unfinishedOverCommitted();
        mockStore.set(ACTIVE_DRAFT_POD_LANDING_KEY, value);

        await expect(resolveActiveDraftPod(meta, loadDraftHostSession)).resolves.toMatchObject({
          via: "predecessor",
          pod: { id: "pod-A" },
          loaded: { type: "admitted" },
        });
      });

      it("reads an unreadable landing mark as a read failure of the locator's own pod", async () => {
        const meta = await unfinishedOverCommitted();
        const unreadable = new Error("mark unreadable");
        idb.get.mockImplementation((key) => key === ACTIVE_DRAFT_POD_LANDING_KEY
          ? Promise.reject(unreadable)
          : Promise.resolve(mockStore.get(key) ?? undefined));

        await expect(resolveActiveDraftPod(meta, loadDraftHostSession)).resolves.toEqual({
          pod: meta,
          loaded: { type: "readFailure", error: unreadable },
          via: "locator",
        });
      });

      it("follows the predecessor of a locator whose own record names another room, without reading the landing mark", async () => {
        const meta = await unfinishedOverCommitted();
        await saveDraftHostSession("pod-B", sessionNaming("pod-B", "CCCCC"));
        idb.get.mockImplementation((key) => key === ACTIVE_DRAFT_POD_LANDING_KEY
          ? Promise.reject(new Error("mark unreadable"))
          : Promise.resolve(mockStore.get(key) ?? undefined));

        await expect(resolveActiveDraftPod(meta, loadDraftHostSession)).resolves.toMatchObject({
          via: "predecessor",
          pod: { id: "pod-A" },
          loaded: { type: "admitted" },
        });
        // Reach: the locator's own record is admitted, naming its pod in another room.
        await expect(loadDraftHostSession("pod-B")).resolves.toMatchObject({
          type: "admitted",
          session: { persistenceId: "pod-B", roomCode: "CCCCC" },
        });
        expect(idb.get.mock.calls.some(([key]) => key === ACTIVE_DRAFT_POD_LANDING_KEY)).toBe(false);
      });

      describe("the reader's guarded clear", () => {
        const captureOf = (meta: { id: string; roomCode: string; updatedAt: number }) => ({
          id: meta.id,
          roomCode: meta.roomCode,
          updatedAt: meta.updatedAt,
        });
        const storedCapture = () => {
          const active = inspectActiveDraftPod();
          return active.type === "present" ? active.capture : null;
        };

        it.each([
          ["ended", sessionNaming("pod-B", "BBBBB", '{"status":"Complete"}')],
          ["naming another pod", sessionNaming("pod-B", "CCCCC")],
        ])("clears a locator whose record is %s", async (_label, session) => {
          const meta = podMeta("pod-B", "BBBBB");
          saveActiveDraftPod(meta);
          await saveDraftHostSession("pod-B", session);

          await expect(clearActiveDraftPodIfUnresumable(captureOf(meta), loadDraftHostSession))
            .resolves.toEqual({ type: "cleared" });
          expect(captureDraftHostLocator()).toBeNull();
        });

        it("keeps a locator whose record landed since, with the locator's capture", async () => {
          const meta = podMeta("pod-B", "BBBBB");
          saveActiveDraftPod(meta);
          await saveDraftHostSession("pod-B", sessionNaming("pod-B", "BBBBB"));

          await expect(clearActiveDraftPodIfUnresumable(captureOf(meta), loadDraftHostSession))
            .resolves.toEqual({ type: "kept", capture: storedCapture() });
          expect(captureDraftHostLocator()).toBe(JSON.stringify(meta));
        });

        it("keeps a locator that replaced the captured one, with the replacement's capture", async () => {
          const meta = podMeta("pod-B", "BBBBB");
          const replacement = podMeta("pod-C", "CCCCC");
          saveActiveDraftPod(replacement);

          await expect(clearActiveDraftPodIfUnresumable(captureOf(meta), loadDraftHostSession))
            .resolves.toEqual({ type: "kept", capture: captureOf(replacement) });
          expect(storedCapture()).toEqual(captureOf(replacement));
        });

        it("reports a missing locator and removes nothing", async () => {
          const meta = podMeta("pod-B", "BBBBB");

          await expect(clearActiveDraftPodIfUnresumable(captureOf(meta), loadDraftHostSession))
            .resolves.toEqual({ type: "missing" });
          expect(captureDraftHostLocator()).toBeNull();
        });

        it("keeps the locator when its record read does not answer within the bound", async () => {
          const meta = podMeta("pod-B", "BBBBB");
          saveActiveDraftPod(meta);
          const unanswered = vi.fn(() => new Promise<DraftHostSessionLoadResult>(() => {}));

          await expect(clearActiveDraftPodIfUnresumable(captureOf(meta), unanswered))
            .resolves.toEqual({ type: "kept", capture: storedCapture() });
          expect(unanswered).toHaveBeenCalledWith("pod-B");
          expect(captureDraftHostLocator()).toBe(JSON.stringify(meta));
        });

        it("keeps the locator when its record read fails", async () => {
          const meta = podMeta("pod-B", "BBBBB");
          saveActiveDraftPod(meta);
          const unreadable = new Error("record unreadable");
          idb.get.mockImplementation((key) => key === "phase-draft-host:pod-B"
            ? Promise.reject(unreadable)
            : Promise.resolve(mockStore.get(key) ?? undefined));

          await expect(clearActiveDraftPodIfUnresumable(captureOf(meta), loadDraftHostSession))
            .resolves.toEqual({ type: "kept", capture: storedCapture() });
          // Reach: the clear read the locator's record, and that read fails.
          expect(idb.get.mock.calls.some(([key]) => key === "phase-draft-host:pod-B")).toBe(true);
          await expect(loadDraftHostSession("pod-B")).resolves.toEqual({ type: "readFailure", error: unreadable });
          expect(captureDraftHostLocator()).toBe(JSON.stringify(meta));
        });

        it("keeps a locator its own pod's progress moved since the capture, with the moved capture", async () => {
          const meta = podMeta("pod-B", "BBBBB");
          const progressed = { ...meta, pickCount: meta.pickCount + 1, updatedAt: meta.updatedAt + 1 };
          saveActiveDraftPod(progressed);

          await expect(clearActiveDraftPodIfUnresumable(captureOf(meta), loadDraftHostSession))
            .resolves.toEqual({ type: "kept", capture: captureOf(progressed) });
          // Reach: the moved locator is the same pod in the same room, and its record is absent.
          expect(captureOf(progressed)).toMatchObject({ id: meta.id, roomCode: meta.roomCode });
          await expect(loadDraftHostSession("pod-B")).resolves.toEqual({ type: "absent" });
          expect(captureDraftHostLocator()).toBe(JSON.stringify(progressed));
        });
      });
    });
  });

  describe("host storage lane and transfer authority", () => {
    function deferred<T = void>() {
      let resolve!: (value: T | PromiseLike<T>) => void;
      let reject!: (reason?: unknown) => void;
      const promise = new Promise<T>((res, rej) => {
        resolve = res;
        reject = rej;
      });
      return { promise, resolve, reject };
    }

    function sessionFor(id: string, overrides: Partial<PersistedDraftHostSession> = {}): PersistedDraftHostSession {
      return {
        persistenceId: id,
        roomCode: "ABCDE",
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Alice",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        seatTokens: { 0: "host-token", 1: "guest-1-token" },
        seatNames: { 0: "Alice", 1: "Before" },
        kickedTokens: [],
        draftStarted: true,
        draftCode: "draft-12345678",
        draftSessionJson: '{"status":"Drafting"}',
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        ...overrides,
      };
    }

    it.each(["legacy", "owned"] as const)(
      "detaches queued %s host snapshots at issue time including nested seats and workspace",
      async (mode) => {
        const id = `detach-${mode}`;
        const key = `phase-draft-host:${id}`;
        let owner = null as Awaited<ReturnType<typeof prepareDraftHostSessionTransfer>> extends { commit(): infer O } ? O | null : never;
        if (mode === "owned") {
          const res = reserveDraftHostSession(id);
          const transfer = await prepareDraftHostSessionTransfer(res, null);
          owner = transfer.commit();
          await expect(
            saveOwnedDraftHostSession(owner, sessionFor(`${id}-mismatch`)),
          ).rejects.toThrow("does not match its storage owner");
        }

        const firstEntered = deferred();
        const releaseFirst = deferred();
        idb.set.mockImplementationOnce(async (k, v) => {
          firstEntered.resolve();
          await releaseFirst.promise;
          mockStore.set(k, v);
        });

        const firstSnapshot = sessionFor(id, { hostDisplayName: "First" });
        const laterSnapshot = sessionFor(id, {
          seatNames: { 0: "Alice", 1: "Before" },
          perSeatWorkspaceSnapshots: { 1: validWorkspace() },
        });

        const firstWrite = mode === "owned"
          ? saveOwnedDraftHostSession(owner!, firstSnapshot)
          : saveDraftHostSession(id, firstSnapshot);
        await firstEntered.promise;

        const secondWrite = mode === "owned"
          ? saveOwnedDraftHostSession(owner!, laterSnapshot)
          : saveDraftHostSession(id, laterSnapshot);

        laterSnapshot.seatNames[1] = "After";
        laterSnapshot.perSeatWorkspaceSnapshots![1]!.placements["card-1"]!.zone = "sideboard";

        releaseFirst.resolve();
        await Promise.all([firstWrite, secondWrite]);

        expect(mockStore.get(key)).toMatchObject({
          seatNames: { 1: "Before" },
          perSeatWorkspaceSnapshots: {
            1: { placements: { "card-1": { zone: "deck" } } },
          },
        });

        if (owner) expect(releaseDraftHostSession(owner)).toBe(true);
      },
    );

    it.each(["save", "clear"] as const)(
      "serializes a same-key %s behind a held save while allowing independent keys to progress",
      async (nextOp) => {
        const id = `order-after-save-${nextOp}`;
        const key = `phase-draft-host:${id}`;
        const independentId = `${id}-independent`;
        const independentKey = `phase-draft-host:${independentId}`;
        const firstEntered = deferred();
        const releaseFirst = deferred();

        idb.set.mockImplementation(async (k, v) => {
          if (k === key && idb.set.mock.calls.filter(([calledKey]) => calledKey === key).length === 1) {
            firstEntered.resolve();
            await releaseFirst.promise;
          }
          mockStore.set(k, v);
        });

        const first = saveDraftHostSession(id, sessionFor(id, { hostDisplayName: "First" }));
        await firstEntered.promise;

        const second = nextOp === "save"
          ? saveDraftHostSession(id, sessionFor(id, { hostDisplayName: "Second" }))
          : clearDraftHostSession(id);

        await saveDraftHostSession(independentId, sessionFor(independentId, { hostDisplayName: "Other" }));
        expect(mockStore.get(independentKey)).toMatchObject({ hostDisplayName: "Other" });
        expect(idb.set.mock.calls.filter(([calledKey]) => calledKey === key)).toHaveLength(1);
        expect(idb.del).not.toHaveBeenCalled();

        releaseFirst.resolve();
        await Promise.all([first, second]);

        if (nextOp === "save") {
          expect(mockStore.get(key)).toMatchObject({ hostDisplayName: "Second" });
        } else {
          expect(idb.del).toHaveBeenCalledTimes(1);
          expect(mockStore.get(key)).toBeUndefined();
        }
      },
    );

    it.each([false, true] as const)(
      "serializes a same-key save behind a held clear (del fails=%s) without stalling independent keys",
      async (fail) => {
        const id = `order-after-clear-${String(fail)}`;
        const key = `phase-draft-host:${id}`;
        const independentId = `${id}-independent`;
        const clearEntered = deferred();
        const releaseClear = deferred();

        idb.del.mockImplementationOnce(async (k) => {
          clearEntered.resolve();
          await releaseClear.promise;
          if (fail) throw new Error("delete failed");
          mockStore.delete(k);
        });

        const clearing = clearDraftHostSession(id);
        await clearEntered.promise;

        const saving = saveDraftHostSession(id, sessionFor(id, { hostDisplayName: "AfterClear" }));
        await saveDraftHostSession(independentId, sessionFor(independentId));
        expect(idb.set.mock.calls.some(([calledKey]) => calledKey === key)).toBe(false);

        releaseClear.resolve();
        await Promise.all([clearing, saving]);

        expect(mockStore.get(key)).toMatchObject({ hostDisplayName: "AfterClear" });
      },
    );

    it("propagates a save failure without wedging later writes on the same key", async () => {
      const id = "recover-after-save-failure";
      const key = `phase-draft-host:${id}`;
      const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
      try {
        idb.set.mockRejectedValueOnce(new Error("quota exceeded"));

        await expect(saveDraftHostSession(id, sessionFor(id, { hostDisplayName: "Failed" }))).rejects.toThrow(
          "quota exceeded",
        );
        await saveDraftHostSession(id, sessionFor(id, { hostDisplayName: "Recovered" }));
        expect(mockStore.get(key)).toMatchObject({ hostDisplayName: "Recovered" });
      } finally {
        warn.mockRestore();
      }
    });

    it("keeps reservations non-exclusive, drains issued writes on transfer preparation, and fences stale owners", async () => {
      const id = "transfer-fence";
      const key = `phase-draft-host:${id}`;
      const otherId = `${id}-other`;

      const resA = reserveDraftHostSession(id);
      const transferA = await prepareDraftHostSessionTransfer(resA, null);
      const ownerA = transferA.commit();

      const resB = reserveDraftHostSession(id);
      const resWrong = reserveDraftHostSession(id);
      await saveOwnedDraftHostSession(ownerA, sessionFor(id, { hostDisplayName: "A-after-reserve" }));
      expect(mockStore.get(key)).toMatchObject({ hostDisplayName: "A-after-reserve" });

      const aWriteEntered = deferred();
      const releaseAWrite = deferred();
      idb.set.mockImplementationOnce(async (k, v) => {
        aWriteEntered.resolve();
        await releaseAWrite.promise;
        mockStore.set(k, v);
      });

      const issuedAWrite = saveOwnedDraftHostSession(ownerA, sessionFor(id, { hostDisplayName: "A-issued" }));
      await aWriteEntered.promise;

      let prepared = false;
      const preparingB = prepareDraftHostSessionTransfer(resB, ownerA).then((t) => {
        prepared = true;
        return t;
      });
      const wrongExpected = prepareDraftHostSessionTransfer(resWrong, null);
      const staleSave = saveOwnedDraftHostSession(ownerA, sessionFor(id, { hostDisplayName: "A-stale" }));
      const staleClear = clearOwnedDraftHostSession(ownerA);

      await saveDraftHostSession(otherId, sessionFor(otherId, { hostDisplayName: "Independent" }));
      expect(mockStore.get(`phase-draft-host:${otherId}`)).toMatchObject({ hostDisplayName: "Independent" });
      expect(prepared).toBe(false);

      releaseAWrite.resolve();
      await issuedAWrite;
      const transferB = await preparingB;
      expect(prepared).toBe(true);
      expect(transferB.checkpoint()).toMatchObject({
        type: "admitted",
        session: { hostDisplayName: "A-issued" },
      });

      let legacyCompleted = false;
      const queuedLegacy = saveDraftHostSession(id, sessionFor(id, { hostDisplayName: "LegacyAfterB" })).then(() => {
        legacyCompleted = true;
      });
      await transferB.save(sessionFor(id, { hostDisplayName: "B-committed" }));
      await transferB.promote(() => {});
      expect(legacyCompleted).toBe(false);

      const ownerB = transferB.commit();

      await expect(wrongExpected).rejects.toThrow("Stale");
      await expect(staleSave).rejects.toThrow("Stale");
      await expect(staleClear).rejects.toThrow("Stale");
      await queuedLegacy;
      expect(legacyCompleted).toBe(true);
      expect(mockStore.get(key)).toMatchObject({ hostDisplayName: "LegacyAfterB" });

      await saveOwnedDraftHostSession(ownerB, sessionFor(id, { hostDisplayName: "B-live" }));
      expect(mockStore.get(key)).toMatchObject({ hostDisplayName: "B-live" });
      await expect(saveOwnedDraftHostSession(ownerA, sessionFor(id))).rejects.toThrow("Stale");

      expect(releaseDraftHostSession(resWrong)).toBe(true);
      expect(releaseDraftHostSession(ownerB)).toBe(true);
    });

    it("drains an issued clear before transfer preparation even after the prior owner releases", async () => {
      const id = "transfer-after-issued-clear";
      const resA = reserveDraftHostSession(id);
      const ownerA = (await prepareDraftHostSessionTransfer(resA, null)).commit();
      await saveOwnedDraftHostSession(ownerA, sessionFor(id, { hostDisplayName: "Initial" }));

      const clearEntered = deferred();
      const releaseClear = deferred();
      idb.del.mockImplementationOnce(async (k) => {
        clearEntered.resolve();
        await releaseClear.promise;
        mockStore.delete(k);
      });

      const issuedClear = clearOwnedDraftHostSession(ownerA);
      await clearEntered.promise;
      expect(releaseDraftHostSession(ownerA)).toBe(true);

      const resB = reserveDraftHostSession(id);
      let prepared = false;
      const preparingB = prepareDraftHostSessionTransfer(resB, null).then((t) => {
        prepared = true;
        return t;
      });
      const queuedStaleClear = clearOwnedDraftHostSession(ownerA);

      await Promise.resolve();
      await Promise.resolve();
      expect(prepared).toBe(false);

      releaseClear.resolve();
      await issuedClear;
      const transferB = await preparingB;
      expect(transferB.checkpoint()).toEqual({ type: "absent" });

      const ownerB = transferB.commit();
      await expect(queuedStaleClear).rejects.toThrow("Stale");
      expect(releaseDraftHostSession(ownerB)).toBe(true);
    });

    it("releases the lane and preserves the installed owner and reservation when checkpoint read fails", async () => {
      const id = "failed-checkpoint-read";
      const key = `phase-draft-host:${id}`;
      const resA = reserveDraftHostSession(id);
      const ownerA = (await prepareDraftHostSessionTransfer(resA, null)).commit();
      await saveOwnedDraftHostSession(ownerA, sessionFor(id, { hostDisplayName: "A0" }));

      const resB = reserveDraftHostSession(id);
      const checkpointReadEntered = deferred();
      const rejectCheckpointRead = deferred();
      const failure = new Error("idb read error");
      idb.get.mockImplementationOnce(async () => {
        checkpointReadEntered.resolve();
        await rejectCheckpointRead.promise;
        throw failure;
      });

      const setCallsBefore = idb.set.mock.calls.length;
      const delCallsBefore = idb.del.mock.calls.length;
      const preparation = prepareDraftHostSessionTransfer(resB, ownerA);
      await checkpointReadEntered.promise;

      const observedAWrite = saveOwnedDraftHostSession(
        ownerA,
        sessionFor(id, { hostDisplayName: "A1" }),
      ).then(() => "saved");

      rejectCheckpointRead.resolve();
      await expect(preparation).rejects.toBe(failure);
      expect(await observedAWrite).toBe("saved");
      expect(idb.set.mock.calls.length).toBe(setCallsBefore + 1);
      expect(idb.del.mock.calls.length).toBe(delCallsBefore);
      expect(mockStore.get(key)).toMatchObject({ hostDisplayName: "A1" });

      const transferC = await prepareDraftHostSessionTransfer(resB, ownerA);
      expect(transferC.checkpoint()).toMatchObject({
        type: "admitted",
        session: { hostDisplayName: "A1" },
      });
      const ownerC = transferC.commit();
      expect(releaseDraftHostSession(ownerC)).toBe(true);
    });

    it("enforces releaseDraftHostSession guards for active transfers, stale handles, and in-flight writes", async () => {
      const id = "release-guards";
      const resA = reserveDraftHostSession(id);
      const transferA = await prepareDraftHostSessionTransfer(resA, null);
      expect(releaseDraftHostSession(resA)).toBe(false);
      const ownerA = transferA.commit();
      expect(releaseDraftHostSession(resA)).toBe(false);

      const idleRes = reserveDraftHostSession(id);
      expect(releaseDraftHostSession(idleRes)).toBe(true);
      expect(releaseDraftHostSession(idleRes)).toBe(false);

      const resB = reserveDraftHostSession(id);
      const transferB = await prepareDraftHostSessionTransfer(resB, ownerA);
      expect(releaseDraftHostSession(resB)).toBe(false);
      expect(releaseDraftHostSession(ownerA)).toBe(false);
      const ownerB = transferB.commit();
      expect(releaseDraftHostSession(ownerA)).toBe(false);

      const writeEntered = deferred();
      const releaseWrite = deferred();
      idb.set.mockImplementationOnce(async (k, v) => {
        writeEntered.resolve();
        await releaseWrite.promise;
        mockStore.set(k, v);
      });

      const inFlight = saveOwnedDraftHostSession(ownerB, sessionFor(id, { hostDisplayName: "InFlight" }));
      await writeEntered.promise;
      expect(releaseDraftHostSession(ownerB)).toBe(true);
      expect(releaseDraftHostSession(ownerB)).toBe(false);

      const resC = reserveDraftHostSession(id);
      let prepared = false;
      const preparingC = prepareDraftHostSessionTransfer(resC, null).then((t) => {
        prepared = true;
        return t;
      });
      await Promise.resolve();
      await Promise.resolve();
      expect(prepared).toBe(false);

      releaseWrite.resolve();
      await inFlight;
      const transferC = await preparingC;
      expect(prepared).toBe(true);
      const ownerC = transferC.commit();
      expect(releaseDraftHostSession(ownerC)).toBe(true);
    });

    it.each([false, true] as const)(
      "rolls back transfer writes to the exact prior state and mints a fresh predecessor owner (hasPredecessor=%s)",
      async (hasPredecessor) => {
        const id = `rollback-predecessor-${String(hasPredecessor)}`;
        const key = `phase-draft-host:${id}`;
        const independentId = `${id}-independent`;
        const warn = vi.spyOn(console, "warn").mockImplementation(() => {});

        try {
          let ownerA = null as Awaited<ReturnType<typeof prepareDraftHostSessionTransfer>> extends { commit(): infer O } ? O | null : never;
          const initialSnapshot = sessionFor(id, { hostDisplayName: "PriorOwner" });
          if (hasPredecessor) {
            const resA = reserveDraftHostSession(id);
            ownerA = (await prepareDraftHostSessionTransfer(resA, null)).commit();
            await saveOwnedDraftHostSession(ownerA, initialSnapshot);
          }

          const resB = reserveDraftHostSession(id);
          const transferB = await prepareDraftHostSessionTransfer(resB, ownerA);
          const checkpointView = transferB.checkpoint();
          if (hasPredecessor) {
            expect(checkpointView).toMatchObject({ type: "admitted", session: { hostDisplayName: "PriorOwner" } });
            if (checkpointView.type === "admitted") checkpointView.session.hostDisplayName = "Mutated";
          } else {
            expect(checkpointView).toEqual({ type: "absent" });
          }

          await transferB.save(sessionFor(id, { hostDisplayName: "Failed" }));
          idb.set.mockRejectedValueOnce(new Error("transient write failure"));
          await expect(transferB.promote(() => {})).rejects.toThrow("transient write failure");
          expect(() => transferB.commit()).toThrow("unpromoted writes");
          expect(mockStore.get(key)).toEqual(hasPredecessor ? { ...initialSnapshot, generation: 1 } : undefined);

          await transferB.save(sessionFor(id, { hostDisplayName: "Candidate" }));
          const rollingBack = transferB.rollback();
          await expect(transferB.clear()).rejects.toThrow("Stale");
          await saveDraftHostSession(independentId, sessionFor(independentId));
          expect(mockStore.get(`phase-draft-host:${independentId}`)).toBeDefined();

          const restored = await rollingBack;

          if (hasPredecessor) {
            // The record is byte-identical to the checkpoint, generation included.
            expect(mockStore.get(key)).toEqual({ ...initialSnapshot, generation: 1 });
            expect(restored).not.toBeNull();
            expect(restored).not.toBe(ownerA);
            await expect(saveOwnedDraftHostSession(ownerA!, sessionFor(id))).rejects.toThrow("Stale");
            await saveOwnedDraftHostSession(restored!, sessionFor(id, { hostDisplayName: "RestoredOwner" }));
            expect(mockStore.get(key)).toMatchObject({
              hostDisplayName: "RestoredOwner",
              generation: 2,
            });
            expect(releaseDraftHostSession(restored!)).toBe(true);
          } else {
            expect(mockStore.get(key)).toBeUndefined();
            expect(restored).toBeNull();
          }
        } finally {
          warn.mockRestore();
        }
      },
    );

    it("leaves the lane usable and lets queued callers proceed when a promotion fails", async () => {
      const id = "promotion-failure";
      const key = `phase-draft-host:${id}`;
      const transfer = await prepareDraftHostSessionTransfer(reserveDraftHostSession(id), null);
      await transfer.save(sessionFor(id, { hostDisplayName: "Candidate" }));

      const laterReservation = reserveDraftHostSession(id);
      const queuedTransfer = prepareDraftHostSessionTransfer(laterReservation, null);

      const promotionError = new Error("promotion write failed");
      idb.set.mockRejectedValueOnce(promotionError);
      await expect(transfer.promote(() => {})).rejects.toBe(promotionError);
      expect(() => transfer.commit()).toThrow("unpromoted writes");
      expect(mockStore.get(key)).toBeUndefined();

      await expect(transfer.rollback()).resolves.toBeNull();
      const later = await queuedTransfer;
      expect(later.checkpoint()).toEqual({ type: "absent" });
      await later.rollback();
    });

    it("never lets a rollback overtake a promotion that is already committing", async () => {
      const id = "promotion-held";
      const key = `phase-draft-host:${id}`;
      const transfer = await prepareDraftHostSessionTransfer(reserveDraftHostSession(id), null);
      await transfer.save(sessionFor(id, { hostDisplayName: "Candidate" }));

      const writeEntered = deferred();
      const releaseWrite = deferred();
      idb.set.mockImplementationOnce(async (k, v) => {
        writeEntered.resolve();
        await releaseWrite.promise;
        mockStore.set(k, v);
      });
      const promoting = transfer.promote(() => {});
      await writeEntered.promise;

      await expect(transfer.rollback()).rejects.toThrow("promoting");
      await expect(transfer.save(sessionFor(id))).rejects.toThrow("promoting");
      await expect(transfer.clear()).rejects.toThrow("promoting");
      releaseWrite.resolve();
      await promoting;
      expect(mockStore.get(key)).toMatchObject({ hostDisplayName: "Candidate", generation: 1 });
      const owner = transfer.commit();
      expect(releaseDraftHostSession(owner)).toBe(true);
    });

    it("latches rollback.block(error) so later block calls keep the first error and commit rethrows it", async () => {
      const id = "rollback-latch-block";
      const resA = reserveDraftHostSession(id);
      const ownerA = (await prepareDraftHostSessionTransfer(resA, null)).commit();
      const resB = reserveDraftHostSession(id);
      const transferB = await prepareDraftHostSessionTransfer(resB, ownerA);
      const rollback = await transferB.prepareRollback();

      const firstError = new Error("engine resume failed");
      const secondError = new Error("later noise");
      rollback.block(firstError);
      rollback.block(secondError);

      expect(() => rollback.commit()).toThrow(firstError);

      const resC = reserveDraftHostSession(id);
      await expect(prepareDraftHostSessionTransfer(resC, ownerA)).rejects.toThrow("Blocked");
      expect(releaseDraftHostSession(resC)).toBe(true);
    });

    it("latches rollback.commit() so repeat commit returns the same owner and later block is a no-op", async () => {
      const id = "rollback-latch-commit";
      const key = `phase-draft-host:${id}`;
      const resA = reserveDraftHostSession(id);
      const ownerA = (await prepareDraftHostSessionTransfer(resA, null)).commit();
      const resB = reserveDraftHostSession(id);
      const transferB = await prepareDraftHostSessionTransfer(resB, ownerA);
      const rollback = await transferB.prepareRollback();

      const firstCommit = rollback.commit();
      const secondCommit = rollback.commit();
      expect(firstCommit).not.toBeNull();
      expect(secondCommit).toBe(firstCommit);

      rollback.block(new Error("late block"));

      await saveOwnedDraftHostSession(firstCommit!, sessionFor(id, { hostDisplayName: "StillWritable" }));
      expect(mockStore.get(key)).toMatchObject({ hostDisplayName: "StillWritable" });
      expect(releaseDraftHostSession(firstCommit!)).toBe(true);
    });

    describe("the committed generation", () => {
      const keyOf = (id: string) => `phase-draft-host:${id}`;
      const storedRecord = (id: string) => mockStore.get(keyOf(id)) as PersistedDraftHostSession | undefined;

      async function installOwner(id: string) {
        return (await prepareDraftHostSessionTransfer(reserveDraftHostSession(id), null)).commit();
      }

      it("stamps the first write over a legacy record without a generation and changes nothing else", async () => {
        const id = "generation-legacy";
        const legacy = sessionFor(id, { hostDisplayName: "Legacy" });
        mockStore.set(keyOf(id), structuredClone(legacy));
        const transfer = await prepareDraftHostSessionTransfer(reserveDraftHostSession(id), null);
        const snapshot = sessionFor(id, { hostDisplayName: "Written" });
        await transfer.save(snapshot);
        // Nothing reaches the legacy record before the promotion.
        expect(storedRecord(id)).toEqual(legacy);
        await transfer.promote(() => {});
        const { generation, ...content } = storedRecord(id)!;
        expect(generation).toBe(1);
        expect(content).toEqual(snapshot);
        expect(snapshot).not.toHaveProperty("generation");
        const owner = transfer.commit();
        await saveOwnedDraftHostSession(owner, sessionFor(id, { hostDisplayName: "Next" }));
        expect(storedRecord(id)).toMatchObject({ hostDisplayName: "Next", generation: 2 });
      });

      it("treats a stored null as an absent record", async () => {
        const id = "generation-null";
        mockStore.set(keyOf(id), null);
        idb.get.mockImplementation((k) => Promise.resolve(mockStore.has(k) ? mockStore.get(k) : undefined));
        const transfer = await prepareDraftHostSessionTransfer(reserveDraftHostSession(id), null);
        expect(transfer.checkpoint()).toEqual({ type: "absent" });
        await transfer.save(sessionFor(id));
        await transfer.promote(() => {});
        expect(storedRecord(id)).toMatchObject({ persistenceId: id, generation: 1 });
      });

      it.each([["x"], [0], [1.5], [-1]] as const)(
        "classifies a record whose generation is %j as invalid and never writes over it",
        async (malformed) => {
          const id = `generation-malformed-${String(malformed)}`;
          const bad = { ...sessionFor(id, { hostDisplayName: "Malformed" }), generation: malformed };
          mockStore.set(keyOf(id), structuredClone(bad));
          expect(await loadDraftHostSession(id)).toEqual({ type: "invalid" });

          const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
          try {
            await expect(saveDraftHostSession(id, sessionFor(id))).rejects.toBeInstanceOf(DraftHostRecordConflictError);
            const transfer = await prepareDraftHostSessionTransfer(reserveDraftHostSession(id), null);
            await transfer.save(sessionFor(id));
            await expect(transfer.promote(() => {})).rejects.toBeInstanceOf(DraftHostRecordConflictError);
            await transfer.rollback();
          } finally {
            warn.mockRestore();
          }
          expect(mockStore.get(keyOf(id))).toEqual(bad);
        },
      );

      it("runs the point of no return exactly when a staged delete or an empty promotion will land", async () => {
        const absentId = "generation-clear-over-absent";
        const absent = await prepareDraftHostSessionTransfer(reserveDraftHostSession(absentId), null);
        await absent.clear();
        const absentLanded = vi.fn();
        await absent.promote(absentLanded);
        expect(absentLanded).toHaveBeenCalledTimes(1);
        expect(storedRecord(absentId)).toBeUndefined();
        expect(releaseDraftHostSession(absent.commit())).toBe(true);

        const racedId = "generation-clear-raced";
        const raced = await prepareDraftHostSessionTransfer(reserveDraftHostSession(racedId), null);
        mockStore.set(keyOf(racedId), { ...sessionFor(racedId, { hostDisplayName: "Newer" }), generation: 4 });
        await raced.clear();
        const racedLanded = vi.fn();
        await expect(raced.promote(racedLanded)).rejects.toBeInstanceOf(DraftHostRecordConflictError);
        expect(racedLanded).not.toHaveBeenCalled();
        expect(storedRecord(racedId)).toMatchObject({ hostDisplayName: "Newer", generation: 4 });
        await raced.rollback();

        const emptyId = "generation-nothing-staged";
        const empty = await prepareDraftHostSessionTransfer(reserveDraftHostSession(emptyId), null);
        const emptyLanded = vi.fn();
        await empty.promote(emptyLanded);
        expect(emptyLanded).toHaveBeenCalledTimes(1);
        expect(releaseDraftHostSession(empty.commit())).toBe(true);
      });

      it("admits a record carrying an unknown top-level key and leaves its bytes alone", async () => {
        const id = "generation-unknown-key";
        const record = { ...sessionFor(id), generation: 3, futureStamp: 9 };
        mockStore.set(keyOf(id), structuredClone(record));
        const result = await loadDraftHostSession(id);
        expect(result.type).toBe("admitted");
        expect(mockStore.get(keyOf(id))).toEqual(record);
      });

      it("keeps a newer record from a stale terminal clear and treats a clear of an absent record as a no-op", async () => {
        const id = "generation-clear";
        const owner = await installOwner(id);
        await saveOwnedDraftHostSession(owner, sessionFor(id, { hostDisplayName: "Mine" }));
        const newer = { ...sessionFor(id, { hostDisplayName: "Other context" }), generation: 9 };
        mockStore.set(keyOf(id), structuredClone(newer));

        await expect(clearOwnedDraftHostSession(owner)).rejects.toBeInstanceOf(DraftHostRecordConflictError);
        expect(mockStore.get(keyOf(id))).toEqual(newer);
        await expect(saveOwnedDraftHostSession(owner, sessionFor(id))).rejects.toThrow("Blocked");

        const absentId = "generation-clear-absent";
        const absentOwner = await installOwner(absentId);
        await expect(clearOwnedDraftHostSession(absentOwner)).resolves.toBeUndefined();
        await expect(clearDraftHostSession(absentId)).resolves.toBeUndefined();
        expect(storedRecord(absentId)).toBeUndefined();
      });

      it("carries the stored generation forward through a standalone save", async () => {
        const id = "generation-standalone";
        await saveDraftHostSession(id, sessionFor(id, { hostDisplayName: "First" }));
        expect(storedRecord(id)).not.toHaveProperty("generation");

        const owner = await installOwner(id);
        await saveOwnedDraftHostSession(owner, sessionFor(id, { hostDisplayName: "Owned" }));
        await saveOwnedDraftHostSession(owner, sessionFor(id, { hostDisplayName: "Owned again" }));
        expect(storedRecord(id)).toMatchObject({ hostDisplayName: "Owned again", generation: 2 });

        await saveDraftHostSession(id, sessionFor(id, { hostDisplayName: "Standalone" }));
        expect(storedRecord(id)).toMatchObject({ hostDisplayName: "Standalone", generation: 2 });
        await saveOwnedDraftHostSession(owner, sessionFor(id, { hostDisplayName: "Owned last" }));
        expect(storedRecord(id)).toMatchObject({ hostDisplayName: "Owned last", generation: 3 });
      });

      it("assigns the generation in storage whatever the caller's snapshot carries", async () => {
        const ownedId = "generation-caller-owned";
        const owner = await installOwner(ownedId);
        const claimed = sessionFor(ownedId, { generation: 999 });
        await saveOwnedDraftHostSession(owner, claimed);
        expect(storedRecord(ownedId)?.generation).toBe(1);
        expect(claimed.generation).toBe(999);

        const standaloneId = "generation-caller-standalone";
        const claimedStandalone = sessionFor(standaloneId, { generation: 999 });
        await saveDraftHostSession(standaloneId, claimedStandalone);
        expect(storedRecord(standaloneId)).not.toHaveProperty("generation");
        expect(claimedStandalone.generation).toBe(999);
        await saveDraftHostSession(ownedId, sessionFor(ownedId, { generation: 999 }));
        expect(storedRecord(ownedId)?.generation).toBe(1);
      });
    });

  });

  describe("validateWorkspaceState", () => {
    it("accepts exact state and preserves nonblank whitespace", () => {
      const raw = {
        schemaVersion: 1,
        placements: {
          " card-1 ": { zone: "sideboard", row: 1, column: 19, order: Number.MAX_SAFE_INTEGER },
        },
        virtualBasics: [{ instanceId: " basic-1 ", name: " Island " }],
      };

      const result = validateWorkspaceState(raw);

      expect("error" in result).toBe(false);
      if (!("error" in result)) {
        expect(result.placements[" card-1 "].order).toBe(Number.MAX_SAFE_INTEGER);
        expect(result.virtualBasics[0]).toEqual({ instanceId: " basic-1 ", name: " Island " });
      }
    });

    it("accepts a virtual instance that also has a placement", () => {
      const raw = validWorkspace();
      raw.placements["basic-1"] = { zone: "deck", row: 0, column: 0, order: 1 };

      expect("error" in validateWorkspaceState(raw)).toBe(false);
    });

    it("accepts more placements than the virtual-instance limit", () => {
      const placements = Object.fromEntries(
        Array.from({ length: MAX_MATERIALIZED_VIRTUAL_BASICS + 1 }, (_, index) => [
          `card-${index}`,
          { zone: "deck", row: 0, column: 0, order: index },
        ]),
      );

      expect("error" in validateWorkspaceState({
        schemaVersion: 1,
        placements,
        virtualBasics: [],
      })).toBe(false);
    });

    it("rejects a placement overflow before inspecting any placement values", () => {
      const placements: Record<string, unknown> = {
        first: { zone: "deck", row: 0, column: 0, order: 0 },
        second: { zone: "deck", row: 0, column: 0, order: 1 },
      };
      Object.defineProperty(placements, "overflow", {
        enumerable: true,
        get: () => {
          throw new Error("placement value was read");
        },
      });

      expect(validateWorkspaceState({
        schemaVersion: 1,
        placements,
        virtualBasics: [],
      }, { maxPlacementCount: 2 })).toEqual({ error: "placements cannot exceed 2 entries" });
    });

    it("accepts the virtual-instance limit and rejects one more", () => {
      const virtualBasics = Array.from(
        { length: MAX_MATERIALIZED_VIRTUAL_BASICS },
        (_, index) => ({ instanceId: `basic-${index}`, name: "Island" }),
      );

      expect("error" in validateWorkspaceState({
        schemaVersion: 1,
        placements: {},
        virtualBasics,
      })).toBe(false);
      expect(validateWorkspaceState({
        schemaVersion: 1,
        placements: {},
        virtualBasics: [...virtualBasics, { instanceId: "too-many", name: "Island" }],
      })).toHaveProperty("error");
    });

    it.each([
      ["wrong schema", { ...validWorkspace(), schemaVersion: 2 }],
      ["extra workspace field", { ...validWorkspace(), extra: true }],
      ["array placements", { ...validWorkspace(), placements: [] }],
      ["blank placement key", { ...validWorkspace(), placements: { " ": { zone: "deck", row: 0, column: 0, order: 0 } } }],
      ["extra placement field", { ...validWorkspace(), placements: { card: { zone: "deck", row: 0, column: 0, order: 0, extra: true } } }],
      ["invalid zone", { ...validWorkspace(), placements: { card: { zone: "hand", row: 0, column: 0, order: 0 } } }],
      ["invalid row", { ...validWorkspace(), placements: { card: { zone: "deck", row: 2, column: 0, order: 0 } } }],
      ["invalid column", { ...validWorkspace(), placements: { card: { zone: "deck", row: 0, column: 20, order: 0 } } }],
      ["unsafe order", { ...validWorkspace(), placements: { card: { zone: "deck", row: 0, column: 0, order: Number.MAX_SAFE_INTEGER + 1 } } }],
      ["blank virtual ID", { ...validWorkspace(), virtualBasics: [{ instanceId: "\t", name: "Island" }] }],
      ["blank virtual name", { ...validWorkspace(), virtualBasics: [{ instanceId: "basic", name: "\n" }] }],
      ["duplicate virtual ID", { ...validWorkspace(), virtualBasics: [{ instanceId: "basic", name: "Island" }, { instanceId: "basic", name: "Plains" }] }],
      ["extra virtual field", { ...validWorkspace(), virtualBasics: [{ instanceId: "basic", name: "Island", extra: true }] }],
    ])("rejects malformed state: %s", (_label, raw) => {
      expect(validateWorkspaceState(raw)).toHaveProperty("error");
    });

    it("rejects custom prototypes, symbols, and non-enumerable extras", () => {
      const custom = Object.create({ custom: true });
      Object.assign(custom, validWorkspace());
      expect(validateWorkspaceState(custom)).toHaveProperty("error");

      const symbolState = validWorkspace() as unknown as Record<PropertyKey, unknown>;
      symbolState[Symbol("extra")] = true;
      expect(validateWorkspaceState(symbolState)).toHaveProperty("error");

      const hiddenState = validWorkspace();
      Object.defineProperty(hiddenState, "hidden", { value: true });
      expect(validateWorkspaceState(hiddenState)).toHaveProperty("error");
    });

    it("does not mutate the supplied state", () => {
      const raw = validWorkspace();
      const before = structuredClone(raw);

      validateWorkspaceState(raw);

      expect(raw).toEqual(before);
    });
  });

  it("persists a held intergame command until its receipt", async () => {
    const payload = { type: "ChoosePlayDraw" as const, playFirst: true };
    const command = {
      commandId: "command-1",
      matchId: "traditional-1",
      gameNumber: 2,
      seat: 1,
      payload,
      launchPayload: { matchId: "traditional-1", seat: 1 },
      launchDigest: draftIntergameDigest({ matchId: "traditional-1", seat: 1 }),
      payloadDigest: draftIntergameDigest(payload),
      status: "Pending" as const,
    };
    await saveDraftIntergameCommands(command.matchId, [command]);
    await expect(loadDraftIntergameCommands(command.matchId)).resolves.toEqual([command]);
  });

  it("does not replay a legacy settlement across a renewed match binding", async () => {
    const binding = {
      podId: "draft-1", matchId: "match-1", round: 1, sessionKey: "session-1",
      lease: "lease-1", nonce: "nonce-1", revision: 0, matchAuthoritySeat: 0,
    };
    await saveDraftSettlementOutbox({ binding, receiptId: "receipt-1", winnerSeat: 1 });

    await expect(loadDraftSettlementOutbox({ ...binding, revision: 1, lease: "lease-2" })).resolves.toBeNull();
    await expect(loadDraftSettlementOutbox(binding)).resolves.toMatchObject({ receiptId: "receipt-1" });
  });

  describe("multiplayer draftSettings persistence and status-only classification", () => {
    function makeSettingsHostSession(
      id: string,
      overrides: Partial<PersistedDraftHostSession> = {},
    ): PersistedDraftHostSession {
      return {
        persistenceId: id,
        roomCode: "ABCDE",
        kind: "Premier",
        podSize: 4,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        seatTokens: { 0: "host-token" },
        seatNames: { 0: "Host" },
        kickedTokens: [],
        draftStarted: true,
        draftCode: "draft-settings",
        draftSessionJson: '{"status":"Drafting"}',
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        ...overrides,
      };
    }

    it("round-trips valid draftSettings and keeps FIFO snapshot classification status-only", async () => {
      const validCases: Array<PersistedDraftHostSession["draftSettings"]> = [
        undefined,
        {},
        { review_seconds: 0 },
        { selection_policy: { burns_per_pick: 0, discard_threshold: 0 }, review_seconds: 0 },
        { selection_policy: { burns_per_pick: 2, discard_threshold: 3 }, review_seconds: 86_400 },
      ];

      for (const [index, draftSettings] of validCases.entries()) {
        const id = `valid-settings-${index}`;
        const session = makeSettingsHostSession(
          id,
          draftSettings === undefined ? {} : { draftSettings },
        );
        await saveDraftHostSession(id, session);
        const loaded = await loadDraftHostSession(id);
        expect(loaded).toEqual({
          type: "admitted",
          session: { ...session, perSeatWorkspaceSnapshots: {} },
        });
      }

      // Storage reads draftSessionJson only for its own-property status, so a FIFO snapshot still admits here.
      const fifoSave = savedSession("fifo_drafting");
      const fifoRecord = makeSettingsHostSession("fifo-status-only", {
        draftSessionJson: fifoSave.text,
        draftSettings: { selection_policy: { burns_per_pick: 1, discard_threshold: 0 }, review_seconds: 30 },
      });
      await saveDraftHostSession("fifo-status-only", fifoRecord);
      await expect(loadDraftHostSession("fifo-status-only")).resolves.toEqual({
        type: "admitted",
        session: { ...fifoRecord, perSeatWorkspaceSnapshots: {} },
      });
    });

    it("rejects malformed draftSettings without overwriting stored bytes", async () => {
      const customProto = Object.create({ review_seconds: 0 });
      const symbolSettings: Record<PropertyKey, unknown> = { review_seconds: 0 };
      symbolSettings[Symbol("extra")] = true;
      const hiddenSettings: Record<string, unknown> = { review_seconds: 0 };
      Object.defineProperty(hiddenSettings, "hidden", { value: 1, enumerable: false });

      const malformedCases: Array<[string, unknown]> = [
        ["null", null],
        ["array", []],
        ["number", 1],
        ["unknown top-level key", { runtime: "quick" }],
        ["negative review_seconds", { review_seconds: -1 }],
        ["fractional review_seconds", { review_seconds: 0.5 }],
        ["overflow review_seconds", { review_seconds: 86_401 }],
        ["empty selection_policy", { selection_policy: {} }],
        ["array selection_policy", { selection_policy: [0, 0] }],
        ["missing discard_threshold", { selection_policy: { burns_per_pick: 0 } }],
        ["burns_per_pick overflow", { selection_policy: { burns_per_pick: 256, discard_threshold: 0 } }],
        ["extra selection_policy key", { selection_policy: { burns_per_pick: 0, discard_threshold: 0, extra: true } }],
        ["custom prototype", customProto],
        ["symbol key", symbolSettings],
        ["non-enumerable key", hiddenSettings],
      ];

      for (const [index, badSettings] of malformedCases.entries()) {
        const id = `bad-settings-${index}`;
        const key = `phase-draft-host:${id}`;
        const record = { ...makeSettingsHostSession(id), draftSettings: badSettings[1] };
        mockStore.set(key, record);

        expect(await loadDraftHostSession(id)).toEqual({ type: "invalid" });
        expect(mockStore.get(key)).toBe(record);
      }
    });

    it("rejects Object.prototype status keys in persistedDraftHostSessionState", () => {
      expect(
        persistedDraftHostSessionState(
          makeSettingsHostSession("proto-toString", { draftSessionJson: '{"status":"toString"}' }),
        ),
      ).toBe("invalid");
      expect(
        persistedDraftHostSessionState(
          makeSettingsHostSession("proto-constructor", { draftSessionJson: '{"status":"constructor"}' }),
        ),
      ).toBe("invalid");
      expect(
        persistedDraftHostSessionState(
          makeSettingsHostSession("live-drafting", { draftSessionJson: '{"status":"Drafting"}' }),
        ),
      ).toBe("live");
      expect(
        persistedDraftHostSessionState(
          makeSettingsHostSession("live-review", { draftSessionJson: '{"status":"Review"}' }),
        ),
      ).toBe("live");
      expect(
        persistedDraftHostSessionState(
          makeSettingsHostSession("terminal-complete", { draftSessionJson: '{"status":"Complete"}' }),
        ),
      ).toBe("terminal");
    });

    it("isolates draftSettings clones during held writes and refuses stale owner overwrites", async () => {
      const id = "settings-isolation";
      const key = `phase-draft-host:${id}`;
      let releaseSet!: () => void;
      const setStarted = new Promise<void>((resolveStarted) => {
        idb.set.mockImplementationOnce((storeKey, value) => {
          resolveStarted();
          return new Promise<void>((resolveSet) => {
            releaseSet = () => {
              mockStore.set(storeKey, value);
              resolveSet();
            };
          });
        });
      });

      const mutableSettings = {
        selection_policy: { burns_per_pick: 0, discard_threshold: 0 },
        review_seconds: 0,
      };
      const snapshot = makeSettingsHostSession(id, { draftSettings: mutableSettings });
      const resA = reserveDraftHostSession(id);
      const ownerA = (await prepareDraftHostSessionTransfer(resA, null)).commit();

      const pendingSave = saveOwnedDraftHostSession(ownerA, snapshot);
      await setStarted;
      mutableSettings.selection_policy.burns_per_pick = 7;
      mutableSettings.review_seconds = 9;
      releaseSet();
      await pendingSave;

      expect((mockStore.get(key) as PersistedDraftHostSession).draftSettings).toEqual({
        selection_policy: { burns_per_pick: 0, discard_threshold: 0 },
        review_seconds: 0,
      });

      // Successor transfer commits new settings; stale ownerA cannot overwrite them.
      const resB = reserveDraftHostSession(id);
      const ownerB = (await prepareDraftHostSessionTransfer(resB, ownerA)).commit();
      await saveOwnedDraftHostSession(
        ownerB,
        makeSettingsHostSession(id, {
          draftSettings: { selection_policy: { burns_per_pick: 1, discard_threshold: 2 }, review_seconds: 45 },
        }),
      );
      await expect(
        saveOwnedDraftHostSession(
          ownerA,
          makeSettingsHostSession(id, {
            draftSettings: { selection_policy: { burns_per_pick: 9, discard_threshold: 9 }, review_seconds: 99 },
          }),
        ),
      ).rejects.toThrow();

      expect((mockStore.get(key) as PersistedDraftHostSession).draftSettings).toEqual({
        selection_policy: { burns_per_pick: 1, discard_threshold: 2 },
        review_seconds: 45,
      });
    });
  });
});

describe("the stored host locator's change announcement", () => {
  const meta = {
    id: "pod-A",
    roomCode: "AAAAA",
    kind: "Premier",
    podSize: 8,
    hostDisplayName: "Host",
    tournamentFormat: "Swiss",
    podPolicy: "Competitive",
    phase: "lobby",
    pickCount: 0,
    updatedAt: Date.now(),
  } as const;

  beforeEach(() => {
    localStorage.clear();
    mockStore.clear();
    idb.get.mockReset();
    idb.get.mockImplementation((key) => Promise.resolve(mockStore.get(key) ?? undefined));
  });

  it("tells this tab's listener of each locator write and each locator step, until it unsubscribes", async () => {
    const heard = vi.fn();
    const unsubscribe = onActiveDraftPodChange(heard);

    saveActiveDraftPod(meta);
    expect(heard).toHaveBeenCalledTimes(1);
    const stored = inspectActiveDraftPod();
    if (stored.type !== "present") throw new Error("No locator stored");
    await expect(clearActiveDraftPodIfUnresumable(stored.capture, async () => ({ type: "absent" })))
      .resolves.toEqual({ type: "cleared" });
    expect(heard).toHaveBeenCalledTimes(2);
    saveActiveDraftPod(meta);
    clearActiveDraftPod();
    expect(heard).toHaveBeenCalledTimes(4);
    unsubscribe();
    saveActiveDraftPod(meta);

    expect(heard).toHaveBeenCalledTimes(4);
  });

  it("tells a listener of another tab's writes to the locator and to its resource's generation, and of a cleared storage, and of no other key", () => {
    const heard = vi.fn();
    const unsubscribe = onActiveDraftPodChange(heard);
    const another = (key: string | null) => window.dispatchEvent(new StorageEvent("storage", { key, storageArea: localStorage }));

    another(ACTIVE_DRAFT_POD_KEY);
    another("phase-active-draft-pod-generation");
    another(null);
    another("phase-active-draft-guest");
    expect(heard).toHaveBeenCalledTimes(3);
    unsubscribe();
    another(ACTIVE_DRAFT_POD_KEY);

    expect(heard).toHaveBeenCalledTimes(3);
  });
});

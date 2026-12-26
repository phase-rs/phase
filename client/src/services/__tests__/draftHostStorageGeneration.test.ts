import "fake-indexeddb/auto";
import { get, set } from "idb-keyval";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { ACTIVE_DRAFT_POD_KEY } from "../../constants/storage";
import { installFifoWebLocks, uninstallWebLocks } from "../../test/helpers/webLocks";
import type { PersistedDraftHostSession } from "../draftPersistence";

type PersistenceModule = typeof import("../draftPersistence");

/**
 * Two browser contexts sharing one IndexedDB: each has its own module graph of
 * the persistence authority (its own in-process lanes and owners) over real
 * `idb-keyval` on `fake-indexeddb`, so only the stored record and its committed
 * generation can tell one context what another wrote.
 */
async function newContext(): Promise<PersistenceModule> {
  vi.resetModules();
  return vi.importActual<PersistenceModule>("../draftPersistence");
}

function sessionFor(id: string, draftCode: string): PersistedDraftHostSession {
  return {
    persistenceId: id,
    roomCode: "ABCDE",
    kind: "Premier",
    podSize: 8,
    hostDisplayName: "Alice",
    tournamentFormat: "Swiss",
    podPolicy: "Competitive",
    seatTokens: { 0: "host-token" },
    seatNames: { 0: "Alice" },
    kickedTokens: [],
    draftStarted: true,
    draftCode,
    draftSessionJson: '{"status":"Drafting"}',
    poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
  };
}

/** What a promise did, so a test can read the stored record before judging the outcome. */
async function outcomeOf(promise: Promise<unknown>): Promise<unknown> {
  return promise.then(() => "resolved", (error: unknown) => error);
}

interface StoredHostRecord {
  draftCode: string;
  generation?: number;
}

describe("host record committed generation across contexts", () => {
  let contexts: { a: PersistenceModule; b: PersistenceModule };
  let counter = 0;

  beforeEach(async () => {
    const a = await newContext();
    const b = await newContext();
    // Reach: two distinct graphs, each with its own storage lanes and store handle.
    expect(a.getDraftStore).not.toBe(b.getDraftStore);
    contexts = { a, b };
  });

  const nextId = () => `generation-pod-${++counter}`;
  const keyOf = (id: string) => `phase-draft-host:${id}`;

  async function stored(ctx: PersistenceModule, id: string): Promise<StoredHostRecord | undefined> {
    return get<StoredHostRecord>(keyOf(id), ctx.getDraftStore());
  }

  /** Installs `ctx` as the owner of a fresh record written at `draftCode`. */
  async function installOwner(ctx: PersistenceModule, id: string, draftCode: string) {
    const transfer = await ctx.prepareDraftHostSessionTransfer(ctx.reserveDraftHostSession(id), null);
    await transfer.save(sessionFor(id, draftCode));
    await transfer.promote(() => {});
    return transfer.commit();
  }

  /** `ctx` reclaims the pod without a predecessor and commits a newer record. */
  async function commitNewer(ctx: PersistenceModule, id: string, draftCode: string) {
    return installOwner(ctx, id, draftCode);
  }

  it("refuses an installed owner's save after another context committed a newer record, and blocks that owner", async () => {
    const { a, b } = contexts;
    const id = nextId();
    const ownerA = await installOwner(a, id, "A-first");

    const ownerB = await commitNewer(b, id, "newer-B");
    expect(await stored(b, id)).toMatchObject({ draftCode: "newer-B" });

    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    let lost: unknown;
    try {
      lost = await outcomeOf(a.saveOwnedDraftHostSession(ownerA, sessionFor(id, "A-stale")));
    } finally {
      warn.mockRestore();
    }
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 2 });
    expect(lost).toBeInstanceOf(a.DraftHostRecordConflictError);

    await expect(a.saveOwnedDraftHostSession(ownerA, sessionFor(id, "A-later"))).rejects.toThrow(
      "Blocked draft host storage authority",
    );
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 2 });

    await b.saveOwnedDraftHostSession(ownerB, sessionFor(id, "B-after"));
    expect(await stored(b, id)).toMatchObject({ draftCode: "B-after", generation: 3 });
  });

  it("a staged write never reaches the record and a rollback leaves it alone", async () => {
    const { a, b } = contexts;
    const id = nextId();
    a.releaseDraftHostSession(await installOwner(a, id, "checkpoint"));

    const transferA = await a.prepareDraftHostSessionTransfer(a.reserveDraftHostSession(id), null);
    await transferA.save(sessionFor(id, "provisional-A"));
    expect(await stored(a, id)).toMatchObject({ draftCode: "checkpoint", generation: 1 });

    const ownerB = await commitNewer(b, id, "newer-B");
    expect(await stored(b, id)).toMatchObject({ draftCode: "newer-B", generation: 2 });

    expect(await transferA.rollback()).toBeNull();
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 2 });

    await b.saveOwnedDraftHostSession(ownerB, sessionFor(id, "B-after"));
    expect(await stored(b, id)).toMatchObject({ draftCode: "B-after", generation: 3 });
  });

  it("a promotion that finds a newer record is refused", async () => {
    const { a, b } = contexts;
    const id = nextId();
    a.releaseDraftHostSession(await installOwner(a, id, "checkpoint"));

    const transferA = await a.prepareDraftHostSessionTransfer(a.reserveDraftHostSession(id), null);
    await commitNewer(b, id, "newer-B");

    await transferA.save(sessionFor(id, "provisional-A"));
    const lost = await outcomeOf(transferA.promote(() => {}));
    expect(lost).toBeInstanceOf(a.DraftHostRecordConflictError);
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 2 });
    expect(() => transferA.commit()).toThrow("unpromoted writes");

    await expect(transferA.rollback()).resolves.toBeNull();
    // The lane was not blocked: a later transfer prepares.
    const later = await a.prepareDraftHostSessionTransfer(a.reserveDraftHostSession(id), null);
    expect(later.checkpoint()).toMatchObject({ type: "admitted", session: { draftCode: "newer-B" } });
    await later.rollback();
  });

  it("refuses a same-key transfer whose checkpoint is newer than the predecessor it holds", async () => {
    const { a, b } = contexts;
    const id = nextId();
    const ownerA = await installOwner(a, id, "A-first");
    const ownerB = await commitNewer(b, id, "newer-B");
    expect(await stored(b, id)).toMatchObject({ draftCode: "newer-B" });

    const reservation = a.reserveDraftHostSession(id);
    const refused = await outcomeOf(a.prepareDraftHostSessionTransfer(reservation, ownerA));
    expect(refused).toBeInstanceOf(a.DraftHostRecordConflictError);
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 2 });
    await expect(a.saveOwnedDraftHostSession(ownerA, sessionFor(id, "A-stale"))).rejects.toThrow(
      "Blocked draft host storage authority",
    );
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 2 });

    await b.saveOwnedDraftHostSession(ownerB, sessionFor(id, "B-after"));
    expect(await stored(b, id)).toMatchObject({ draftCode: "B-after", generation: 3 });
  });

  it("does not recreate a pod another context cleared", async () => {
    const { a, b } = contexts;
    const id = nextId();
    const ownerA = await installOwner(a, id, "A-first");

    await b.clearDraftHostSession(id);
    expect(await stored(b, id)).toBeUndefined();

    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    let lost: unknown;
    try {
      lost = await outcomeOf(a.saveOwnedDraftHostSession(ownerA, sessionFor(id, "A-stale")));
    } finally {
      warn.mockRestore();
    }
    expect(await stored(a, id)).toBeUndefined();
    expect(lost).toBeInstanceOf(a.DraftHostRecordConflictError);
    await expect(a.saveOwnedDraftHostSession(ownerA, sessionFor(id, "A-later"))).rejects.toThrow(
      "Blocked draft host storage authority",
    );
    expect(await stored(a, id)).toBeUndefined();
  });

  it("keeps a stale restored owner from writing when a same-key rollback lost the race", async () => {
    const { a, b } = contexts;
    const id = nextId();
    const ownerA = await installOwner(a, id, "A-first");

    const transferA = await a.prepareDraftHostSessionTransfer(a.reserveDraftHostSession(id), ownerA);
    await transferA.save(sessionFor(id, "provisional-A"));
    expect(await stored(a, id)).toMatchObject({ draftCode: "A-first", generation: 1 });

    const ownerB = await commitNewer(b, id, "newer-B");
    expect(await stored(b, id)).toMatchObject({ draftCode: "newer-B", generation: 2 });

    const rollback = await transferA.prepareRollback();
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 2 });
    const restored = rollback.commit();
    expect(restored).not.toBeNull();
    expect(restored).not.toBe(ownerA);
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 2 });

    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    let lost: unknown;
    try {
      lost = await outcomeOf(a.saveOwnedDraftHostSession(restored!, sessionFor(id, "A-restored")));
    } finally {
      warn.mockRestore();
    }
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 2 });
    expect(lost).toBeInstanceOf(a.DraftHostRecordConflictError);
    await expect(a.saveOwnedDraftHostSession(restored!, sessionFor(id, "A-again"))).rejects.toThrow(
      "Blocked draft host storage authority",
    );
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 2 });

    await b.saveOwnedDraftHostSession(ownerB, sessionFor(id, "B-after"));
    expect(await stored(b, id)).toMatchObject({ draftCode: "B-after", generation: 3 });
  });

  it("stamps a promotion over a legacy record without a generation and rolls an unpromoted transfer back untouched", async () => {
    const { a } = contexts;
    const id = nextId();
    // A record stored without a generation is the oldest.
    await set(keyOf(id), sessionFor(id, "legacy"), a.getDraftStore());

    const untouched = await a.prepareDraftHostSessionTransfer(a.reserveDraftHostSession(id), null);
    await untouched.save(sessionFor(id, "never-promoted"));
    expect(await untouched.rollback()).toBeNull();
    const legacy = await stored(a, id);
    expect(legacy).toMatchObject({ draftCode: "legacy" });
    expect(legacy).not.toHaveProperty("generation");

    const transfer = await a.prepareDraftHostSessionTransfer(a.reserveDraftHostSession(id), null);
    await transfer.save(sessionFor(id, "first-stamped"));
    await transfer.promote(() => {});
    expect(await stored(a, id)).toMatchObject({ draftCode: "first-stamped", generation: 1 });
    const owner = transfer.commit();
    await a.saveOwnedDraftHostSession(owner, sessionFor(id, "second"));
    expect(await stored(a, id)).toMatchObject({ draftCode: "second", generation: 2 });
  });

  it("lets no other context read a provisional record while a transfer prepares", async () => {
    const { a, b } = contexts;
    const id = nextId();
    a.releaseDraftHostSession(await installOwner(a, id, "checkpoint"));

    const transferA = await a.prepareDraftHostSessionTransfer(a.reserveDraftHostSession(id), null);
    await transferA.save(sessionFor(id, "provisional-A"));
    const reloaded = await b.loadDraftHostSession(id);
    expect(reloaded).toMatchObject({ type: "admitted", session: { draftCode: "checkpoint" } });
    await transferA.rollback();
  });

  it("never lets a rollback write, so a failed restore cannot leave a provisional record", async () => {
    const { a } = contexts;
    const id = nextId();
    a.releaseDraftHostSession(await installOwner(a, id, "checkpoint"));
    const before = await stored(a, id);

    const transferA = await a.prepareDraftHostSessionTransfer(a.reserveDraftHostSession(id), null);
    await transferA.save(sessionFor(id, "provisional-A"));
    await expect(transferA.rollback()).resolves.toBeNull();
    expect(await stored(a, id)).toEqual(before);
    const reloaded = await a.loadDraftHostSession(id);
    expect(reloaded).toMatchObject({ type: "admitted", session: { draftCode: "checkpoint" } });
  });

  it("does not let a context adopt a rolled-back provisional record as its checkpoint", async () => {
    const { a, b } = contexts;
    const id = nextId();

    const transferA = await a.prepareDraftHostSessionTransfer(a.reserveDraftHostSession(id), null);
    await transferA.save(sessionFor(id, "provisional-A"));
    const transferB = await b.prepareDraftHostSessionTransfer(b.reserveDraftHostSession(id), null);
    expect(transferB.checkpoint()).toEqual({ type: "absent" });
    await transferA.rollback();
    await transferB.rollback();
    expect(await stored(a, id)).toBeUndefined();
  });

  it("refuses a context's promotion when a record appeared at the key after another context's rollback", async () => {
    const a = contexts.a;
    const b = contexts.b;
    const c = await newContext();
    const id = nextId();

    const transferA = await a.prepareDraftHostSessionTransfer(a.reserveDraftHostSession(id), null);
    await transferA.save(sessionFor(id, "provisional-A"));
    await transferA.rollback();

    const transferB = await b.prepareDraftHostSessionTransfer(b.reserveDraftHostSession(id), null);
    await installOwner(c, id, "C-commit");
    expect(await stored(c, id)).toMatchObject({ draftCode: "C-commit", generation: 1 });

    await transferB.save(sessionFor(id, "B-write"));
    const lost = await outcomeOf(transferB.promote(() => {}));
    expect(lost).toBeInstanceOf(b.DraftHostRecordConflictError);
    expect(await stored(b, id)).toMatchObject({ draftCode: "C-commit", generation: 1 });
    await transferB.rollback();
  });

  it("refuses staging and rollback once a promotion is committing or landed", async () => {
    const { a } = contexts;
    const id = nextId();
    const transfer = await a.prepareDraftHostSessionTransfer(a.reserveDraftHostSession(id), null);
    await transfer.save(sessionFor(id, "first"));

    let whileCommitting: Array<Promise<unknown>> = [];
    await transfer.promote(() => {
      whileCommitting = [
        outcomeOf(transfer.save(sessionFor(id, "late"))),
        outcomeOf(transfer.clear()),
        outcomeOf(transfer.prepareRollback()),
      ];
    });
    const outcomes = await Promise.all(whileCommitting);
    expect(outcomes).toHaveLength(3);
    for (const outcome of outcomes) {
      expect(outcome).toBeInstanceOf(Error);
      expect((outcome as Error).message).toContain("promoting");
    }
    await expect(transfer.save(sessionFor(id, "after-landed"))).rejects.toThrow("promoting");
    await expect(transfer.clear()).rejects.toThrow("promoting");
    await expect(transfer.prepareRollback()).rejects.toThrow("promoting");
    expect(() => transfer.commit()).not.toThrow();
    expect(await stored(a, id)).toMatchObject({ draftCode: "first", generation: 1 });
  });

  it("a failed promotion leaves the lane usable and queued callers proceed", async () => {
    const { a } = contexts;
    const id = nextId();
    const transfer = await a.prepareDraftHostSessionTransfer(a.reserveDraftHostSession(id), null);
    await transfer.save(sessionFor(id, "first"));
    const failed = await outcomeOf(transfer.promote(() => {
      throw new Error("declined");
    }));
    expect(failed).toBeInstanceOf(Error);
    expect(await stored(a, id)).toBeUndefined();
    expect(() => transfer.commit()).toThrow("unpromoted writes");
    await expect(transfer.rollback()).resolves.toBeNull();
    const later = await a.prepareDraftHostSessionTransfer(a.reserveDraftHostSession(id), null);
    await later.save(sessionFor(id, "second"));
    await later.promote(() => {});
    later.commit();
    expect(await stored(a, id)).toMatchObject({ draftCode: "second", generation: 1 });
  });
});

describe("host locator across contexts", () => {
  let contexts: { a: PersistenceModule; b: PersistenceModule };

  beforeEach(async () => {
    // The generation counters live in storage that persists between tests; only the locator is reset.
    localStorage.removeItem(ACTIVE_DRAFT_POD_KEY);
    const a = await newContext();
    const b = await newContext();
    // Reach: two distinct graphs, each with its own storage handle.
    expect(a.getDraftStore).not.toBe(b.getDraftStore);
    contexts = { a, b };
  });

  const metaFor = (id: string) => ({
    id,
    roomCode: "ABCDE",
    kind: "Premier" as const,
    podSize: 8,
    hostDisplayName: "Alice",
    tournamentFormat: "Swiss" as const,
    podPolicy: "Competitive" as const,
    phase: "drafting" as const,
    pickCount: 1,
    updatedAt: 1_700_000_000_000,
  });

  /** Runs `onRead` at the first read of the locator key from now, which still returns what it read. */
  function atFirstLocatorRead(onRead: () => void): { fired: () => number; restore: () => void } {
    const getItem = localStorage.getItem.bind(localStorage);
    let fired = 0;
    const spy = vi.spyOn(localStorage, "getItem").mockImplementation((key: string) => {
      const seen = getItem(key);
      if (key === ACTIVE_DRAFT_POD_KEY && fired === 0) {
        fired += 1;
        onRead();
      }
      return seen;
    });
    return { fired: () => fired, restore: () => spy.mockRestore() };
  }

  it("publishes a locator when no other context interleaves", async () => {
    const { a } = contexts;
    installFifoWebLocks();
    try {
      const publication = a.prepareDraftHostLocator(null, metaFor("pod-a"));
      await a.publishDraftHostLocator(publication);
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(publication.next);
    } finally {
      uninstallWebLocks();
    }
  });

  it("lets exactly one of two publications over the same previous locator resolve", async () => {
    const { a, b } = contexts;
    installFifoWebLocks();
    const publicationA = a.prepareDraftHostLocator(null, metaFor("pod-a"));
    const publicationB = b.prepareDraftHostLocator(null, metaFor("pod-b"));
    const published: { b: Promise<unknown> | null } = { b: null };
    const trigger = atFirstLocatorRead(() => {
      published.b = outcomeOf((async () => b.publishDraftHostLocator(publicationB))());
    });
    try {
      const outcomeA = await outcomeOf((async () => a.publishDraftHostLocator(publicationA))());
      const outcomeB = await published.b;
      // Reach: the other context published at the first compare read of this one.
      expect(trigger.fired()).toBe(1);
      const outcomes = [outcomeA, outcomeB];
      expect(outcomes.filter((outcome) => outcome === "resolved")).toHaveLength(1);
      const lost = outcomes.find((outcome) => outcome !== "resolved");
      expect(lost).toBeInstanceOf(Error);
      expect((lost as Error).message).toBe("Draft host locator changed");
      const winner = outcomeA === "resolved" ? publicationA : publicationB;
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(winner.next);
    } finally {
      trigger.restore();
      uninstallWebLocks();
    }
  });

  it("removes a locator its own installation wrote and leaves one another wrote", async () => {
    const { a } = contexts;
    installFifoWebLocks();
    try {
      const own = a.prepareDraftHostLocator(null, metaFor("pod-own"));
      await a.publishDraftHostLocator(own);
      await a.restoreDraftHostLocator(own);
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBeNull();

      const foreign = JSON.stringify(metaFor("pod-foreign"));
      await a.publishDraftHostLocator(a.prepareDraftHostLocator(null, metaFor("pod-own-2")));
      localStorage.setItem(ACTIVE_DRAFT_POD_KEY, foreign);
      await a.restoreDraftHostLocator(own);
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(foreign);
    } finally {
      uninstallWebLocks();
    }
  });

  it("leaves a locator alone when a settle names another publication's token, even of the same pod", async () => {
    const { a, b } = contexts;
    installFifoWebLocks();
    try {
      const fresh = (id: string) => ({ ...metaFor(id), updatedAt: Date.now() });
      await a.saveDraftHostSession("pod-prior", sessionFor("pod-prior", "prior"));
      const prior = a.prepareDraftHostLocator(null, fresh("pod-prior"));
      await a.publishDraftHostLocator(prior);
      let first = a.prepareDraftHostLocator(prior.next, fresh("pod-x"), fresh("pod-prior"));
      await a.publishDraftHostLocator(first, (written) => { first = written; });
      let second = b.prepareDraftHostLocator(first.next, fresh("pod-x"), fresh("pod-prior"));
      await b.publishDraftHostLocator(second, (written) => { second = written; });

      await expect(a.settleDraftHostLocator(first)).resolves.toBeUndefined();

      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(second.next);
      // Reach: both publications carry a predecessor, under different tokens.
      expect(first.predecessorToken).toEqual(expect.any(String));
      expect(second.predecessorToken).toEqual(expect.any(String));
      expect(second.predecessorToken).not.toBe(first.predecessorToken);
    } finally {
      uninstallWebLocks();
    }
  });

  it("settles its own publication after a progress write, keeping every other field", async () => {
    const { b } = contexts;
    installFifoWebLocks();
    try {
      const fresh = (id: string) => ({ ...metaFor(id), updatedAt: Date.now() });
      const prior = b.prepareDraftHostLocator(null, fresh("pod-prior"));
      await b.publishDraftHostLocator(prior);
      let publication = b.prepareDraftHostLocator(prior.next, fresh("pod-x"), fresh("pod-prior"));
      await b.publishDraftHostLocator(publication, (written) => { publication = written; });
      const current = b.loadActiveDraftPod()!;
      b.saveActiveDraftPod({ ...current, updatedAt: current.updatedAt + 1 });
      const progressed = JSON.parse(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)!) as Record<string, unknown>;
      const captureBefore = b.inspectActiveDraftPod();

      await b.settleDraftHostLocator(publication);

      const settled = JSON.parse(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)!) as Record<string, unknown>;
      expect(settled).not.toHaveProperty("predecessor");
      const { predecessor: _carried, ...rest } = progressed;
      expect(settled).toEqual(rest);
      const captureAfter = b.inspectActiveDraftPod();
      expect(captureAfter.type).toBe("present");
      expect(captureBefore.type === "present" ? captureBefore.capture : null)
        .toEqual(captureAfter.type === "present" ? captureAfter.capture : undefined);
      // Reach: the progress write carried the publication's predecessor and token.
      expect(progressed).toHaveProperty("predecessor.token", publication.predecessorToken);
    } finally {
      uninstallWebLocks();
    }
  });

  it("never loses a resolved publication to a restore another context interleaves", async () => {
    const { a, b } = contexts;
    installFifoWebLocks();
    try {
      const publicationA = a.prepareDraftHostLocator(null, metaFor("pod-a"));
      await a.publishDraftHostLocator(publicationA);
      const publicationB = b.prepareDraftHostLocator(publicationA.next, metaFor("pod-b"));
      const published: { b: Promise<unknown> | null } = { b: null };
      const trigger = atFirstLocatorRead(() => {
        published.b = outcomeOf((async () => b.publishDraftHostLocator(publicationB))());
      });
      try {
        const restoredA = await outcomeOf((async () => a.restoreDraftHostLocator(publicationA))());
        const outcomeB = await published.b;
        // Reach: the other context published between this restore's compare and its write.
        expect(trigger.fired()).toBe(1);
        expect(restoredA).toBe("resolved");
        const stored = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
        if (outcomeB === "resolved") {
          expect(stored).toBe(publicationB.next);
        } else {
          expect(outcomeB).toBeInstanceOf(Error);
          expect((outcomeB as Error).message).toBe("Draft host locator changed");
          expect(stored).toBeNull();
        }
      } finally {
        trigger.restore();
      }
    } finally {
      uninstallWebLocks();
    }
  });

  /**
   * A context whose IndexedDB reads of `heldKey` are held once armed: never
   * answered, or answered only once the returned release is called.
   */
  async function contextHoldingReads(heldKey: string, answer: "never" | "on release") {
    const reads = { armed: false, held: 0 };
    let release!: () => void;
    const released = answer === "never" ? new Promise<never>(() => {}) : new Promise<void>((resolve) => { release = resolve; });
    vi.resetModules();
    vi.doMock("idb-keyval", async (importOriginal) => {
      const real = await importOriginal<typeof import("idb-keyval")>();
      const heldGet = async (...args: Parameters<typeof real.get>) => {
        if (reads.armed && args[0] === heldKey) {
          reads.held += 1;
          await released;
        }
        return real.get(...args);
      };
      return { ...real, get: heldGet as typeof real.get };
    });
    try {
      const context = await vi.importActual<PersistenceModule>("../draftPersistence");
      return { context, reads, release: () => release() };
    } finally {
      vi.doUnmock("idb-keyval");
    }
  }

  /** Publishes `pod-b` with `pod-a` as its recorded predecessor, as a start over `pod-a`'s locator. */
  async function publishStartOverCommitted(ctx: PersistenceModule) {
    const podA = { ...metaFor("pod-a"), updatedAt: Date.now() };
    const committed = ctx.prepareDraftHostLocator(null, podA);
    await ctx.publishDraftHostLocator(committed);
    let start = ctx.prepareDraftHostLocator(committed.next, { ...metaFor("pod-b"), updatedAt: Date.now() }, podA);
    await ctx.publishDraftHostLocator(start, (written) => { start = written; });
    return start;
  }

  it("refuses a recovery publication whose guarded read does not answer, and the next locator step in another context proceeds", async () => {
    const held = await contextHoldingReads("phase-draft-host:pod-b", "never");
    const p = held.context;
    vi.resetModules();
    const q = await vi.importActual<PersistenceModule>("../draftPersistence");
    const qTransactions = await vi.importActual<typeof import("../crossTabTransaction")>("../crossTabTransaction");
    installFifoWebLocks();
    try {
      const start = await publishStartOverCommitted(q);
      const stored = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
      held.reads.armed = true;
      let storedWhenSettled: string | null | undefined;
      const publishing = outcomeOf(p.publishDraftHostLocator(
        p.prepareDraftHostLocator(stored, metaFor("pod-a"), null, "recovery"),
      ).finally(() => { storedWhenSettled = localStorage.getItem(ACTIVE_DRAFT_POD_KEY); }));
      await vi.waitFor(() => expect(held.reads.held > 0 || storedWhenSettled !== undefined).toBe(true));
      qTransactions.setCrossTabTxnLockWaitForTests(3000);

      await expect(q.settleDraftHostLocator(start)).resolves.toBeUndefined();
      const refused = await publishing;
      expect(refused).toBeInstanceOf(Error);
      expect((refused as Error).message).toBe("Draft host locator read unanswered");
      expect(storedWhenSettled).toBe(stored);
      // Reach: the publication's guarded read of the stored locator's own record was held.
      expect(held.reads.held).toBe(1);
      expect(JSON.parse(stored!)).toHaveProperty("predecessor.pod.id", "pod-a");
    } finally {
      qTransactions.setCrossTabTxnLockWaitForTests(null);
      uninstallWebLocks();
    }
  }, 15_000);

  /**
   * A context whose next record promotion, once armed, is held before its
   * read-write transaction opens: the first read-write transaction after its
   * locator step writes the locator's generation waits for the returned release.
   */
  async function contextHoldingPromotion() {
    const promotion = { armed: false, held: 0, late: null as Promise<unknown> | null };
    let afterGeneration = false;
    let release!: () => void;
    const released = new Promise<void>((resolve) => { release = resolve; });
    vi.resetModules();
    vi.doMock("idb-keyval", async (importOriginal) => {
      const real = await importOriginal<typeof import("idb-keyval")>();
      const heldSet = async (...args: Parameters<typeof real.set>) => {
        await real.set(...args);
        if (promotion.armed && args[0] === "phase-active-draft-pod-generation") afterGeneration = true;
      };
      const heldCreateStore = (...args: Parameters<typeof real.createStore>) => {
        const store = real.createStore(...args);
        const held: typeof store = (mode, callback) => {
          if (!afterGeneration || mode !== "readwrite") return store(mode, callback);
          afterGeneration = false;
          promotion.armed = false;
          promotion.held += 1;
          const late = released.then(() => store(mode, callback));
          promotion.late = late;
          return late;
        };
        return held;
      };
      return { ...real, set: heldSet as typeof real.set, createStore: heldCreateStore };
    });
    try {
      const context = await vi.importActual<PersistenceModule>("../draftPersistence");
      return { context, promotion, release: () => release() };
    } finally {
      vi.doUnmock("idb-keyval");
    }
  }

  it("refuses a record promotion that does not reach its decision within the bound, and the next locator step in another context proceeds", async () => {
    const held = await contextHoldingPromotion();
    const p = held.context;
    vi.resetModules();
    const q = await vi.importActual<PersistenceModule>("../draftPersistence");
    const qTransactions = await vi.importActual<typeof import("../crossTabTransaction")>("../crossTabTransaction");
    installFifoWebLocks();
    try {
      const id = `bound-pod-${Date.now()}`;
      const markBefore = await get<unknown>("phase-active-draft-pod-landing", q.getDraftStore());
      const transfer = await p.prepareDraftHostSessionTransfer(p.reserveDraftHostSession(id), null);
      await transfer.save(sessionFor(id, "provisional"));
      held.promotion.armed = true;
      let decided = false;
      const promoting = outcomeOf(transfer.promote(() => { decided = true; }, "bound-token"));
      await vi.waitFor(() => expect(held.promotion.held).toBe(1));
      qTransactions.setCrossTabTxnLockWaitForTests(3000);

      await expect(q.publishDraftHostLocator(q.prepareDraftHostLocator(null, metaFor("bound-other")))).resolves.toBeUndefined();
      const refused = await promoting;
      expect(refused).toBeInstanceOf(Error);
      expect((refused as Error).message).toBe("Draft host record promotion unanswered");
      held.release();
      await held.promotion.late?.catch(() => undefined);
      expect(decided).toBe(false);
      expect(await get(`phase-draft-host:${id}`, q.getDraftStore())).toBeUndefined();
      expect(await get("phase-active-draft-pod-landing", q.getDraftStore())).toBe(markBefore);
      await expect(transfer.rollback()).resolves.toBeNull();
      // Reach: the promotion's own transaction was held, inside its locator step.
      expect(held.promotion.held).toBe(1);
    } finally {
      held.release();
      qTransactions.setCrossTabTxnLockWaitForTests(null);
      uninstallWebLocks();
    }
  }, 15_000);

  it("keeps a record promotion that has reached its decision in its locator step past the bound until its write completes, and the next locator step in another context waits for it", async () => {
    const commit = { armed: false, afterGeneration: false, held: 0 };
    let release!: () => void;
    const released = new Promise<void>((resolve) => { release = resolve; });
    vi.resetModules();
    vi.doMock("idb-keyval", async (importOriginal) => {
      const real = await importOriginal<typeof import("idb-keyval")>();
      const heldSet = async (...args: Parameters<typeof real.set>) => {
        await real.set(...args);
        if (commit.armed && args[0] === "phase-active-draft-pod-generation") commit.afterGeneration = true;
      };
      const heldCreateStore = (...args: Parameters<typeof real.createStore>) => {
        const store = real.createStore(...args);
        const held: typeof store = (mode, callback) => {
          if (!commit.afterGeneration || mode !== "readwrite") return store(mode, callback);
          commit.afterGeneration = false;
          commit.armed = false;
          commit.held += 1;
          // The transaction runs and completes at once; its completion is seen only on release.
          return store(mode, callback).then(async (value) => {
            await released;
            return value;
          });
        };
        return held;
      };
      return { ...real, set: heldSet as typeof real.set, createStore: heldCreateStore };
    });
    let p: PersistenceModule;
    try {
      p = await vi.importActual<PersistenceModule>("../draftPersistence");
    } finally {
      vi.doUnmock("idb-keyval");
    }
    vi.resetModules();
    const q = await vi.importActual<PersistenceModule>("../draftPersistence");
    const qTransactions = await vi.importActual<typeof import("../crossTabTransaction")>("../crossTabTransaction");
    installFifoWebLocks();
    try {
      const id = `commit-hold-pod-${Date.now()}`;
      const transfer = await p.prepareDraftHostSessionTransfer(p.reserveDraftHostSession(id), null);
      await transfer.save(sessionFor(id, "provisional"));
      commit.armed = true;
      let decided = false;
      const order: string[] = [];
      const promoting = transfer.promote(() => { decided = true; }, "commit-token").then(
        () => { order.push("promotion landed"); return "resolved"; },
        (error: unknown) => { order.push("promotion refused"); return error; },
      );
      await vi.waitFor(() => expect(commit.held).toBe(1));
      await vi.waitFor(() => expect(decided).toBe(true));
      qTransactions.setCrossTabTxnLockWaitForTests(5000);
      const publishing = q.publishDraftHostLocator(q.prepareDraftHostLocator(null, metaFor("commit-other"))).then(
        () => { order.push("other step"); },
        (error: unknown) => { order.push(`other step refused: ${String(error)}`); },
      );
      await new Promise((resolve) => setTimeout(resolve, p.DRAFT_HOST_LOCATOR_READ_BOUND_MS + 600));

      expect(order).toEqual([]);
      release();
      expect(await promoting).toBe("resolved");
      await publishing;
      expect(order).toEqual(["promotion landed", "other step"]);
      expect(await get(`phase-draft-host:${id}`, q.getDraftStore())).toMatchObject({ draftCode: "provisional" });
      // Reach: the promotion's own transaction ran its decision inside its locator step and was held.
      expect(commit.held).toBe(1);
    } finally {
      release();
      qTransactions.setCrossTabTxnLockWaitForTests(null);
      uninstallWebLocks();
    }
  }, 15_000);

  it("refuses a publication when an unlocked progress write changed the locator during its guarded read", async () => {
    const held = await contextHoldingReads("phase-draft-host:pod-b", "on release");
    const p = held.context;
    installFifoWebLocks();
    try {
      await p.saveDraftHostSession("pod-a", sessionFor("pod-a", "committed"));
      await publishStartOverCommitted(p);
      const stored = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
      held.reads.armed = true;
      let settled = false;
      const publishing = outcomeOf(p.publishDraftHostLocator(
        p.prepareDraftHostLocator(stored, metaFor("pod-a"), null, "recovery"),
      ).finally(() => { settled = true; }));
      await vi.waitFor(() => expect(held.reads.held > 0 || settled).toBe(true));
      const current = p.loadActiveDraftPod()!;
      p.saveActiveDraftPod({ ...current, updatedAt: current.updatedAt + 1 });
      const progressed = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
      held.release();
      const outcome = await publishing;

      expect(outcome).toBeInstanceOf(Error);
      expect((outcome as Error).message).toBe("Draft host locator changed");
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(progressed);
      // Reach: the guarded read was held while the progress write landed.
      expect(held.reads.held).toBe(1);
      expect(progressed).not.toBe(stored);
    } finally {
      uninstallWebLocks();
    }
  });
});

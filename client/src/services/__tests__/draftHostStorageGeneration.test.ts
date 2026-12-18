import "fake-indexeddb/auto";
import { get, set } from "idb-keyval";
import { beforeEach, describe, expect, it, vi } from "vitest";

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

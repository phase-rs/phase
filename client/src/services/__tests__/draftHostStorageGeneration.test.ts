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

  it("keeps a newer record when a rollback finds the record is no longer what its transfer wrote", async () => {
    const { a, b } = contexts;
    const id = nextId();
    a.releaseDraftHostSession(await installOwner(a, id, "checkpoint"));

    const transferA = await a.prepareDraftHostSessionTransfer(a.reserveDraftHostSession(id), null);
    await transferA.save(sessionFor(id, "provisional-A"));
    expect(await stored(a, id)).toMatchObject({ draftCode: "provisional-A" });

    const ownerB = await commitNewer(b, id, "newer-B");
    expect(await stored(b, id)).toMatchObject({ draftCode: "newer-B" });

    const rollback = await transferA.prepareRollback();
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 3 });
    expect(rollback.commit()).toBeNull();
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 3 });

    await b.saveOwnedDraftHostSession(ownerB, sessionFor(id, "B-after"));
    expect(await stored(b, id)).toMatchObject({ draftCode: "B-after", generation: 4 });
  });

  it("fails a transfer's save that finds a newer record and leaves the lane usable", async () => {
    const { a, b } = contexts;
    const id = nextId();
    a.releaseDraftHostSession(await installOwner(a, id, "checkpoint"));

    const transferA = await a.prepareDraftHostSessionTransfer(a.reserveDraftHostSession(id), null);
    await commitNewer(b, id, "newer-B");

    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    let lost: unknown;
    try {
      lost = await outcomeOf(transferA.save(sessionFor(id, "provisional-A")));
    } finally {
      warn.mockRestore();
    }
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 2 });
    expect(lost).toBeInstanceOf(a.DraftHostRecordConflictError);
    expect(() => transferA.commit()).toThrow("not settled");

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
    const refused = await outcomeOf(a.prepareDraftHostSessionTransfer(reservation, ownerA).then(
      (transfer) => transfer.save(sessionFor(id, "provisional-A")),
    ));
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 2 });
    expect(refused).toBeInstanceOf(a.DraftHostRecordConflictError);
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

  it("writes nothing and keeps a stale restored owner from writing when a same-key rollback lost the race", async () => {
    const { a, b } = contexts;
    const id = nextId();
    const ownerA = await installOwner(a, id, "A-first");

    const transferA = await a.prepareDraftHostSessionTransfer(a.reserveDraftHostSession(id), ownerA);
    await transferA.save(sessionFor(id, "provisional-A"));
    expect(await stored(a, id)).toMatchObject({ draftCode: "provisional-A" });

    const ownerB = await commitNewer(b, id, "newer-B");
    expect(await stored(b, id)).toMatchObject({ draftCode: "newer-B" });

    const rollback = await transferA.prepareRollback();
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 3 });
    const restored = rollback.commit();
    expect(restored).not.toBeNull();
    expect(restored).not.toBe(ownerA);
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 3 });

    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    let lost: unknown;
    try {
      lost = await outcomeOf(a.saveOwnedDraftHostSession(restored!, sessionFor(id, "A-restored")));
    } finally {
      warn.mockRestore();
    }
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 3 });
    expect(lost).toBeInstanceOf(a.DraftHostRecordConflictError);
    await expect(a.saveOwnedDraftHostSession(restored!, sessionFor(id, "A-again"))).rejects.toThrow(
      "Blocked draft host storage authority",
    );
    expect(await stored(a, id)).toMatchObject({ draftCode: "newer-B", generation: 3 });

    await b.saveOwnedDraftHostSession(ownerB, sessionFor(id, "B-after"));
    expect(await stored(b, id)).toMatchObject({ draftCode: "B-after", generation: 4 });
  });

  it("restores a legacy record's content one generation above what the transfer wrote", async () => {
    const { a } = contexts;
    const id = nextId();
    // A record stored without a generation is the oldest.
    await set(keyOf(id), sessionFor(id, "legacy"), a.getDraftStore());
    const transfer = await a.prepareDraftHostSessionTransfer(a.reserveDraftHostSession(id), null);
    await transfer.save(sessionFor(id, "first-stamped"));
    expect(await stored(a, id)).toMatchObject({ draftCode: "first-stamped", generation: 1 });
    await transfer.rollback();
    expect(await stored(a, id)).toMatchObject({ draftCode: "legacy", generation: 2 });
  });
});

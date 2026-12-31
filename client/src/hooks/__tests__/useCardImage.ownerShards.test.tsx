// Owner-art admission reads one printings shard per oracle through private resources
// (plan phase 8). Rows run at the reader (`createOwnerArtCatalogReader`) over real cards'
// printing lists; shards are served by the production partition (`printingsFixtureResponse`).
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { matchSourcePrinting } from "../../services/artSelection.ts";
import { printingsFixtureResponse } from "../../services/__tests__/printingsFixture.ts";
import {
  SEEDSHIP_ORACLE, WAR_ROOM_ORACLE, WAR_ROOM_ROWS, WITNESS_DATA, WITNESS_ORACLE, WITNESS_ROWS,
} from "../../services/__tests__/realPrintingsFixtures.ts";
import type { PrintingEntry } from "../../services/scryfall.ts";

// Brainstorm and Duress share Eternal Witness's shard (3); War Room is shard 7, Seedship Agrarian shard 0.
const BRAINSTORM = "36cd2364-d113-47d1-b2c4-b088d9eb88dd";
const DURESS = "33d405ea-7a9a-4970-b70f-9c05d90dd6f0";
const ICE_61: PrintingEntry = {"id":"8d42d7aa-7f53-4cfc-842a-086aab2448d1","set":"ice","set_name":"Ice Age","collector_number":"61","released_at":"1995-06-03","border_color":"black","frame_effects":[],"full_art":false,"faces":[{"normal":"https://cards.scryfall.io/normal/front/8/d/8d42d7aa-7f53-4cfc-842a-086aab2448d1.jpg?1783947518","art_crop":"https://cards.scryfall.io/art_crop/front/8/d/8d42d7aa-7f53-4cfc-842a-086aab2448d1.jpg?1783947518"}]};
const USG_132: PrintingEntry = {"id":"ca367f49-0f4a-4b7f-8104-851893fbcd8a","set":"usg","set_name":"Urza's Saga","collector_number":"132","released_at":"1998-10-12","border_color":"black","frame_effects":[],"full_art":false,"faces":[{"normal":"https://cards.scryfall.io/normal/front/c/a/ca367f49-0f4a-4b7f-8104-851893fbcd8a.jpg?1783946345","art_crop":"https://cards.scryfall.io/art_crop/front/c/a/ca367f49-0f4a-4b7f-8104-851893fbcd8a.jpg?1783946345"}]};
const WITNESS_SLD_1522 = "362b72b5-4f63-43e2-bd09-4398b6aef5f3";
const ICE_61_ID = "8d42d7aa-7f53-4cfc-842a-086aab2448d1";

const CATALOG = {
  [WITNESS_ORACLE]: WITNESS_ROWS, [BRAINSTORM]: [ICE_61], [DURESS]: [USG_132], [WAR_ROOM_ORACLE]: WAR_ROOM_ROWS,
};

function minimal(oracle_id: string, name: string) {
  return { ...WITNESS_DATA, oracle_id, name, face_names: [name.toLowerCase()] };
}

const MAIN = {
  [WITNESS_ORACLE]: WITNESS_DATA, "eternal witness": WITNESS_DATA,
  [BRAINSTORM]: minimal(BRAINSTORM, "Brainstorm"), [DURESS]: minimal(DURESS, "Duress"),
  [WAR_ROOM_ORACLE]: minimal(WAR_ROOM_ORACLE, "War Room"),
  [SEEDSHIP_ORACLE]: minimal(SEEDSHIP_ORACLE, "Seedship Agrarian"),
};

function deferred() {
  let open!: () => void;
  const promise = new Promise<void>((resolve) => { open = resolve; });
  return { promise, open };
}

interface Request { path: string; owner: boolean; cache: RequestCache | undefined }

/** A recording `fetch`; `hold` may delay a shard response. In-flight counts shard reads until `json()` settles. */
function stub(hold?: (request: Request) => Promise<void> | undefined) {
  const requests: Request[] = [];
  let inFlight = 0;
  let peak = 0;
  const fetcher = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = new URL(String(input), "http://localhost/");
    const request = { path: url.pathname, owner: url.searchParams.get("phase-owner-art") === "1", cache: init?.cache };
    requests.push(request);
    if (url.pathname === "/scryfall-data.json") return new Response(JSON.stringify(MAIN));
    const response = printingsFixtureResponse(CATALOG, url.href);
    if (!response) return new Response(null, { status: 404 });
    inFlight += 1;
    peak = Math.max(peak, inFlight);
    await hold?.(request);
    const json = response.json.bind(response);
    response.json = async () => {
      try {
        return await json();
      } finally {
        inFlight -= 1;
      }
    };
    return response;
  });
  return {
    requests,
    fetcher,
    peak: () => peak,
    inFlight: () => inFlight,
    shards: () => requests.filter((request) => request.path.includes("-shard-")),
  };
}

const lookup = (oracleId: string, finishedPrinting?: { setCode: string; collectorNumber: string }) =>
  ({ cardName: "", oracleId, faceIndex: 0, offline: false, finishedPrinting });

const flush = async () => {
  for (let turn = 0; turn < 50; turn += 1) await new Promise((resolve) => setTimeout(resolve, 0));
};

async function boot(recorder: ReturnType<typeof stub>) {
  vi.stubGlobal("fetch", recorder.fetcher);
  const service = await import("../../services/scryfall.ts");
  await service.loadScryfallData();
  recorder.requests.length = 0;
  return service;
}

const admitted = (printings: PrintingEntry[] | null, setCode: string, collectorNumber: string) =>
  matchSourcePrinting(printings ?? [], { setCode, collectorNumber })?.id ?? null;

beforeEach(() => { vi.resetModules(); });
afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("owner art reads per-oracle shards through private resources", () => {
  it("keeps only the admitted lists: a same-shard oracle re-reads, an unrequested one is not held", async () => {
    const recorder = stub();
    const service = await boot(recorder);
    const witness = service.createOwnerArtCatalogReader();
    await witness.prepare(lookup(WITNESS_ORACLE));
    const brainstorm = service.createOwnerArtCatalogReader();
    await brainstorm.prepare(lookup(BRAINSTORM));
    const shard3 = recorder.requests.filter((request) => request.path === "/scryfall-printings-shard-3.json");
    expect(shard3).toHaveLength(2);
    expect(shard3.every((request) => request.owner && request.cache === "no-store")).toBe(true);
    expect(recorder.requests.some((request) => request.path === "/scryfall-printings.json")).toBe(false);
    expect(admitted(witness.read(lookup(WITNESS_ORACLE)).printings, "sld", "1522")).toBe(WITNESS_SLD_1522);
    expect(admitted(brainstorm.read(lookup(BRAINSTORM)).printings, "ice", "61")).toBe(ICE_61_ID);
    expect(service.createOwnerArtCatalogReader().read(lookup(DURESS)).printings).toBeNull();
  });

  it("reads two shards once each and never the full catalog", async () => {
    const recorder = stub();
    const service = await boot(recorder);
    const witness = service.createOwnerArtCatalogReader();
    const warRoom = service.createOwnerArtCatalogReader();
    await Promise.all([witness.prepare(lookup(WITNESS_ORACLE)), warRoom.prepare(lookup(WAR_ROOM_ORACLE))]);
    expect(recorder.shards().map((request) => request.path).sort())
      .toEqual(["/scryfall-printings-shard-3.json", "/scryfall-printings-shard-7.json"]);
    expect(recorder.requests.some((request) => request.path === "/scryfall-printings.json")).toBe(false);
    expect(witness.read(lookup(WITNESS_ORACLE)).printings).not.toBeNull();
    expect(warRoom.read(lookup(WAR_ROOM_ORACLE)).printings).not.toBeNull();
  });

  // The pool is shared with the canonical loader (two slots), so this test opens the gate before
  // awaiting the third read: holding two reads and awaiting a third would wait forever.
  it("holds at most two private shard reads at once", async () => {
    const gate = deferred();
    const recorder = stub(() => gate.promise);
    const service = await boot(recorder);
    const oracles = [WITNESS_ORACLE, WAR_ROOM_ORACLE, SEEDSHIP_ORACLE];
    const readers = oracles.map(() => service.createOwnerArtCatalogReader());
    const tasks = oracles.map((oracle, index) => readers[index].prepare(lookup(oracle)));
    await vi.waitFor(() => expect(recorder.shards()).toHaveLength(2));
    await flush();
    expect(recorder.shards()).toHaveLength(2);
    expect(recorder.inFlight()).toBe(2);
    gate.open();
    await Promise.all(tasks);
    expect(recorder.shards()).toHaveLength(3);
    expect(readers[2].read(lookup(SEEDSHIP_ORACLE)).printings).toEqual([]);
  });

  it("a resident canonical list supersedes: no private read", async () => {
    const recorder = stub();
    const service = await boot(recorder);
    const canonical = await service.getCardPrintings(WITNESS_ORACLE);
    expect(recorder.requests).toHaveLength(1);
    const reader = service.createOwnerArtCatalogReader();
    await reader.prepare(lookup(WITNESS_ORACLE));
    expect(recorder.requests.filter((request) => request.owner)).toHaveLength(0);
    expect(reader.read(lookup(WITNESS_ORACLE)).printings?.[0]).toBe(canonical[0]);
  });

  it("a canonical arrival while the private read is held reconciles at once", async () => {
    const gate = deferred();
    const recorder = stub((request) => request.owner ? gate.promise : undefined);
    const service = await boot(recorder);
    const reader = service.createOwnerArtCatalogReader();
    const listener = vi.fn();
    reader.subscribe(listener);
    const task = reader.prepare(lookup(WITNESS_ORACLE));
    await service.getCardPrintings(WITNESS_ORACLE);
    expect(reader.read(lookup(WITNESS_ORACLE)).printings).not.toBeNull();
    expect(listener).toHaveBeenCalled();
    gate.open();
    await task;
  });

  it("switching shards releases the old lease; the old resource is discarded after the idle grace", async () => {
    vi.useFakeTimers();
    const recorder = stub();
    const service = await boot(recorder);
    const first = service.createOwnerArtCatalogReader();
    await first.prepare(lookup(WITNESS_ORACLE));
    await first.prepare(lookup(WAR_ROOM_ORACLE));
    await vi.advanceTimersByTimeAsync(2000); // OWNER_ART_IDLE_GRACE_MS
    const second = service.createOwnerArtCatalogReader();
    await second.prepare(lookup(WITNESS_ORACLE));
    expect(recorder.requests.filter((request) => request.owner && request.path === "/scryfall-printings-shard-3.json"))
      .toHaveLength(2);
  });

  // A name-only prepare learns its oracle after awaiting scryfall-data; a release() and a newer prepare
  // that ran meanwhile own the lease, so the stale one must not switch the reader to its shard.
  it("a superseded name-only prepare leaves the newer input's shard lease alone", async () => {
    vi.useFakeTimers();
    const recorder = stub();
    const service = await boot(recorder);
    const reader = service.createOwnerArtCatalogReader();
    const stale = reader.prepare({ cardName: "Eternal Witness", faceIndex: 0, offline: false });
    reader.release();
    const live = reader.prepare(lookup(WAR_ROOM_ORACLE));
    await Promise.all([stale, live]);
    expect(reader.read(lookup(WAR_ROOM_ORACLE)).printings).not.toBeNull();
    await vi.advanceTimersByTimeAsync(2000); // OWNER_ART_IDLE_GRACE_MS
    expect(reader.read(lookup(WAR_ROOM_ORACLE)).printings).not.toBeNull();
    expect(recorder.shards().map((request) => request.path)).toEqual(["/scryfall-printings-shard-7.json"]);
  });

  // release() ends the name-only prepare's right to lease: without the generation bump the stale
  // prepare would lease Eternal Witness's shard after release and no idle grace would ever drop it.
  it("a name-only prepare released while it awaited leases no shard afterwards", async () => {
    vi.useFakeTimers();
    const recorder = stub();
    const service = await boot(recorder);
    const released = service.createOwnerArtCatalogReader();
    const stale = released.prepare({ cardName: "Eternal Witness", faceIndex: 0, offline: false });
    released.release();
    await stale;
    const second = service.createOwnerArtCatalogReader();
    await second.prepare(lookup(WITNESS_ORACLE));
    expect(second.read(lookup(WITNESS_ORACLE)).printings).not.toBeNull();
    second.release();
    await vi.advanceTimersByTimeAsync(2000); // OWNER_ART_IDLE_GRACE_MS
    expect(service.createOwnerArtCatalogReader().read(lookup(WITNESS_ORACLE)).printings).toBeNull();
  });

  // A name-only prepare that is superseded while its shard read is held must not go on to read the
  // singletons sidecar for its finished printing: the newer prepare owns the reader.
  it("a name-only prepare superseded during its shard read does not read the singletons sidecar", async () => {
    const gate = deferred();
    const recorder = stub((request) => request.path === "/scryfall-printings-shard-3.json" ? gate.promise : undefined);
    const service = await boot(recorder);
    const reader = service.createOwnerArtCatalogReader();
    const stale = reader.prepare({
      cardName: "Eternal Witness", faceIndex: 0, offline: false, finishedPrinting: { setCode: "zzz", collectorNumber: "999" },
    });
    await vi.waitFor(() => expect(recorder.shards().map((request) => request.path))
      .toEqual(["/scryfall-printings-shard-3.json"]));
    const live = reader.prepare(lookup(WAR_ROOM_ORACLE));
    gate.open();
    await Promise.all([stale, live]);
    await flush();
    expect(reader.read(lookup(WAR_ROOM_ORACLE)).printings).not.toBeNull();
    expect(recorder.requests.some((request) => request.path === "/scryfall-printings-singletons.json")).toBe(false);
  });

  it("does not read the singletons sidecar when the oracle's list admits the finished printing", async () => {
    const recorder = stub();
    const service = await boot(recorder);
    const reader = service.createOwnerArtCatalogReader();
    await reader.prepare(lookup(WITNESS_ORACLE, { setCode: "sld", collectorNumber: "1522" }));
    expect(admitted(reader.read(lookup(WITNESS_ORACLE)).printings, "sld", "1522")).toBe(WITNESS_SLD_1522);
    expect(recorder.requests.map((request) => request.path)).toEqual(["/scryfall-printings-shard-3.json"]);
  });

  it("a same-shard reader that joins after the parse is still admitted", async () => {
    const recorder = stub();
    const service = await boot(recorder);
    const first = service.createOwnerArtCatalogReader();
    const second = service.createOwnerArtCatalogReader();
    let joined: Promise<void> | undefined;
    const unsubscribe = first.subscribe(() => { joined ??= second.prepare(lookup(BRAINSTORM)); });
    await first.prepare(lookup(WITNESS_ORACLE));
    expect(joined).toBeDefined();
    await joined;
    unsubscribe();
    expect(recorder.requests.filter((request) => request.owner && request.path === "/scryfall-printings-shard-3.json"))
      .toHaveLength(2);
    expect(admitted(second.read(lookup(BRAINSTORM)).printings, "ice", "61")).toBe(ICE_61_ID);
  });

  // Canonical and private shard reads share one two-slot pool: the first two started hold both
  // slots until the gate opens, and the queued kind then completes.
  it.each(["private-first", "canonical-first"] as const)("canonical and private reads share the bound, %s", async (order) => {
    const gate = deferred();
    const recorder = stub(() => gate.promise);
    const service = await boot(recorder);
    const witness = service.createOwnerArtCatalogReader();
    const seedship = service.createOwnerArtCatalogReader();
    const tasks: Promise<unknown>[] = [];
    let warRoom: Promise<PrintingEntry[]>;
    if (order === "private-first") {
      tasks.push(witness.prepare(lookup(WITNESS_ORACLE)), seedship.prepare(lookup(SEEDSHIP_ORACLE)));
      warRoom = service.getCardPrintings(WAR_ROOM_ORACLE);
      tasks.push(warRoom);
    } else {
      warRoom = service.getCardPrintings(WAR_ROOM_ORACLE);
      tasks.push(warRoom, service.getCardPrintings(BRAINSTORM));
      tasks.push(seedship.prepare(lookup(SEEDSHIP_ORACLE)));
    }
    await vi.waitFor(() => expect(recorder.shards()).toHaveLength(2));
    await flush();
    const privateFirst = order === "private-first";
    expect(recorder.shards()).toHaveLength(2);
    expect(recorder.shards().every((request) => request.owner === privateFirst)).toBe(true);
    expect(recorder.inFlight()).toBe(2);
    gate.open();
    await Promise.all(tasks);
    expect(recorder.shards()).toHaveLength(3);
    expect(recorder.shards()[2].owner).toBe(!privateFirst);
    expect(recorder.peak()).toBe(2);
    if (privateFirst) {
      expect(admitted(witness.read(lookup(WITNESS_ORACLE)).printings, "sld", "1522")).toBe(WITNESS_SLD_1522);
    }
    expect((await warRoom).length).toBeGreaterThan(0);
    expect(seedship.read(lookup(SEEDSHIP_ORACLE)).printings).toEqual([]);
  });
});

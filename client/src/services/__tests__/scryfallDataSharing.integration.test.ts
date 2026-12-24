import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";

import { afterEach, describe, expect, it, vi } from "vitest";

/**
 * Admission-time structural sharing of `scryfall-data.json`, over the real
 * asset. No CI job runs this file. Run it by hand with
 * `cd client && NODE_OPTIONS=--expose-gc pnpm exec vitest run --config
 * vitest.integration.config.ts --coverage.enabled=false
 * src/services/__tests__/scryfallDataSharing.integration.test.ts`.
 *
 * Its input, `client/public/scryfall-data.json`, is gitignored generated data
 * (`scripts/gen-scryfall-images.sh`), so the suite self-skips when it is
 * absent. The footprint row needs `--expose-gc` and is skipped without it. The
 * rows assert relations (equalities and a ratio), not counts; each logs the
 * counts it measured, which change with the asset.
 */

const ASSET = resolve(__dirname, "../../../public/scryfall-data.json");
const PRESENT = existsSync(ASSET);

const MIB = 2 ** 20;
const IMAGE_SIZES = ["normal", "small"] as const;

type ScryfallModule = typeof import("../scryfall.ts");
type AssetEntry = { oracle_id: string; face_names: string[]; faces: unknown[] };
type AssetMap = Record<string, AssetEntry>;
type Settled = { ok: true; value: unknown } | { ok: false; message: string };

// Needs `--expose-gc` (e.g. NODE_OPTIONS=--expose-gc); a plain run skips M-1.
const gc = (globalThis as { gc?: () => void }).gc;

/** A 200 response whose `json()` hands back `value` itself. */
function heldJsonResponse(value: unknown): Response {
  return Object.assign(new Response("", { status: 200 }), { json: vi.fn().mockResolvedValue(value) });
}

/** A fetch stub that answers the scryfall-data URL with `answer()` and every
 * other request with 404. A plain function, so no mock records the responses. */
function stubDataFetch(answer: () => Response): void {
  vi.stubGlobal("fetch", async (input: RequestInfo | URL) =>
    String(input) === __SCRYFALL_DATA_URL__ ? answer() : new Response(null, { status: 404 }));
}

async function freshModule(): Promise<ScryfallModule> {
  vi.resetModules();
  return import("../scryfall.ts");
}

async function settle(run: () => unknown): Promise<Settled> {
  try {
    return { ok: true, value: await run() };
  } catch (error) {
    return { ok: false, message: error instanceof Error ? error.message : String(error) };
  }
}

/** Serializes a lookup record so `undefined` and `null` stay distinct. */
function serialize(value: unknown): string {
  return JSON.stringify(value, (_key, v: unknown) => (v === undefined ? "<undefined>" : v));
}

describe.skipIf(!PRESENT)("scryfall-data admission — over the real asset", () => {
  afterEach(() => vi.unstubAllGlobals());

  // M-1 runs first, so the other rows' garbage cannot bias it.
  it.runIf(typeof gc === "function")("M-1: the loaded map's resident heap is well under a raw parse of the asset", async () => {
    const heap = () => {
      gc!();
      gc!();
      return process.memoryUsage().heapUsed;
    };
    const text = await readFile(ASSET, "utf8");
    const mod = await freshModule();
    stubDataFetch(() => new Response(text, { status: 200 }));

    const b0 = heap();
    let raw: unknown = JSON.parse(text);
    const parsed = heap() - b0;
    raw = null;
    expect(raw).toBeNull();

    const b1 = heap();
    const data = await mod.loadScryfallData();
    const resident = heap() - b1;

    const keys = data ? Object.keys(data).length : 0;
    const distinct = data ? new Set(Object.values(data)).size : 0;
    console.info(
      `scryfall-data footprint: input ${Buffer.byteLength(text)} B, ${keys} keys, ${distinct} distinct entry objects; `
        + `raw parse ${(parsed / MIB).toFixed(1)} MiB, loaded ${(resident / MIB).toFixed(1)} MiB, `
        + `loaded/raw ${(resident / parsed).toFixed(3)}`,
    );
    expect(data).not.toBeNull();
    expect(resident).toBeLessThan(0.8 * parsed);
  }, 300_000);

  it("R-1: the admitted map has the asset's keys, key order and values", async () => {
    const text = await readFile(ASSET, "utf8");
    const expected = JSON.parse(text) as AssetMap;
    const mod = await freshModule();
    stubDataFetch(() => new Response(text, { status: 200 }));
    const data = await mod.loadScryfallData();

    expect(data).not.toBeNull();
    expect(Object.keys(data!)).toEqual(Object.keys(expected));
    expect(JSON.stringify(data) === JSON.stringify(expected)).toBe(true);
  }, 300_000);

  it("R-2: every group of equal entries shares one object", async () => {
    const text = await readFile(ASSET, "utf8");
    const expected = JSON.parse(text) as AssetMap;
    const mod = await freshModule();
    stubDataFetch(() => new Response(text, { status: 200 }));
    const data = await mod.loadScryfallData();
    expect(data).not.toBeNull();

    const groups = new Map<string, string[]>();
    for (const key of Object.keys(expected)) {
      const serialized = JSON.stringify(expected[key]);
      const group = groups.get(serialized);
      if (group) group.push(key);
      else groups.set(serialized, [key]);
    }
    const unshared = [...groups.values()].filter((group) => new Set(group.map((key) => data![key])).size !== 1);
    const distinct = new Set(Object.values(data!)).size;
    console.info(
      `scryfall-data sharing: ${Object.keys(expected).length} keys, ${groups.size} groups of equal entries, `
        + `${distinct} distinct entry objects, ${unshared.length} groups holding more than one object`,
    );
    expect(unshared.slice(0, 10)).toEqual([]);
    expect(distinct).toBe(groups.size);
  }, 300_000);

  it("R-3: every lookup answers as on an unshared map of the same asset", async () => {
    const text = await readFile(ASSET, "utf8");
    const expected = JSON.parse(text) as AssetMap;

    const shared = await freshModule();
    stubDataFetch(() => new Response(text, { status: 200 }));
    expect(await shared.loadScryfallData()).not.toBeNull();

    // A marker property makes every entry unique, so admission shares nothing.
    // Lookups read named fields only, so this instance answers as base does.
    const unsharedPayload = JSON.parse(text) as Record<string, Record<string, unknown>>;
    for (const key of Object.keys(unsharedPayload)) unsharedPayload[key].phaseUnshared = key;
    const unshared = await freshModule();
    stubDataFetch(() => heldJsonResponse(unsharedPayload));
    const unsharedData = await unshared.loadScryfallData();
    expect(unsharedData).not.toBeNull();
    expect(new Set(Object.values(unsharedData!)).size).toBe(Object.keys(unsharedData!).length);

    stubDataFetch(() => new Response(null, { status: 404 }));
    const lookups = async (mod: ScryfallModule, key: string, entry: AssetEntry): Promise<string> => {
      const oid = entry.oracle_id;
      const faceIndexes = entry.faces.map((_face, index) => index);
      const results: Settled[] = [
        await settle(() => mod.resolveOracleIdSync(key)),
        await settle(() => mod.resolveAlternateCardFaceSync(key)),
        await settle(() => mod.isCardImageFlipLayoutSync(oid, key)),
        ...await Promise.all(entry.face_names.map((name) => settle(() => mod.resolveFaceIndexSync(oid, name)))),
        ...await Promise.all(faceIndexes.map((index) => settle(() => mod.isCardImageRotatedSync(oid, key, index)))),
        await settle(() => mod.fetchCardData(key)),
        await settle(() => mod.buildLocalSearchCard({ oracleId: oid, name: key, cmc: 0, colorIdentity: [], legalities: {} })),
        await settle(() => mod.buildLocalSearchCard({ name: key, cmc: 0, colorIdentity: [], legalities: {} })),
        ...await Promise.all(faceIndexes.flatMap((index) =>
          IMAGE_SIZES.map((size) => settle(() => mod.fetchCardImageAsset(key, index, size))))),
        ...await Promise.all(entry.face_names.map((name) =>
          settle(() => mod.fetchCardImageAssetByOracleId(oid, name, "normal")))),
      ];
      return serialize(results);
    };

    // Token keys are excluded: admission never shares them (no token's Oracle id
    // is a key; R-2 covers them), and a token lookup that misses falls through to
    // the remote Scryfall API.
    const mismatches: string[] = [];
    let compared = 0;
    for (const key of Object.keys(expected)) {
      if (key.startsWith("token:")) continue;
      const entry = expected[key];
      const fromShared = await lookups(shared, key, entry);
      const fromUnshared = await lookups(unshared, key, entry);
      compared += 1;
      if (fromShared !== fromUnshared) mismatches.push(`${key}\n  shared:   ${fromShared}\n  unshared: ${fromUnshared}`);
    }
    console.info(`scryfall-data lookups: ${compared} keys compared, ${mismatches.length} mismatches`);
    expect(compared).toBeGreaterThan(0);
    expect(mismatches.slice(0, 10)).toEqual([]);
  }, 300_000);
});

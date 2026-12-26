import { execFileSync, spawnSync } from "node:child_process";
import {
  accessSync,
  chmodSync,
  constants as fsConstants,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import {
  localeArtShardFamilies,
  oracleShardKey,
  printingsShardFamilyWidth,
  printingsShardKey,
  shardFamilyPrefixes,
  shardFamilyWidth,
} from "../printingsShard.ts";
import type { PrintingEntry } from "../scryfall.ts";
import { localeArtFixtureResponse, type LocaleArtFixture } from "./localeArtFixture.ts";
import {
  printingsFixtureBody,
  printingsFixtureFetch,
  printingsFixtureResponse,
  printingsFixtureWidth,
} from "./printingsFixture.ts";
import {
  placeholderWarRoom,
  SEEDSHIP_ORACLE,
  WAR_ROOM_ORACLE,
  WAR_ROOM_ROWS,
  WITNESS_DATA,
  WITNESS_ORACLE,
  WITNESS_ROWS,
} from "./realPrintingsFixtures.ts";

const REPO_ROOT = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../../../..",
);

// Interpreter for the printings generator suites. Prefer `/bin/bash` when it is
// executable: on macOS that is the stock bash 3.2 the repo supports, whereas a
// Homebrew `bash` on PATH is bash 5 and would let a bash-4+ construct pass
// every behavioural row unnoticed. Same precedent as
// scripts/lib/prelowered_ratchet_tests.sh ("under the OLDEST bash on the box").
function printingsGeneratorBash(): string {
  try {
    accessSync("/bin/bash", fsConstants.X_OK);
    return "/bin/bash";
  } catch {
    return "bash";
  }
}

function withTempDir(run: (dir: string) => void, prefix = "scryfall-") {
  const dir = mkdtempSync(path.join(tmpdir(), prefix));
  try {
    run(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

function makeLocalDataMap(
  cards: Record<string, { name: string; mana_cost?: string; cmc?: number; type_line?: string; oracle_id?: string }>,
): Response {
  const map: Record<string, unknown> = {};
  for (const [key, card] of Object.entries(cards)) {
    map[key.toLowerCase()] = {
      name: card.name,
      oracle_id: card.oracle_id ?? key,
      face_names: [card.name.toLowerCase()],
      mana_cost: card.mana_cost ?? "{1}",
      cmc: card.cmc ?? 1,
      type_line: card.type_line ?? "Instant",
      colors: [],
      color_identity: [],
      keywords: [],
      faces: [
        {
          normal: `https://img.example/${encodeURIComponent(card.name)}.jpg`,
          art_crop: `https://img.example/${encodeURIComponent(card.name)}-art.jpg`,
        },
      ],
    };
  }
  return new Response(JSON.stringify(map), {
    status: 200,
    headers: { "Content-Type": "application/json" },
  });
}

function makeEmptyCardDataMap(): Response {
  return new Response(JSON.stringify({}), {
    status: 200,
    headers: { "Content-Type": "application/json" },
  });
}

async function loadScryfallModule() {
  vi.resetModules();
  return import("../scryfall.ts");
}

function jsonResponse(value: unknown, status = 200): Response {
  return new Response(JSON.stringify(value), { status });
}

function rejectedJsonResponse(): Response {
  return Object.assign(new Response("", { status: 200 }), {
    json: vi.fn().mockRejectedValue(new Error("invalid JSON")),
  });
}

/** A 200 response whose `json()` hands back `value` itself, so a test can see
 * what admission did to the payload object. */
function heldJsonResponse(value: unknown): Response {
  return Object.assign(new Response("", { status: 200 }), { json: vi.fn().mockResolvedValue(value) });
}

function validCardEntry() {
  return {
    oracle_id: "lightning-bolt",
    name: "Lightning Bolt",
    face_names: ["lightning bolt"],
    mana_cost: "{R}",
    cmc: 1,
    type_line: "Instant",
    colors: ["R"],
    color_identity: ["R"],
    keywords: [],
    faces: [{ small: null, normal: null, art_crop: null }],
  };
}

function validPrintingEntry() {
  return {
    id: "lightning-bolt-printing",
    set: "lea",
    set_name: "Limited Edition Alpha",
    collector_number: "161",
    released_at: "1993-08-05",
    border_color: "black",
    frame_effects: [],
    full_art: false,
    faces: [{ small: null, normal: null, art_crop: null }],
  };
}

describe("exact printing frame metadata", () => {
  const witnessOracle = "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c";
  const witnessId = "39704000-65d3-4d39-849e-a3b617376bbc";
  const neighborId = "362b72b5-4f63-43e2-bd09-4398b6aef5f3";
  const seedshipOracle = "003d9c17-5d5c-469f-ad87-d78faf55e025";
  const seedshipId = "2fc7946d-37b0-4dc8-9daa-8d2204d8e4d2";
  const seedshipImage = `https://cards.scryfall.io/normal/front/2/f/${seedshipId}.jpg`;

  afterEach(() => vi.unstubAllGlobals());

  it("returns the selected Eternal Witness row with string, absent, or null frame and rejects malformed frames", async () => {
    const witness = {
      ...validPrintingEntry(),
      id: witnessId, set: "cmm", set_name: "Commander Masters",
      collector_number: "286", released_at: "2023-08-04",
      games: ["paper"], finishes: ["nonfoil", "foil"], promo_types: [],
    };
    const neighbor = {
      ...witness,
      id: neighborId, set: "sld", set_name: "Secret Lair Drop",
      collector_number: "1522", released_at: "2024-02-05", frame: "2015",
    };
    for (const frame of ["2015", undefined, null, 2015]) {
      vi.stubGlobal("fetch", vi.fn(printingsFixtureFetch({
        [witnessOracle]: [neighbor, { ...witness, frame }],
      })));
      const { getCardPrintings, findPrintingById } = await loadScryfallModule();
      const rows = await getCardPrintings(witnessOracle);
      if (typeof frame === "number") {
        expect(rows).toEqual([]);
      } else {
        expect(rows.map((row) => row.id)).toEqual([neighborId, witnessId]);
        const selected = findPrintingById(rows, witnessId)!;
        expect([selected.set, selected.collector_number, selected.id, selected.frame])
          .toEqual(["cmm", "286", witnessId, frame]);
        expect("frame" in selected).toBe(frame !== undefined);
      }
    }
  });

  it("binds the Seedship Agrarian singleton to its canonical image and accepts only optional string or null frames", async () => {
    const singleton = {
      ...validPrintingEntry(),
      id: seedshipId, set: "eoe", set_name: "Edge of Eternities",
      collector_number: "204", released_at: "2025-08-01",
      faces: [{ normal: seedshipImage }],
      games: ["paper", "arena", "mtgo"], finishes: ["nonfoil", "foil"], promo_types: [],
    };
    const cases = [
      { frame: "2015", image: seedshipImage, matches: true },
      { frame: undefined, image: seedshipImage, matches: true },
      { frame: null, image: seedshipImage, matches: true },
      { frame: 2015, image: seedshipImage, matches: false },
      { frame: "2015", image: `https://cards.scryfall.io/normal/front/3/9/${witnessId}.jpg`, matches: false },
    ];
    for (const { frame, image, matches } of cases) {
      const fetchMock = vi.fn().mockImplementation(async (url: string) => {
        if (url === __SCRYFALL_DATA_URL__) {
          return jsonResponse({
            [seedshipOracle]: {
              oracle_id: seedshipOracle, name: "Seedship Agrarian",
              mana_cost: "{3}{G}", cmc: 4, type_line: "Creature — Insect Scientist",
              colors: ["G"], color_identity: ["G"], keywords: ["Landfall"],
              face_names: ["seedship agrarian"], faces: [{ normal: image }],
            },
          });
        }
        if (url === __SCRYFALL_PRINTINGS_SINGLETONS_URL__) {
          return jsonResponse({ [seedshipOracle]: { ...singleton, frame } });
        }
        throw new Error(`Unexpected fetch: ${url}`);
      });
      vi.stubGlobal("fetch", fetchMock);
      const { getCanonicalFinishPrinting } = await loadScryfallModule();
      const selected = await getCanonicalFinishPrinting(seedshipOracle, []);
      expect(fetchMock).toHaveBeenCalledWith(__SCRYFALL_PRINTINGS_SINGLETONS_URL__);
      if (matches) {
        expect([selected?.set, selected?.collector_number, selected?.id, selected?.frame])
          .toEqual(["eoe", "204", seedshipId, frame]);
        expect("frame" in selected!).toBe(frame !== undefined);
      } else {
        expect(selected).toBeUndefined();
      }
    }
  });
});

describe("local Scryfall data authorities", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it("rejects malformed primary payloads, coalesces a valid retry, and preserves text fallback without URLs", async () => {
    const fetchMock = vi.fn()
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValueOnce(rejectedJsonResponse())
      .mockResolvedValueOnce(jsonResponse({}, 503))
      .mockResolvedValueOnce(jsonResponse(null))
      .mockResolvedValueOnce(jsonResponse([]))
      .mockResolvedValueOnce(jsonResponse({}))
      .mockResolvedValueOnce(jsonResponse({ bolt: { ...validCardEntry(), cmc: "1" } }))
      .mockResolvedValueOnce(jsonResponse({ "lightning bolt": validCardEntry() }));
    global.fetch = fetchMock;
    const { buildLocalSearchCard, loadScryfallData, resolveOracleIdSync } = await loadScryfallModule();

    for (let attempt = 0; attempt < 7; attempt++) {
      await expect(loadScryfallData()).resolves.toBeNull();
    }
    expect(resolveOracleIdSync("Lightning Bolt")).toBeNull();

    const first = loadScryfallData();
    const second = loadScryfallData();
    expect(second).toBe(first);
    await expect(first).resolves.toEqual({ "lightning bolt": validCardEntry() });
    await expect(loadScryfallData()).resolves.toEqual({ "lightning bolt": validCardEntry() });
    expect(resolveOracleIdSync("Lightning Bolt")).toBe("lightning-bolt");
    expect(buildLocalSearchCard({
      name: "Lightning Bolt",
      cmc: 1,
      colorIdentity: ["R"],
      legalities: {},
    }).image_uris).toBeUndefined();
    expect(fetchMock).toHaveBeenCalledTimes(8);
  });

  it("accepts omitted primary image URLs without publishing image data", async () => {
    global.fetch = vi.fn().mockResolvedValue(jsonResponse({
      "lightning bolt": { ...validCardEntry(), faces: [{}] },
    }));
    const { buildLocalSearchCard, loadScryfallData } = await loadScryfallModule();

    await expect(loadScryfallData()).resolves.not.toBeNull();
    expect(buildLocalSearchCard({
      name: "Lightning Bolt",
      cmc: 1,
      colorIdentity: ["R"],
      legalities: {},
    }).image_uris).toBeUndefined();
  });

  it.each([{ orientation: null }, { orientation: "diagonal" }, { orientation: 1 }, { orientation: [] }])("rejects an invalid face orientation $orientation at both data boundaries and accepts a retry", async ({ orientation }) => {
    const mod = await loadScryfallModule();
    const card = { ...validCardEntry(), faces: [{ normal: "https://img.example/front.jpg", orientation }] };
    const printing = { ...validPrintingEntry(), faces: [{ normal: "https://img.example/pin.jpg", orientation }] };
    global.fetch = vi.fn()
      .mockResolvedValueOnce(jsonResponse({ "lightning-bolt": card }))
      .mockResolvedValueOnce(jsonResponse({ "lightning-bolt": { ...card, faces: [{ normal: "https://img.example/front.jpg", orientation: "landscape" }] } }))
      .mockResolvedValueOnce(jsonResponse({ "lightning-bolt": [printing] }))
      .mockResolvedValueOnce(jsonResponse({ "lightning-bolt": [{ ...printing, faces: [{ normal: "https://img.example/pin.jpg", orientation: "portrait" }] }] }));
    await expect(mod.loadScryfallData()).resolves.toBeNull();
    expect(mod.isCardImageRotatedSync("lightning-bolt", "Lightning Bolt")).toBe(false);
    await expect(mod.loadScryfallData()).resolves.not.toBeNull();
    expect(mod.isCardImageRotatedSync("lightning-bolt", "Lightning Bolt")).toBe(true);
    await expect(mod.loadPrintingsData()).resolves.toBeNull();
    await expect(mod.loadPrintingsData()).resolves.not.toBeNull();
    const accepted = await mod.getCardPrintings("lightning-bolt");
    expect(mod.resolvePrintingImageUrl(accepted[0], 0, "normal", "lightning-bolt")).toBe("https://img.example/pin.jpg");
  });

  it("rejects malformed printings payloads and keeps a valid retry cached", async () => {
    const fetchMock = vi.fn()
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValueOnce(rejectedJsonResponse())
      .mockResolvedValueOnce(jsonResponse({}, 503))
      .mockResolvedValueOnce(jsonResponse(null))
      .mockResolvedValueOnce(jsonResponse([]))
      .mockResolvedValueOnce(jsonResponse({}))
      .mockResolvedValueOnce(jsonResponse({ "lightning-bolt": [] }))
      .mockResolvedValueOnce(jsonResponse({
        "lightning-bolt": [{ ...validPrintingEntry(), full_art: "false" }],
      }))
      .mockResolvedValueOnce(jsonResponse({ "lightning-bolt": [validPrintingEntry()] }));
    global.fetch = fetchMock;
    const { loadPrintingsData, resolvePrintingImageUrl } = await loadScryfallModule();

    for (let attempt = 0; attempt < 8; attempt++) {
      await expect(loadPrintingsData()).resolves.toBeNull();
    }

    const first = loadPrintingsData();
    const second = loadPrintingsData();
    expect(second).toBe(first);
    await expect(first).resolves.toEqual({ "lightning-bolt": [validPrintingEntry()] });
    expect(resolvePrintingImageUrl(validPrintingEntry(), 0, "normal", "lightning-bolt")).toBeNull();
    await expect(loadPrintingsData()).resolves.toEqual({ "lightning-bolt": [validPrintingEntry()] });
    expect(fetchMock).toHaveBeenCalledTimes(9);
  });
});

describe("scryfall-data admission shares equal entries", () => {
  const PINNACLE = "f3d48efa-910a-4872-a5b1-a353c5dbce99";
  const FIRE_ICE = "ae92942b-919c-4ea9-b693-85fcef765d5a";
  const BOLT = "4457ed35-7c10-48c8-9776-456485fdf070";
  const AMAJIG_FIRST = "03d38eac-5240-4ca3-bfc7-0ba2fecc2c93";
  const AMAJIG_LAST = "ee6abc45-daf8-4bb8-9788-0b08582e9ed7";
  const GOBLIN = "fa8ea5cd-b390-41a1-9a2a-11af1bc6bfd0";
  const MYSTIC_PEAK_NORMAL = "https://img.example/Mystic%20Peak.jpg";
  const BOLT_NORMAL = "https://img.example/Lightning%20Bolt.jpg";

  type RawMap = Record<string, Record<string, unknown>>;

  function images(name: string) {
    return {
      image_uris: {
        normal: `https://img.example/${encodeURIComponent(name)}.jpg`,
        art_crop: `https://img.example/${encodeURIComponent(name)}-art.jpg`,
      },
    };
  }

  // The real generator's output over a minimal oracle-cards input. The second
  // Everythingamajig (a real Unstable variant with its own Oracle id) comes after
  // the first, so the generator overwrites the shared name key with it while the
  // key keeps the first variant's position: that alias precedes its canonical key.
  let generatedText = "";
  beforeAll(() => {
    withTempDir((dir) => {
      const input = path.join(dir, "oracle-cards.json");
      const output = path.join(dir, "scryfall-data.json");
      writeFileSync(input, JSON.stringify([
        {
          oracle_id: AMAJIG_FIRST, layout: "normal", name: "Everythingamajig", mana_cost: "{5}", cmc: 5,
          type_line: "Artifact", colors: [], color_identity: [], keywords: [],
          image_uris: {
            normal: "https://img.example/Everythingamajig-first.jpg",
            art_crop: "https://img.example/Everythingamajig-first-art.jpg",
          },
        },
        {
          oracle_id: PINNACLE, layout: "modal_dfc", name: "Pinnacle Monk // Mystic Peak", cmc: 5,
          type_line: "Creature — Djinn Monk // Land", colors: ["R"], color_identity: ["R"], keywords: ["Prowess"],
          card_faces: [
            { name: "Pinnacle Monk", mana_cost: "{3}{R}{R}", type_line: "Creature — Djinn Monk", ...images("Pinnacle Monk") },
            { name: "Mystic Peak", mana_cost: "", type_line: "Land", ...images("Mystic Peak") },
          ],
        },
        {
          oracle_id: FIRE_ICE, layout: "split", name: "Fire // Ice", mana_cost: "{1}{R} // {1}{U}", cmc: 4,
          type_line: "Instant // Instant", colors: ["R", "U"], color_identity: ["R", "U"], keywords: [],
          ...images("Fire // Ice"),
          card_faces: [
            { name: "Fire", mana_cost: "{1}{R}", type_line: "Instant" },
            { name: "Ice", mana_cost: "{1}{U}", type_line: "Instant" },
          ],
        },
        {
          oracle_id: BOLT, layout: "normal", name: "Lightning Bolt", mana_cost: "{R}", cmc: 1,
          type_line: "Instant", colors: ["R"], color_identity: ["R"], keywords: [], ...images("Lightning Bolt"),
        },
        {
          oracle_id: AMAJIG_LAST, layout: "normal", name: "Everythingamajig", mana_cost: "{5}", cmc: 5,
          type_line: "Artifact", colors: [], color_identity: [], keywords: [],
          image_uris: {
            normal: "https://img.example/Everythingamajig-last.jpg",
            art_crop: "https://img.example/Everythingamajig-last-art.jpg",
          },
        },
        {
          oracle_id: GOBLIN, layout: "token", name: "Goblin", type_line: "Token Creature — Goblin",
          oracle_text: "Haste", colors: ["R"], color_identity: ["R"], keywords: ["Haste"],
          power: "2", toughness: "1", ...images("Goblin"),
        },
      ]));
      execFileSync("bash", [path.join(REPO_ROOT, "scripts/gen-scryfall-images.sh")], {
        cwd: REPO_ROOT,
        env: { ...process.env, SCRYFALL_ORACLE_FILE: input, SCRYFALL_IMAGES_OUTPUT: output },
        stdio: "pipe",
      });
      generatedText = readFileSync(output, "utf8");
    });
  });

  afterEach(() => vi.unstubAllGlobals());

  /** A fresh parse of the generated asset: every key holds its own objects. */
  function freshPayload(): RawMap {
    return JSON.parse(generatedText) as RawMap;
  }

  async function loadHeld(payload: RawMap) {
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue(heldJsonResponse(payload)));
    const mod = await loadScryfallModule();
    const data = await mod.loadScryfallData();
    return { mod, data };
  }

  it("points every alias at its own Oracle's entry, in place, for every key shape the generator emits", async () => {
    const raw = freshPayload();
    const keys = Object.keys(raw);
    expect(keys).toEqual(expect.arrayContaining([
      PINNACLE, "pinnacle monk", "pinnacle monk // mystic peak", FIRE_ICE, "fire", "fire // ice",
      BOLT, "lightning bolt", AMAJIG_FIRST, AMAJIG_LAST, "everythingamajig", "token:goblin",
    ]));
    expect(keys.indexOf("everythingamajig")).toBeLessThan(keys.indexOf(AMAJIG_LAST));
    expect(raw["pinnacle monk"]).not.toBe(raw[PINNACLE]);

    const { data } = await loadHeld(raw);

    expect(data).toBe(raw);
    expect(data!["pinnacle monk"]).toBe(data![PINNACLE]);
    expect(data!["pinnacle monk // mystic peak"]).toBe(data![PINNACLE]);
    expect(data!.fire).toBe(data![FIRE_ICE]);
    expect(data!["fire // ice"]).toBe(data![FIRE_ICE]);
    expect(data!["lightning bolt"]).toBe(data![BOLT]);
    expect(data!.everythingamajig).toBe(data![AMAJIG_LAST]);
    expect(data!.everythingamajig).not.toBe(data![AMAJIG_FIRST]);
    expect(data![AMAJIG_FIRST]).not.toBe(data![AMAJIG_LAST]);
    const equalGroups = new Set(Object.values(freshPayload()).map((entry) => JSON.stringify(entry)));
    expect(new Set(Object.values(data!)).size).toBe(equalGroups.size);
    expect(JSON.stringify(data)).toBe(JSON.stringify(freshPayload()));
  });

  it("keeps an alias that differs from its canonical entry in one leaf or in key order", async () => {
    // No printed card's generated entry has either shape (the generator writes
    // one `$entry` per card and emits it under every key); the nearest printed
    // cards are Lightning Bolt and Fire // Ice. This guards the comparator.
    const raw = freshPayload();
    const bolt = raw["lightning bolt"] as { faces: Record<string, unknown>[] };
    const otherArt = "https://img.example/Lightning%20Bolt-other-art.jpg";
    raw["lightning bolt"] = { ...bolt, faces: [{ ...bolt.faces[0], art_crop: otherArt }] };
    const { oracle_id: fireOracle, ...fireRest } = raw.fire;
    raw.fire = { ...fireRest, oracle_id: fireOracle };
    const fireKeys = Object.keys(raw.fire);
    expect(fireKeys.at(-1)).toBe("oracle_id");

    const { data } = await loadHeld(raw);

    expect(data!["pinnacle monk"]).toBe(data![PINNACLE]);
    expect(data!["lightning bolt"]).not.toBe(data![BOLT]);
    expect(data!["lightning bolt"].faces[0].art_crop).toBe(otherArt);
    expect(data!.fire).not.toBe(data![FIRE_ICE]);
    expect(Object.keys(data!.fire)).toEqual(fireKeys);
  });

  it("answers every lookup over shared entries with each key's own content", async () => {
    const raw = freshPayload();
    const { mod } = await loadHeld(raw);

    expect(mod.resolveOracleIdSync("Pinnacle Monk")).toBe(PINNACLE);
    expect(mod.resolveOracleIdSync("Pinnacle Monk // Mystic Peak")).toBe(PINNACLE);
    expect(mod.resolveOracleIdSync("Fire//Ice")).toBe(FIRE_ICE);
    // Six printed cards share this name, so no card text says which Oracle the
    // bare name means: the payload's own choice (the generator's last write) is
    // preserved.
    expect(mod.resolveOracleIdSync("Everythingamajig")).toBe(freshPayload().everythingamajig.oracle_id);
    expect(mod.resolveOracleIdSync("Everythingamajig")).toBe(AMAJIG_LAST);
    expect(mod.resolveFaceIndexSync(PINNACLE, "Mystic Peak")).toBe(1);
    expect(mod.resolveAlternateCardFaceSync("Pinnacle Monk")).toEqual({ name: "Mystic Peak", faceIndex: 1, side: "back" });
    expect(mod.isCardImageRotatedSync(FIRE_ICE, "Fire // Ice", 0)).toBe(true);
    expect(mod.isCardImageRotatedSync(BOLT, "Lightning Bolt", 0)).toBe(false);
    await expect(mod.fetchCardData("Pinnacle Monk")).resolves.toMatchObject({
      name: "Pinnacle Monk // Mystic Peak", mana_cost: "{3}{R}{R}", colors: ["R"], keywords: ["Prowess"],
    });
    expect((await mod.fetchCardImageAsset("Pinnacle Monk // Mystic Peak", 1, "normal")).src).toBe(MYSTIC_PEAK_NORMAL);
    expect((await mod.fetchCardImageAssetByOracleId(PINNACLE, "Mystic Peak", "normal")).src).toBe(MYSTIC_PEAK_NORMAL);
    expect(mod.buildLocalSearchCard({
      oracleId: BOLT, name: "Lightning Bolt", cmc: 1, colorIdentity: ["R"], legalities: {},
    }).image_uris?.normal).toBe(BOLT_NORMAL);
  });

  function ownerFetch(ownerPayload: unknown) {
    return vi.fn(async (input: RequestInfo | URL) => {
      const url = new URL(String(input), "http://localhost/");
      if (url.pathname === "/scryfall-data.json" && url.searchParams.has("phase-owner-art")) {
        return heldJsonResponse(ownerPayload);
      }
      if (url.pathname === "/scryfall-printings.json") return jsonResponse({}, 404);
      throw new Error(`Unexpected fetch: ${url.href}`);
    });
  }

  it("admits the owner reader's private snapshot through the same function", async () => {
    const rawOwner = freshPayload();
    const fetchMock = ownerFetch(rawOwner);
    vi.stubGlobal("fetch", fetchMock);
    const { createOwnerArtCatalogReader } = await loadScryfallModule();
    const reader = createOwnerArtCatalogReader();
    try {
      await reader.prepare({ cardName: "Pinnacle Monk", faceIndex: 0, offline: false });

      expect(rawOwner["pinnacle monk"]).toBe(rawOwner[PINNACLE]);
      expect(rawOwner["lightning bolt"]).toBe(rawOwner[BOLT]);
      const authority = reader.read({ cardName: "Pinnacle Monk", faceName: "Mystic Peak", faceIndex: 0, offline: false });
      expect([authority.oracleId, authority.faceIndex]).toEqual([PINNACLE, 1]);
      const dataRequests = fetchMock.mock.calls
        .map(([input]) => new URL(String(input), "http://localhost/"))
        .filter((url) => url.pathname === "/scryfall-data.json");
      expect(dataRequests.length).toBeGreaterThan(0);
      expect(dataRequests.filter((url) => !url.searchParams.has("phase-owner-art"))).toEqual([]);
    } finally {
      reader.release();
    }
  });

  it("still rejects an invalid map on the owner reader's path", async () => {
    const raw = freshPayload();
    vi.stubGlobal("fetch", ownerFetch({ "lightning bolt": { ...raw["lightning bolt"], cmc: "1" } }));
    const { createOwnerArtCatalogReader } = await loadScryfallModule();
    const reader = createOwnerArtCatalogReader();
    try {
      await reader.prepare({ cardName: "Lightning Bolt", faceIndex: 0, offline: false });

      expect(reader.read({ cardName: "Lightning Bolt", faceIndex: 0, offline: false }).oracleId).toBeNull();
    } finally {
      reader.release();
    }
  });
});

describe("normalizeCardName", () => {
  it("strips set code brackets", async () => {
    const { normalizeCardName } = await loadScryfallModule();
    expect(normalizeCardName("Goblin Lackey [UZ]")).toBe("Goblin Lackey");
  });

  it("strips angle-bracket treatment tags", async () => {
    const { normalizeCardName } = await loadScryfallModule();
    expect(normalizeCardName("Abrade <retro>")).toBe("Abrade");
    expect(normalizeCardName("Kiki-Jiki, Mirror Breaker <timeshifted>")).toBe(
      "Kiki-Jiki, Mirror Breaker",
    );
  });

  it("strips collector numbers in angle brackets", async () => {
    const { normalizeCardName } = await loadScryfallModule();
    expect(normalizeCardName("Mountain <288>")).toBe("Mountain");
  });

  it("strips foil markers", async () => {
    const { normalizeCardName } = await loadScryfallModule();
    expect(normalizeCardName("Goblin Rabblemaster [PRM-BAB] (F)")).toBe(
      "Goblin Rabblemaster",
    );
  });

  it("strips combined decorators", async () => {
    const { normalizeCardName } = await loadScryfallModule();
    expect(
      normalizeCardName("Krenko, Mob Boss <retro> [RVR] (F)"),
    ).toBe("Krenko, Mob Boss");
  });

  it("leaves plain card names unchanged", async () => {
    const { normalizeCardName } = await loadScryfallModule();
    expect(normalizeCardName("Lightning Bolt")).toBe("Lightning Bolt");
  });
});

describe("scryfallLegalityKey", () => {
  it("uses Scryfall legality keys for constructed formats", async () => {
    const { scryfallLegalityKey } = await loadScryfallModule();

    expect(scryfallLegalityKey("Modern")).toBe("modern");
    expect(scryfallLegalityKey("Premodern")).toBe("premodern");
  });

  it("maps commander variants to Scryfall legality keys", async () => {
    const { scryfallLegalityKey } = await loadScryfallModule();

    expect(scryfallLegalityKey("Brawl")).toBe("standardbrawl");
    expect(scryfallLegalityKey("HistoricBrawl")).toBe("brawl");
    expect(scryfallLegalityKey("DuelCommander")).toBe("duel");
    expect(scryfallLegalityKey("PauperCommander")).toBe("paupercommander");
  });

  it("returns undefined for formats without a Scryfall legality key", async () => {
    const { scryfallLegalityKey } = await loadScryfallModule();

    expect(scryfallLegalityKey("TinyLeaders")).toBeUndefined();
    expect(scryfallLegalityKey("FreeForAll")).toBeUndefined();
    expect(scryfallLegalityKey("Archenemy")).toBeUndefined();
  });
});

describe("pickOldestPrinting", () => {
  it("picks the earliest release date and lowest collector number on ties", async () => {
    const { pickOldestPrinting } = await loadScryfallModule();
    const printings = [
      {
        id: "new",
        set: "neo",
        set_name: "Kamigawa: Neon Dynasty",
        collector_number: "10",
        released_at: "2022-02-11",
        border_color: "black",
        frame_effects: [],
        full_art: false,
        faces: [{ normal: "https://img.example/new.jpg", art_crop: "https://img.example/new-art.jpg" }],
      },
      {
        id: "old",
        set: "lea",
        set_name: "Limited Edition Alpha",
        collector_number: "2",
        released_at: "1993-08-05",
        border_color: "black",
        frame_effects: [],
        full_art: false,
        faces: [{ normal: "https://img.example/old.jpg", art_crop: "https://img.example/old-art.jpg" }],
      },
      {
        id: "same-day-later-cn",
        set: "lea",
        set_name: "Limited Edition Alpha",
        collector_number: "10",
        released_at: "1993-08-05",
        border_color: "black",
        frame_effects: [],
        full_art: false,
        faces: [{ normal: "https://img.example/same-day.jpg", art_crop: "https://img.example/same-day-art.jpg" }],
      },
    ];

    expect(pickOldestPrinting(printings).id).toBe("old");
  });
});

describe("fetchCardData", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it("returns card data from local JSON", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(
      makeLocalDataMap({
        "lightning bolt": { name: "Lightning Bolt" },
      }),
    );

    const { fetchCardData } = await loadScryfallModule();
    const card = await fetchCardData("Lightning Bolt");

    expect(card.name).toBe("Lightning Bolt");
    // Only the local data fetch — no API calls
    expect(global.fetch).toHaveBeenCalledTimes(1);
  });

  it("throws when card is not in local data (no API fallback)", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(makeEmptyCardDataMap());

    const { fetchCardData } = await loadScryfallModule();
    await expect(fetchCardData("Nonexistent Card")).rejects.toThrow(
      /not in local data/,
    );

    // Only the local data fetch — no API calls
    expect(global.fetch).toHaveBeenCalledTimes(1);
  });

  it("normalizes decorated names before local lookup", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(
      makeLocalDataMap({
        abrade: { name: "Abrade" },
      }),
    );

    const { fetchCardData } = await loadScryfallModule();
    const card = await fetchCardData("Abrade <retro>");

    expect(card.name).toBe("Abrade");
  });

  it("resolves ASCII names to diacritic local data keys (issue #1497)", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(
      makeLocalDataMap({
        "éomer of the riddermark": { name: "Éomer of the Riddermark", oracle_id: "eomer-oracle" },
      }),
    );

    const { resolveOracleIdSync, fetchCardImageUrl, loadScryfallData } = await loadScryfallModule();
    await loadScryfallData();
    expect(resolveOracleIdSync("Eomer of the Riddermark")).toBe("eomer-oracle");
    await expect(fetchCardImageUrl("Eomer of the Riddermark", 0)).resolves.toMatch(/^https?:\/\//);
  });
});

describe("fetchCardData — combined multi-face names", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  // A two-face card keyed the way the export does it: by front-face name and by
  // the spaced display name, but NOT by the glued combined form.
  function makeDfcDataMap(): Response {
    const dfc = {
      oracle_id: "peter-oracle",
      face_names: ["peter parker", "the amazing spider-man"],
      faces: [
        { normal: "https://img.example/peter-front.jpg", art_crop: "https://img.example/peter-front-art.jpg" },
        { normal: "https://img.example/peter-back.jpg", art_crop: "https://img.example/peter-back-art.jpg" },
      ],
      layout: "transform",
      name: "Peter Parker // The Amazing Spider-Man",
      mana_cost: "{1}{W}",
      cmc: 2,
      type_line: "Legendary Creature — Human Hero",
      colors: ["W"],
      color_identity: ["W"],
      keywords: [],
    };
    const map: Record<string, unknown> = {
      "peter parker": dfc,
      "peter parker // the amazing spider-man": dfc,
      // A single-faced card whose own printed name contains "//" (issue #4790).
      "sp//dr, piloted by peni": {
        oracle_id: "spdr-oracle",
        face_names: ["sp//dr, piloted by peni"],
        faces: [{ normal: "https://img.example/spdr.jpg", art_crop: "https://img.example/spdr-art.jpg" }],
        name: "SP//dr, Piloted by Peni",
        mana_cost: "{3}{W}{U}",
        cmc: 5,
        type_line: "Legendary Artifact Creature — Spider Hero",
        colors: ["W", "U"],
        color_identity: ["W", "U"],
        keywords: [],
      },
      "bonecrusher giant": {
        oracle_id: "bonecrusher-oracle",
        face_names: ["bonecrusher giant", "stomp"],
        faces: [
          { normal: "https://img.example/bonecrusher.jpg", art_crop: "https://img.example/bonecrusher-art.jpg" },
          { normal: "https://img.example/bonecrusher.jpg", art_crop: "https://img.example/bonecrusher-art.jpg" },
        ],
        layout: "adventure",
        name: "Bonecrusher Giant // Stomp",
        mana_cost: "{2}{R}",
        cmc: 3,
        type_line: "Creature — Giant",
        colors: ["R"],
        color_identity: ["R"],
        keywords: [],
      },
    };
    return new Response(JSON.stringify(map), {
      status: 200,
      headers: { "Content-Type": "application/json" },
    });
  }

  it("resolves a hand-typed glued double-faced name via the front face", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(makeDfcDataMap());

    const { fetchCardData } = await loadScryfallModule();
    const card = await fetchCardData("Peter Parker//The Amazing Spider-Man");

    expect(card.name).toBe("Peter Parker // The Amazing Spider-Man");
    expect(global.fetch).toHaveBeenCalledTimes(1);
  });

  it("resolves the canonical spaced double-faced name directly", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(makeDfcDataMap());

    const { fetchCardData } = await loadScryfallModule();
    const card = await fetchCardData("Peter Parker // The Amazing Spider-Man");

    expect(card.name).toBe("Peter Parker // The Amazing Spider-Man");
  });

  it("resolves_an_alternate_face_from_a_cube_front_face_name", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(makeDfcDataMap());

    const { loadScryfallData, resolveAlternateCardFaceSync } = await loadScryfallModule();
    expect(resolveAlternateCardFaceSync("Peter Parker")).toBeUndefined();
    await loadScryfallData();

    expect(resolveAlternateCardFaceSync("Peter Parker")).toEqual({
      name: "The Amazing Spider-Man",
      faceIndex: 1,
      side: "back",
    });
  });

  it("does not mis-split a single-faced card whose name contains \"//\" (issue #4790)", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(makeDfcDataMap());

    const { fetchCardData, resolveAlternateCardFaceSync } = await loadScryfallModule();
    const card = await fetchCardData("SP//dr, Piloted by Peni");

    // Its own name is a primary key, so the exact match wins before any split.
    expect(card.name).toBe("SP//dr, Piloted by Peni");
    expect(card.type_line).toContain("Spider Hero");
    expect(resolveAlternateCardFaceSync("SP//dr, Piloted by Peni")).toBeNull();
  });

  it("does_not_treat_adventure_components_as_physical_card_faces", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(makeDfcDataMap());

    const { loadScryfallData, resolveAlternateCardFaceSync } = await loadScryfallModule();
    await loadScryfallData();

    expect(resolveAlternateCardFaceSync("Bonecrusher Giant")).toBeNull();
  });
});

describe("fetchCardData — names containing a bare slash", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  // "Summon: Choco/Mog" is a single-faced card whose printed name contains a
  // bare "/", keyed the way the export does it: by its own printed name only.
  // "Revival" is a split card keyed by its front face, whose entry carries the
  // full composite `name` — the same convention `makeDfcDataMap` uses above.
  function makeSlashDataMap(): Response {
    const map: Record<string, unknown> = {
      "summon: choco/mog": {
        oracle_id: "choco-oracle",
        face_names: ["summon: choco/mog"],
        faces: [
          { normal: "https://img.example/choco.jpg", art_crop: "https://img.example/choco-art.jpg" },
        ],
        name: "Summon: Choco/Mog",
        mana_cost: "{2}{R}",
        cmc: 3,
        type_line: "Enchantment Creature — Saga Bird Moogle",
        colors: ["R"],
        color_identity: ["R"],
        keywords: [],
      },
      revival: {
        oracle_id: "revival-oracle",
        face_names: ["revival", "revenge"],
        faces: [
          { normal: "https://img.example/revival.jpg", art_crop: "https://img.example/revival-art.jpg" },
          { normal: "https://img.example/revenge.jpg", art_crop: "https://img.example/revenge-art.jpg" },
        ],
        layout: "split",
        name: "Revival // Revenge",
        mana_cost: "{1}{W}",
        cmc: 2,
        type_line: "Sorcery",
        colors: ["W"],
        color_identity: ["W"],
        keywords: [],
      },
    };
    return new Response(JSON.stringify(map), {
      status: 200,
      headers: { "Content-Type": "application/json" },
    });
  }

  it("resolves the legacy spaced spelling of a bare-slash name to the printed name", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(makeSlashDataMap());

    const { fetchCardData } = await loadScryfallModule();
    const card = await fetchCardData("Summon: Choco // Mog");

    expect(card.name).toBe("Summon: Choco/Mog");
  });

  it("resolves a single-slash split-card name via the front face", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(makeSlashDataMap());

    const { fetchCardData } = await loadScryfallModule();
    const card = await fetchCardData("Revival/Revenge");

    expect(card.name).toBe("Revival // Revenge");
  });

  it("resolves the exact bare-slash printed name directly", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(makeSlashDataMap());

    const { fetchCardData } = await loadScryfallModule();
    const card = await fetchCardData("Summon: Choco/Mog");

    expect(card.name).toBe("Summon: Choco/Mog");
  });

  it("rejects a front-segment-only name that is not itself a card", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(makeSlashDataMap());

    const { fetchCardData } = await loadScryfallModule();
    await expect(fetchCardData("Summon: Choco")).rejects.toThrow(/not in local data/);
  });
});

describe("manaSymbolSourceUrl", () => {
  it.each([
    ["W/U", "WU"],
    ["W/U/P", "WUP"],
    ["2/G", "2G"],
    ["∞", "INFINITY"],
    ["½", "HALF"],
    ["1000000", "1000000"],
  ])("maps %s to the exact Scryfall filename %s", async (shard, filename) => {
    const { manaSymbolSourceUrl } = await loadScryfallModule();

    expect(manaSymbolSourceUrl(shard)).toBe(
      `https://svgs.scryfall.io/card-symbols/${filename}.svg`,
    );
  });
});

describe("fetchCardImageUrl", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it("returns image URL from local data", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(
      makeLocalDataMap({
        "lightning bolt": { name: "Lightning Bolt" },
      }),
    );

    const { fetchCardImageUrl } = await loadScryfallModule();
    const url = await fetchCardImageUrl("Lightning Bolt", 0, "normal");

    expect(url).toBe("https://img.example/Lightning%20Bolt.jpg");
    expect(global.fetch).toHaveBeenCalledTimes(1);
  });

  it.each([false, true])("falls back from Scryfall's placeholder with finish metadata present = %s", async (metadata) => {
    const { entry, rows } = placeholderWarRoom();
    if (metadata) rows[1] = { ...rows[1], finishes: ["nonfoil"], promo_types: [], games: ["paper"] };
    const fetchMock = vi.fn(printingsFixtureFetch({ [WAR_ROOM_ORACLE]: rows }, (u) =>
      u === __SCRYFALL_DATA_URL__
        ? jsonResponse({ [WAR_ROOM_ORACLE]: entry, "war room": entry })
        : new Response(null, { status: 404 })));
    global.fetch = fetchMock;
    const [soc, cmm] = WAR_ROOM_ROWS;
    const cmmNormal = cmm.faces[0].normal;

    const {
      fetchCardImageAssetByOracleId,
      fetchCardImageUrl,
      getCardPrintings,
      hasAlternatePrintingsSync,
      printingsShardUrl,
    } = await loadScryfallModule();
    const url = await fetchCardImageUrl("War Room", 0, "normal");
    const oracleAsset = await fetchCardImageAssetByOracleId(WAR_ROOM_ORACLE, "War Room", "normal");

    expect(url).toBe(cmmNormal);
    expect(oracleAsset.src).toBe(cmmNormal);
    expect(hasAlternatePrintingsSync(WAR_ROOM_ORACLE)).toBe(true);
    const printings = await getCardPrintings(WAR_ROOM_ORACLE);
    expect(printings.map((printing) => printing.id)).toEqual([soc.id, cmm.id]);
    expect(printings[1].games).toEqual(metadata ? ["paper"] : undefined);
    expect(fetchMock.mock.calls.map(([input]) => String(input)))
      .toEqual([__SCRYFALL_DATA_URL__, printingsShardUrl("7")]);
  });

  it("resolves the canonical finish printing through the same placeholder fallback", async () => {
    const { entry, rows } = placeholderWarRoom();
    const fetchMock = vi.fn(printingsFixtureFetch({ [WAR_ROOM_ORACLE]: rows }, (u) =>
      u === __SCRYFALL_DATA_URL__
        ? jsonResponse({ [WAR_ROOM_ORACLE]: entry, "war room": entry })
        : new Response(null, { status: 404 })));
    global.fetch = fetchMock;

    const { getCanonicalFinishPrinting, printingsShardUrl } = await loadScryfallModule();
    const selected = await getCanonicalFinishPrinting(WAR_ROOM_ORACLE, rows);

    expect(selected?.id).toBe(WAR_ROOM_ROWS[1].id);
    expect(fetchMock.mock.calls.map(([input]) => String(input)))
      .toEqual([__SCRYFALL_DATA_URL__, printingsShardUrl("7")]);
    expect(fetchMock).not.toHaveBeenCalledWith(__SCRYFALL_PRINTINGS_SINGLETONS_URL__);
  });

  it("throws when card image is not in local data (no API fallback)", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(makeEmptyCardDataMap());

    const { fetchCardImageUrl } = await loadScryfallModule();
    await expect(
      fetchCardImageUrl("Nonexistent Card", 0, "normal"),
    ).rejects.toThrow(/not in local data/);

    expect(global.fetch).toHaveBeenCalledTimes(1);
  });

  it("normalizes decorated names for image lookup", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(
      makeLocalDataMap({
        mountain: { name: "Mountain" },
      }),
    );

    const { fetchCardImageUrl } = await loadScryfallModule();
    const url = await fetchCardImageUrl("Mountain <288>", 0, "art_crop");

    expect(url).toBe("https://img.example/Mountain-art.jpg");
  });
});

describe("fetchCardImageAssetByOracleId — reversible cards (issue #2031)", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it("resolves front-face art keyed by face oracle_id", async () => {
    const oracleId = "ea9709b6-4c37-4d5a-b04d-cd4c42e4f9dd";
    global.fetch = vi.fn().mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          [oracleId]: {
            oracle_id: oracleId,
            face_names: ["propaganda", "propaganda"],
            faces: [
              {
                normal: "https://img.example/propaganda-front.jpg",
                art_crop: "https://img.example/propaganda-front-art.jpg",
              },
              {
                normal: "https://img.example/propaganda-back.jpg",
                art_crop: "https://img.example/propaganda-back-art.jpg",
              },
            ],
            layout: "reversible_card",
            name: "Propaganda // Propaganda",
            mana_cost: "{2}{U}",
            cmc: 3,
            type_line: "Enchantment",
            colors: ["U"],
            color_identity: ["U"],
            keywords: [],
          },
        }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      ),
    );

    const { fetchCardImageAssetByOracleId } = await loadScryfallModule();
    const asset = await fetchCardImageAssetByOracleId(oracleId, "Propaganda", "normal");

    expect(asset.src).toBe("https://img.example/propaganda-front.jpg");
    expect(global.fetch).toHaveBeenCalledTimes(1);
  });
});

describe("card image rotation — landscape faces (issue #9502)", () => {
  const battleOracleId = "invasion-of-alara";
  const delverOracleId = "delver-of-secrets";
  const roomOracleId = "unholy-annex-ritual-chamber";
  const legacyRoomOracleId = "legacy-unholy-annex-ritual-chamber";
  const legacyAftermathOracleId = "legacy-commit-memory";
  const legacySplitOracleId = "legacy-fire-ice";

  type FixtureFace = { name: string; orientation?: "landscape" | "portrait" };

  /** A multi-face entry shaped exactly as `scripts/gen-scryfall-images.sh` emits it. */
  function multiFaceEntry(
    oracleId: string,
    layout: string,
    typeLine: string,
    faces: [FixtureFace, FixtureFace],
  ) {
    return {
      oracle_id: oracleId,
      name: faces.map((face) => face.name).join(" // "),
      face_names: faces.map((face) => face.name.toLowerCase()),
      faces: faces.map((face) => ({
        normal: `https://img.example/${encodeURIComponent(face.name)}.jpg`,
        art_crop: `https://img.example/${encodeURIComponent(face.name)}-art.jpg`,
        ...(face.orientation ? { orientation: face.orientation } : {}),
      })),
      layout,
      mana_cost: "",
      cmc: 0,
      type_line: typeLine,
      colors: [],
      color_identity: [],
      keywords: [],
    };
  }

  beforeEach(() => {
    vi.restoreAllMocks();
    global.fetch = vi.fn().mockResolvedValueOnce(jsonResponse({
      [battleOracleId]: multiFaceEntry(battleOracleId, "transform", "Battle — Siege // Sorcery", [
        { name: "Invasion of Alara", orientation: "landscape" },
        { name: "Awaken the Maelstrom", orientation: "portrait" },
      ]),
      [delverOracleId]: multiFaceEntry(
        delverOracleId,
        "transform",
        "Creature — Human Wizard // Creature — Human Insect",
        [
          { name: "Delver of Secrets", orientation: "portrait" },
          { name: "Insectile Aberration", orientation: "portrait" },
        ],
      ),
      [roomOracleId]: multiFaceEntry(roomOracleId, "split", "Enchantment — Room // Enchantment — Room", [
        { name: "Unholy Annex", orientation: "landscape" },
        { name: "Ritual Chamber", orientation: "landscape" },
      ]),
      // Data generated before per-face `orientation` existed.
      [legacyRoomOracleId]: multiFaceEntry(
        legacyRoomOracleId,
        "split",
        "Enchantment — Room // Enchantment — Room",
        [{ name: "Legacy Annex" }, { name: "Legacy Chamber" }],
      ),
      [legacyAftermathOracleId]: {
        ...multiFaceEntry(legacyAftermathOracleId, "split", "Instant // Sorcery", [
          { name: "Commit" },
          { name: "Memory" },
        ]),
        keywords: ["Aftermath"],
      },
      [legacySplitOracleId]: multiFaceEntry(legacySplitOracleId, "split", "Instant // Instant", [
        { name: "Fire" },
        { name: "Ice" },
      ]),
    }));
  });

  it("rotates a battle's front face but keeps its portrait back face upright", async () => {
    const { fetchCardImageAssetByOracleId, isCardImageRotatedSync } = await loadScryfallModule();

    const front = await fetchCardImageAssetByOracleId(battleOracleId, "Invasion of Alara");
    const back = await fetchCardImageAssetByOracleId(battleOracleId, "Awaken the Maelstrom");

    expect(front.src).toBe("https://img.example/Invasion%20of%20Alara.jpg");
    expect(front.isRotated).toBe(true);
    expect(back.src).toBe("https://img.example/Awaken%20the%20Maelstrom.jpg");
    expect(back.isRotated).toBe(false);
    expect(isCardImageRotatedSync(battleOracleId, "Invasion of Alara", 0)).toBe(true);
    expect(isCardImageRotatedSync(battleOracleId, "Awaken the Maelstrom", 1)).toBe(false);
  });

  it("keeps both faces of an ordinary transform card upright", async () => {
    const { fetchCardImageAssetByOracleId, isCardImageRotatedSync } = await loadScryfallModule();

    const front = await fetchCardImageAssetByOracleId(delverOracleId, "Delver of Secrets");
    const back = await fetchCardImageAssetByOracleId(delverOracleId, "Insectile Aberration");

    expect(front.isRotated).toBe(false);
    expect(back.isRotated).toBe(false);
    expect(isCardImageRotatedSync(delverOracleId, "Delver of Secrets", 0)).toBe(false);
    expect(isCardImageRotatedSync(delverOracleId, "Insectile Aberration", 1)).toBe(false);
  });

  it("rotates every half of a split layout, including a Room's second door", async () => {
    const { fetchCardImageAssetByOracleId, isCardImageRotatedSync } = await loadScryfallModule();

    const firstDoor = await fetchCardImageAssetByOracleId(roomOracleId, "Unholy Annex");
    const secondDoor = await fetchCardImageAssetByOracleId(roomOracleId, "Ritual Chamber");

    expect(firstDoor.isRotated).toBe(true);
    expect(secondDoor.isRotated).toBe(true);
    expect(isCardImageRotatedSync(roomOracleId, "Ritual Chamber", 1)).toBe(true);
  });

  it("falls back to the split layout when faces carry no orientation", async () => {
    const { fetchCardImageAssetByOracleId, isCardImageRotatedSync } = await loadScryfallModule();

    const secondDoor = await fetchCardImageAssetByOracleId(legacyRoomOracleId, "Legacy Chamber");

    expect(secondDoor.isRotated).toBe(true);
    expect(isCardImageRotatedSync(legacyRoomOracleId, "Legacy Annex", 0)).toBe(true);
  });

  it("falls back to upright faces for an Aftermath card while Fire // Ice and a Room still turn", async () => {
    const { fetchCardImageAssetByOracleId, isCardImageRotatedSync } = await loadScryfallModule();

    const commit = await fetchCardImageAssetByOracleId(legacyAftermathOracleId, "Commit");
    const memory = await fetchCardImageAssetByOracleId(legacyAftermathOracleId, "Memory");
    const ice = await fetchCardImageAssetByOracleId(legacySplitOracleId, "Ice");
    const secondDoor = await fetchCardImageAssetByOracleId(legacyRoomOracleId, "Legacy Chamber");

    expect(commit.isRotated).toBe(false);
    expect(memory.src).toBe("https://img.example/Memory.jpg");
    expect(memory.isRotated).toBe(false);
    expect(isCardImageRotatedSync(legacyAftermathOracleId, "Commit", 0)).toBe(false);
    expect(isCardImageRotatedSync(legacyAftermathOracleId, "Memory", 1)).toBe(false);
    expect(ice.isRotated).toBe(true);
    expect(isCardImageRotatedSync(legacySplitOracleId, "Fire", 0)).toBe(true);
    expect(secondDoor.isRotated).toBe(true);
  });

  it("uses the selected face, explicit portrait, and the same face-zero fallback as its URL", async () => {
    const mod = await loadScryfallModule();
    const mixed = multiFaceEntry("mixed", "split", "Instant // Sorcery", [
      { name: "First", orientation: "portrait" }, { name: "Second" },
    ]);
    global.fetch = vi.fn().mockResolvedValue(jsonResponse({ mixed, first: mixed }));
    const first = await mod.fetchCardImageAsset("First", 0);
    const second = await mod.fetchCardImageAsset("First", 1);
    const outOfRange = await mod.fetchCardImageAsset("First", 7);
    expect(first.src).toBe("https://img.example/First.jpg");
    expect(first.isRotated).toBe(false);
    expect(second.src).toBe("https://img.example/Second.jpg");
    expect(second.isRotated).toBe(true);
    expect(outOfRange.src).toBe(first.src);
    expect(outOfRange.isRotated).toBe(false);
    expect(mod.isCardImageRotatedSync("mixed", "First")).toBe(false);
    expect(mod.isCardImageRotatedSync("mixed", "First", 1)).toBe(true);
    expect(mod.isCardImageRotatedSync("mixed", "First", 7)).toBe(false);
    expect(mod.isCardImageRotatedSync("missing", "First", 1)).toBe(true);
    expect(mod.isCardImageRotatedSync("missing", "Missing", 1)).toBe(false);
    const unknownFace = await mod.fetchCardImageAssetByOracleId("mixed", "Missing Face");
    expect(unknownFace.src).toBe(first.src);
    expect(unknownFace.isRotated).toBe(false);
  });

  it("leaves an older transform face upright and accepts older printing faces", async () => {
    const mod = await loadScryfallModule();
    const delver = multiFaceEntry(delverOracle, "transform", "Creature — Human Wizard // Creature — Human Insect", [
      { name: "Delver of Secrets" },
      { name: "Insectile Aberration" },
    ]);
    const pin = {
      ...validPrintingEntry(),
      id: "11bf83bb-c95b-4b4f-9a56-ce7a1816307a",
      set: "isd",
      collector_number: "51",
      faces: [{ normal: "https://img.example/delver-pin.jpg" }],
    };
    global.fetch = vi.fn(printingsFixtureFetch({ [delverOracle]: [pin] }, (u) =>
      u === __SCRYFALL_DATA_URL__
        ? jsonResponse({ [delverOracle]: delver, "delver of secrets": delver })
        : new Response(null, { status: 404 })));
    const image = await mod.fetchCardImageAssetByOracleId(delverOracle, "Insectile Aberration");
    expect(image.src).toBe("https://img.example/Insectile%20Aberration.jpg");
    expect(image.isRotated).toBe(false);
    const printings = await mod.getCardPrintings(delverOracle);
    expect(printings).toHaveLength(1);
    expect(mod.resolvePrintingImageUrl(printings[0], 0, "normal", delverOracle)).toBe("https://img.example/delver-pin.jpg");
  });
});

describe("Scryfall generation scripts — face orientation (issue #9502)", () => {
  function scryfallFace(name: string, typeLine: string, withImages: boolean) {
    return {
      name,
      type_line: typeLine,
      ...(withImages
        ? {
            image_uris: {
              normal: `https://img.example/${encodeURIComponent(name)}.jpg`,
              art_crop: `https://img.example/${encodeURIComponent(name)}-art.jpg`,
            },
          }
        : {}),
    };
  }

  it("emits a landscape orientation only for battle faces and split layouts other than Aftermath", () => {
    withTempDir((dir) => {
      const input = path.join(dir, "oracle-cards.json");
      const output = path.join(dir, "scryfall-data.json");
      const sharedImages = {
        image_uris: {
          normal: "https://img.example/shared.jpg",
          art_crop: "https://img.example/shared-art.jpg",
        },
      };
      writeFileSync(
        input,
        JSON.stringify([
          {
            oracle_id: "battle",
            layout: "transform",
            name: "Invasion of Alara // Awaken the Maelstrom",
            type_line: "Battle — Siege // Sorcery",
            card_faces: [
              scryfallFace("Invasion of Alara", "Battle — Siege", true),
              scryfallFace("Awaken the Maelstrom", "Sorcery", true),
            ],
          },
          {
            oracle_id: "delver",
            layout: "transform",
            name: "Delver of Secrets // Insectile Aberration",
            type_line: "Creature — Human Wizard // Creature — Human Insect",
            card_faces: [
              scryfallFace("Delver of Secrets", "Creature — Human Wizard", true),
              scryfallFace("Insectile Aberration", "Creature — Human Insect", true),
            ],
          },
          // Aftermath cards share the `split` layout; only the card's keywords
          // set them apart from Fire // Ice.
          {
            oracle_id: "commit",
            layout: "split",
            name: "Commit // Memory",
            type_line: "Instant // Sorcery",
            keywords: ["Aftermath"],
            ...sharedImages,
            card_faces: [
              scryfallFace("Commit", "Instant", false),
              scryfallFace("Memory", "Sorcery", false),
            ],
          },
          {
            oracle_id: "insult-injury",
            layout: "split",
            name: "Insult // Injury",
            type_line: "Sorcery // Sorcery",
            keywords: ["Double", "Aftermath"],
            ...sharedImages,
            card_faces: [
              scryfallFace("Insult", "Sorcery", false),
              scryfallFace("Injury", "Sorcery", false),
            ],
          },
          {
            oracle_id: "fire-ice",
            layout: "split",
            name: "Fire // Ice",
            type_line: "Instant // Instant",
            keywords: [],
            ...sharedImages,
            card_faces: [
              scryfallFace("Fire", "Instant", false),
              scryfallFace("Ice", "Instant", false),
            ],
          },
          {
            oracle_id: "bolt",
            layout: "normal",
            name: "Lightning Bolt",
            type_line: "Instant",
            ...sharedImages,
          },
          {
            oracle_id: "room", layout: "split", name: "Unholy Annex // Ritual Chamber",
            type_line: "Enchantment — Room // Enchantment — Room", ...sharedImages,
            card_faces: [scryfallFace("Unholy Annex", "Enchantment — Room", false), scryfallFace("Ritual Chamber", "Enchantment — Room", false)],
          },
          {
            oracle_id: "mdfc", layout: "modal_dfc", name: "Pinnacle Monk // Mystic Peak",
            type_line: "Creature — Djinn Monk // Land",
            card_faces: [scryfallFace("Pinnacle Monk", "Creature — Djinn Monk", true), scryfallFace("Mystic Peak", "Land", true)],
          },
          { oracle_id: "battleborn", layout: "normal", name: "Battleborn Fixture", type_line: "Creature — Battleborn", ...sharedImages },
          { oracle_id: "single-battle", layout: "normal", name: "Synthetic Single Battle", type_line: "Battle — Siege", ...sharedImages },
          // Explicitly synthetic: real split records use card_faces and root images above.
          { oracle_id: "synthetic-split", layout: "split", name: "Synthetic Split", type_line: "Instant", ...sharedImages },
          { oracle_id: "token", layout: "token", name: "Saproling", type_line: "Token Creature — Saproling", ...sharedImages },
        ]),
      );

      execFileSync("bash", [path.join(REPO_ROOT, "scripts/gen-scryfall-images.sh")], {
        cwd: REPO_ROOT,
        env: {
          ...process.env,
          SCRYFALL_ORACLE_FILE: input,
          SCRYFALL_IMAGES_OUTPUT: output,
        },
        stdio: "pipe",
      });

      const generated = JSON.parse(readFileSync(output, "utf8"));
      const orientations = (oracleId: string) =>
        generated[oracleId].faces.map((face: { orientation: string }) => face.orientation);
      expect(orientations("battle")).toEqual(["landscape", "portrait"]);
      expect(orientations("delver")).toEqual(["portrait", "portrait"]);
      expect(orientations("commit")).toEqual(["portrait", "portrait"]);
      expect(orientations("insult-injury")).toEqual(["portrait", "portrait"]);
      expect(orientations("fire-ice")).toEqual(["landscape", "landscape"]);
      expect(orientations("bolt")).toEqual(["portrait"]);
      expect(orientations("room")).toEqual(["landscape", "landscape"]);
      expect(orientations("mdfc")).toEqual(["portrait", "portrait"]);
      expect(orientations("battleborn")).toEqual(["portrait"]);
      expect(orientations("single-battle")).toEqual(["landscape"]);
      expect(orientations("synthetic-split")).toEqual(["landscape"]);
      expect(orientations("token:saproling")).toEqual(["portrait"]);
      for (const id of ["commit", "room"]) {
        expect(generated[id].faces.map((face: { normal: string }) => face.normal)).toEqual([sharedImages.image_uris.normal, sharedImages.image_uris.normal]);
      }
      expect(generated.room.face_names).toEqual(["unholy annex", "ritual chamber"]);
      expect(generated["unholy annex"]).toEqual(generated.room);
      expect(generated["unholy annex // ritual chamber"]).toEqual(generated.room);
      expect(generated.battle.face_names).toEqual(["invasion of alara", "awaken the maelstrom"]);
      expect(generated["invasion of alara"]).toEqual(generated.battle);
    });
  });
});

function basicLandPrintingFixtures() {
  const catalog: {
    lands: Record<string, {
      choices: { scryfall_id: string; set: string; collector_number: string }[];
    }>;
  } = JSON.parse(readFileSync(
    path.join(REPO_ROOT, "crates/engine/data/basic-land-art-v1.json"),
    "utf8",
  ));
  return Object.entries(catalog.lands).flatMap(([oracle_id, { choices }]) =>
    choices.map(({ scryfall_id, set, collector_number }) => ({
      id: scryfall_id,
      oracle_id,
      set,
      set_name: "Fixture Set",
      collector_number,
      layout: "normal",
      released_at: "2024-01-01",
      border_color: "black",
      image_uris: {
        normal: `https://img.example/${scryfall_id}-normal.jpg`,
        art_crop: `https://img.example/${scryfall_id}-art.jpg`,
      },
    })),
  );
}

describe("Scryfall generation scripts — reversible cards (issue #2031)", () => {
  const oracleId = "ea9709b6-4c37-4d5a-b04d-cd4c42e4f9dd";

  it("keys image data by face oracle_id when reversible cards omit root oracle_id", () => {
    withTempDir((dir) => {
      const input = path.join(dir, "oracle-cards.json");
      const output = path.join(dir, "scryfall-data.json");
      writeFileSync(
        input,
        JSON.stringify([
          {
            layout: "reversible_card",
            name: "Propaganda // Propaganda",
            card_faces: [
              {
                oracle_id: oracleId,
                name: "Propaganda",
                mana_cost: "{2}{U}",
                cmc: 3,
                type_line: "Enchantment",
                colors: ["U"],
                color_identity: ["U"],
                keywords: ["Ward"],
                image_uris: {
                  normal: "https://img.example/front.jpg",
                  art_crop: "https://img.example/front-art.jpg",
                },
              },
              {
                oracle_id: oracleId,
                name: "Propaganda",
                image_uris: {
                  normal: "https://img.example/back.jpg",
                  art_crop: "https://img.example/back-art.jpg",
                },
              },
            ],
          },
        ]),
      );

      execFileSync("bash", [path.join(REPO_ROOT, "scripts/gen-scryfall-images.sh")], {
        cwd: REPO_ROOT,
        env: {
          ...process.env,
          SCRYFALL_ORACLE_FILE: input,
          SCRYFALL_IMAGES_OUTPUT: output,
        },
        stdio: "pipe",
      });

      const generated = JSON.parse(readFileSync(output, "utf8"));
      expect(generated[oracleId]).toMatchObject({
        oracle_id: oracleId,
        layout: "reversible_card",
        color_identity: ["U"],
        keywords: ["Ward"],
      });
      expect(generated[oracleId].faces[0].normal).toBe("https://img.example/front.jpg");
    });
  });

  it("groups printings by face oracle_id when reversible cards omit root oracle_id", () => {
    withTempDir((dir) => {
      const input = path.join(dir, "default-cards.json");
      const output = path.join(dir, "scryfall-printings.json");
      writeFileSync(
        input,
        JSON.stringify([
          ...basicLandPrintingFixtures(),
          {
            id: "old-printing",
            layout: "reversible_card",
            name: "Propaganda // Propaganda",
            set: "sld",
            set_name: "Secret Lair Drop",
            collector_number: "1",
            released_at: "2024-01-01",
            border_color: "borderless",
            full_art: false,
            card_faces: [
              {
                oracle_id: oracleId,
                image_uris: {
                  normal: "https://img.example/old-front.jpg",
                  art_crop: "https://img.example/old-front-art.jpg",
                },
              },
            ],
          },
          {
            id: "new-printing",
            layout: "reversible_card",
            name: "Propaganda // Propaganda",
            set: "sld",
            set_name: "Secret Lair Drop",
            collector_number: "2",
            released_at: "2025-01-01",
            border_color: "borderless",
            full_art: true,
            card_faces: [
              {
                oracle_id: oracleId,
                image_uris: {
                  normal: "https://img.example/new-front.jpg",
                  art_crop: "https://img.example/new-front-art.jpg",
                },
              },
            ],
          },
        ]),
      );

      execFileSync(printingsGeneratorBash(), [path.join(REPO_ROOT, "scripts/gen-scryfall-printings.sh")], {
        cwd: REPO_ROOT,
        env: {
          ...process.env,
          SCRYFALL_DEFAULT_CARDS_FILE: input,
          SCRYFALL_PRINTINGS_OUTPUT: output,
        },
        stdio: "pipe",
      });

      const generated = JSON.parse(readFileSync(output, "utf8"));
      expect(generated[oracleId]).toHaveLength(2);
      expect(generated[oracleId][0].id).toBe("new-printing");
      expect(generated[oracleId][1].id).toBe("old-printing");
    });
  }, 30_000);
});

// Real oracle ids: Pollen-Shield Hare // Hare Raising and Delver of Secrets //
// Insectile Aberration (MTGJSON scryfallOracleId).
const hareOracle = "3ef02f2b-b611-40c3-a1d5-8b34989643cf";
const delverOracle = "edd531b9-f615-4399-8c8c-1c5e18c4acbf";

const urls = (key: string) => ({
  normal: `https://img.example/${key}.jpg`,
  art_crop: `https://img.example/${key}-art.jpg`,
});

/** An adventure printing: Scryfall puts its single image on the card, and
 *  its `card_faces` carry no `image_uris`. */
const harePrinting = (id: string, released: string) => ({
  id,
  oracle_id: hareOracle,
  layout: "adventure",
  name: "Pollen-Shield Hare // Hare Raising",
  set: "woe",
  set_name: "Wilds of Eldraine",
  collector_number: id,
  released_at: released,
  border_color: "black",
  full_art: false,
  image_uris: urls(id),
  card_faces: [{ name: "Pollen-Shield Hare" }, { name: "Hare Raising" }],
});

/** A transform printing: each face carries its own image. The card-level
 *  `image_uris` is present only to pin that a face's own URL wins. */
const delverPrinting = (id: string, released: string) => ({
  id,
  oracle_id: delverOracle,
  layout: "transform",
  name: "Delver of Secrets // Insectile Aberration",
  set: "isd",
  set_name: "Innistrad",
  collector_number: id,
  released_at: released,
  border_color: "black",
  full_art: false,
  image_uris: urls(`${id}-card`),
  card_faces: [
    { name: "Delver of Secrets", image_uris: urls(`${id}-front`) },
    { name: "Insectile Aberration", image_uris: urls(`${id}-back`) },
  ],
});

describe("Scryfall generation scripts — printings face images (#10899)", () => {
  it("gives every face of a one-image printing that printing's card image, and keeps per-face images", () => {
    withTempDir((dir) => {
      const input = path.join(dir, "default-cards.json");
      const output = path.join(dir, "scryfall-printings.json");
      writeFileSync(
        input,
        JSON.stringify([
          ...basicLandPrintingFixtures(),
          harePrinting("hare-old", "2023-09-08"),
          harePrinting("hare-new", "2024-01-01"),
          delverPrinting("delver-old", "2011-09-30"),
          delverPrinting("delver-new", "2016-04-08"),
        ]),
      );

      execFileSync(printingsGeneratorBash(), [path.join(REPO_ROOT, "scripts/gen-scryfall-printings.sh")], {
        cwd: REPO_ROOT,
        env: {
          ...process.env,
          SCRYFALL_DEFAULT_CARDS_FILE: input,
          SCRYFALL_PRINTINGS_OUTPUT: output,
        },
        stdio: "pipe",
      });

      const generated = JSON.parse(readFileSync(output, "utf8"));
      const facesById = (oracle: string) =>
        Object.fromEntries(
          generated[oracle].map((printing: { id: string; faces: unknown[] }) => [
            printing.id,
            printing.faces,
          ]),
        );

      // Both faces of each Hare printing carry that printing's own card image.
      expect(facesById(hareOracle)).toEqual({
        "hare-new": [urls("hare-new"), urls("hare-new")],
        "hare-old": [urls("hare-old"), urls("hare-old")],
      });
      // Each Delver face keeps its own image over the card-level one.
      expect(facesById(delverOracle)).toEqual({
        "delver-new": [urls("delver-new-front"), urls("delver-new-back")],
        "delver-old": [urls("delver-old-front"), urls("delver-old-back")],
      });
    });
  }, 30_000);
});

describe("Scryfall generation scripts — per-oracle printings shards", () => {
  // Seedship Agrarian (EOE 204) has one printing, so it is in no shard and not
  // in the multiple-printing catalog.
  const seedshipOracle = "003d9c17-5d5c-469f-ad87-d78faf55e025";
  // No printed card has an uppercase oracle id; this hostile key pins that the
  // generator's jq `ascii_downcase` routes as the client's lowercase does.
  const delverUpper = delverOracle.toUpperCase();
  const family = (JSON.parse(readFileSync(path.join(REPO_ROOT, "data-files.json"), "utf8")) as string[])
    .map((fileName) => /^scryfall-printings-shard-([0-9a-f]+)\.json$/.exec(fileName)?.[1])
    .filter((prefix): prefix is string => prefix !== undefined);
  const width = family[0].length;
  const shardName = (prefix: string) => `scryfall-printings-shard-${prefix}.json`;
  const outputNames = ["scryfall-printings.json", "scryfall-printings-singletons.json", ...family.map(shardName)];

  const seedshipPrinting = {
    id: "2fc7946d-37b0-4dc8-9daa-8d2204d8e4d2",
    oracle_id: seedshipOracle,
    layout: "normal",
    name: "Seedship Agrarian",
    set: "eoe",
    set_name: "Edge of Eternities",
    collector_number: "204",
    released_at: "2025-08-01",
    border_color: "black",
    full_art: false,
    games: ["paper"],
    finishes: ["nonfoil", "foil"],
    image_uris: urls("seedship"),
  };

  function shardBulk(delverOracleId = delverUpper): unknown[] {
    return [
      ...basicLandPrintingFixtures(),
      harePrinting("hare-old", "2023-09-08"),
      harePrinting("hare-new", "2024-01-01"),
      { ...delverPrinting("delver-old", "2011-09-30"), oracle_id: delverOracleId },
      { ...delverPrinting("delver-new", "2016-04-08"), oracle_id: delverOracleId },
      seedshipPrinting,
    ];
  }

  // Static denylist of NAMED bash-4+ constructs in the printings generator. This
  // is a lint, not proof of bash 3.2 compatibility: it only flags the constructs
  // listed here. The behavioural 3.2 check is that every generator row in this
  // suite runs under `/bin/bash` (stock 3.2 on macOS) via printingsGeneratorBash().
  // Each entry carries a planted sample line so the guard proves it discriminates.
  const testV = /(?:\[\[?|\btest)\s+!?\s*-v\s/;
  const declFlag = /\b(?:declare|typeset|local)\s+(?:-[a-zA-Z]+\s+)*-[a-zA-Z]*[glu]/;
  const oneCharCase = /\$\{[A-Za-z_]\w*(?:\[[^\]]*\])?[\^,]/;
  const caseTerminator = /;;?&/;
  const autoFd = /(?<!\$)\{[A-Za-z_]\w*\}\s*[<>]/;
  const bash4Only: Array<{ name: string; pattern: RegExp; samples: string[] }> = [
    { name: "mapfile", pattern: /\bmapfile\b/, samples: ["mapfile -t lines < file"] },
    { name: "readarray", pattern: /\breadarray\b/, samples: ["readarray -t lines < file"] },
    { name: "associative array", pattern: /\b(?:declare|typeset|local)\s+-[a-zA-Z]*A/, samples: ["declare -A seen"] },
    { name: "nameref", pattern: /\b(?:declare|typeset|local)\s+-[a-zA-Z]*n/, samples: ["local -n ref=target"] },
    { name: "case modification", pattern: /\$\{[^}]*(?:,,|\^\^)[^}]*\}/, samples: ['echo "${name^^}"'] },
    { name: "negative array subscript", pattern: /\$\{[A-Za-z_]\w*\[-\d+\]\}/, samples: ['echo "${arr[-1]}"'] },
    { name: "|&", pattern: /\|&/, samples: ["cmd |& tee log"] },
    { name: "&>>", pattern: /&>>/, samples: ["cmd &>> log"] },
    { name: "coproc", pattern: /\bcoproc\b/, samples: ["coproc worker { cat; }"] },
    {
      name: "-v variable test",
      pattern: testV,
      samples: ["[[ -v MAYBE ]] && echo set", "test -v MAYBE", "if [ -v MAYBE ]; then", "[[ ! -v MAYBE ]]"],
    },
    {
      name: "declare/local/typeset -g -l -u",
      pattern: declFlag,
      samples: ["declare -g GLOBAL=1", "local -l lowered=$1", "typeset -u UPPER", "declare -r -g CONST=1"],
    },
    {
      name: "single-char case modification",
      pattern: oneCharCase,
      samples: ['echo "${name^}"', 'echo "${name,}"', 'echo "${arr[0]^}"'],
    },
    {
      name: "@ transformation operator",
      pattern: /\$\{[A-Za-z_]\w*(?:\[[^\]]*\])?@[QEPAaUuLKk]\}/,
      samples: ['echo "${name@Q}"', 'echo "${name@E}"', 'echo "${name@a}"'],
    },
    { name: "wait -n", pattern: /\bwait\s+-[a-zA-Z]*n/, samples: ["wait -n", "wait -fn"] },
    {
      name: "EPOCHREALTIME/EPOCHSECONDS/BASHPID",
      pattern: /\$\{?(?:EPOCHREALTIME|EPOCHSECONDS|BASHPID)\b/,
      samples: ['now="$EPOCHREALTIME"', 'now="${EPOCHSECONDS}"', 'echo "$BASHPID"'],
    },
    { name: ";;& / ;& case terminator", pattern: caseTerminator, samples: ["  a) echo a ;;&", "  a) echo a ;&"] },
    { name: "{name}> / {name}< automatic fd", pattern: autoFd, samples: ["exec {fd}> out.txt", "exec {fd}< in.txt"] },
    { name: "shopt globstar", pattern: /\bshopt\b[^\n]*\bglobstar\b/, samples: ["shopt -s globstar"] },
  ];
  const flagBash4Only = (code: string) =>
    bash4Only.filter(({ pattern }) => pattern.test(code)).map(({ name }) => name);

  it("flags every planted bash-4+ sample line (the denylist discriminates)", () => {
    for (const { name, samples } of bash4Only) {
      for (const sample of samples) {
        expect(flagBash4Only(sample), `sample for "${name}": ${sample}`).toContain(name);
      }
    }
  });

  it("does not flag benign bash 3.2 lines that resemble denylisted constructs", () => {
    const benign = [
      'echo "${name:-a,b}"',
      'echo "${HOME}>x"',
      'echo "${#arr[@]}"',
      "cmd && other",
      "local -r CONST=1",
      "declare -a list",
      "wait",
      "wait $pid",
      '[ -n "$x" ]',
      "[[ -z $x ]]",
      "case $x in a) echo a ;; esac",
    ];
    for (const line of benign) {
      expect(flagBash4Only(line), line).toEqual([]);
    }
  });

  it("has no named bash-4+ construct in the printings generator source", () => {
    const source = readFileSync(path.join(REPO_ROOT, "scripts/gen-scryfall-printings.sh"), "utf8");
    const code = source
      .split(/\r?\n/)
      .filter((line) => !/^\s*#/.test(line))
      .join("\n");
    expect(flagBash4Only(code)).toEqual([]);
  });

  function generate(dir: string, bulk: string, env: Record<string, string> = {}, cwd = REPO_ROOT) {
    const result = spawnSync(printingsGeneratorBash(), [path.join(REPO_ROOT, "scripts/gen-scryfall-printings.sh")], {
      cwd,
      env: {
        ...process.env,
        SCRYFALL_DEFAULT_CARDS_FILE: bulk,
        SCRYFALL_PRINTINGS_OUTPUT: path.join(dir, "scryfall-printings.json"),
        ...env,
      },
      encoding: "utf8",
      timeout: 25_000,
    });
    return { status: result.status, log: `${result.stdout}${result.stderr}`, stderr: result.stderr };
  }

  function generateFrom(dir: string, bulk: unknown[]) {
    const input = path.join(dir, "default-cards.json");
    writeFileSync(input, JSON.stringify(bulk));
    return generate(dir, input);
  }

  function readJson(file: string): Record<string, unknown[]> {
    return JSON.parse(readFileSync(file, "utf8"));
  }

  function snapshot(dir: string): Map<string, Buffer> {
    return new Map(outputNames.map((name) => [name, readFileSync(path.join(dir, name))]));
  }

  /** Each key in the shard its prefix names, each list equal to the catalog's, keys exactly the catalog's. */
  function expectPartition(dir: string) {
    const full = readJson(path.join(dir, "scryfall-printings.json"));
    const shardKeys: string[] = [];
    for (const prefix of family) {
      const shard = readJson(path.join(dir, shardName(prefix)));
      expect(shard).toBeTypeOf("object");
      for (const [key, list] of Object.entries(shard)) {
        expect(key.slice(0, width).toLowerCase()).toBe(prefix);
        expect(JSON.stringify(list)).toBe(JSON.stringify(full[key]));
        shardKeys.push(key);
      }
    }
    expect(shardKeys.length).toBeGreaterThan(0);
    expect(shardKeys.sort()).toEqual(Object.keys(full).sort());
    return full;
  }

  function stubCurl(dir: string) {
    const binDir = path.join(dir, "bin");
    mkdirSync(binDir);
    const marker = path.join(dir, "curl-invoked");
    const stubPath = path.join(binDir, "curl");
    writeFileSync(stubPath, `#!/usr/bin/env bash\ntouch "$CURL_MARKER"\nexit 1\n`);
    chmodSync(stubPath, 0o755);
    return {
      marker,
      env: {
        PATH: `${binDir}${path.delimiter}${process.env.PATH ?? ""}`,
        CURL_MARKER: marker,
      },
    };
  }

  it("emits the complete manifest family as a byte-equal partition of the full catalog", () => {
    withTempDir((dir) => {
      const result = generateFrom(dir, shardBulk());
      expect(result.status, result.log).toBe(0);

      const shardFiles = readdirSync(dir).filter((name) => name.startsWith("scryfall-printings-shard-"));
      expect(shardFiles.sort()).toEqual(family.map(shardName).sort());
      const full = expectPartition(dir);
      expect(Object.keys(full)).toContain(hareOracle);
      expect(full[seedshipOracle]).toBeUndefined();

      const populated = new Set(Object.keys(full).map((key) => key.slice(0, width).toLowerCase()));
      const empty = family.filter((prefix) => !populated.has(prefix));
      expect(empty).toEqual(["1", "2", "6", "7", "8", "9", "f"]);
      for (const prefix of empty) {
        expect(readJson(path.join(dir, shardName(prefix)))).toEqual({});
      }
    });
  }, 30_000);

  it("routes an uppercase oracle id to the shard of its lowercase prefix", () => {
    withTempDir((dir) => {
      const result = generateFrom(dir, shardBulk());
      expect(result.status, result.log).toBe(0);

      const shard = readJson(path.join(dir, shardName(delverOracle.slice(0, width))));
      expect(Object.keys(shard)).toEqual([delverUpper]);
      expect(shard[delverUpper]).toHaveLength(2);
    });
  }, 30_000);

  it("re-projects a mis-routed shard from the current catalog without the bulk source", () => {
    withTempDir((dir) => {
      expect(generateFrom(dir, shardBulk()).status).toBe(0);
      const before = snapshot(dir);
      const delverShard = shardName("e");
      const otherShard = shardName("4");
      const moved = readJson(path.join(dir, delverShard));
      const target = readJson(path.join(dir, otherShard));
      target[delverUpper] = moved[delverUpper];
      delete moved[delverUpper];
      writeFileSync(path.join(dir, delverShard), JSON.stringify(moved));
      writeFileSync(path.join(dir, otherShard), JSON.stringify(target));
      expect(readdirSync(dir).filter((name) => name.startsWith("scryfall-printings-shard-"))).toHaveLength(16);

      const curl = stubCurl(dir);
      const absentBulk = path.join(dir, "absent-bulk.json");
      const result = generate(dir, absentBulk, curl.env, dir);

      expect(result.status, result.log).toBe(0);
      expect(result.log).toContain("Projecting");
      expect(result.log).not.toContain("Skipping");
      expect(result.log).not.toContain("Generating");
      expect(existsSync(curl.marker)).toBe(false);
      expect(existsSync(absentBulk)).toBe(false);
      for (const [name, bytes] of before) {
        expect(readFileSync(path.join(dir, name)).equals(bytes), name).toBe(true);
      }
    });
  }, 30_000);

  it("re-projects a deleted shard from the current catalog without the bulk source", () => {
    withTempDir((dir) => {
      expect(generateFrom(dir, shardBulk()).status).toBe(0);
      const before = snapshot(dir);
      const deleted = shardName("3");
      expect(Object.keys(readJson(path.join(dir, deleted))).length).toBeGreaterThan(0);
      rmSync(path.join(dir, deleted));

      const curl = stubCurl(dir);
      const absentBulk = path.join(dir, "absent-bulk.json");
      const result = generate(dir, absentBulk, curl.env, dir);

      expect(result.status, result.log).toBe(0);
      expect(result.log).toContain("Projecting");
      expect(result.log).not.toContain("Skipping");
      expect(result.log).not.toContain("Generating");
      expect(existsSync(curl.marker)).toBe(false);
      expect(existsSync(absentBulk)).toBe(false);
      for (const [name, bytes] of before) {
        expect(readFileSync(path.join(dir, name)).equals(bytes), name).toBe(true);
      }
    });
  }, 30_000);

  it("fails and publishes nothing when a catalog key has no shard in data-files.json", () => {
    withTempDir((dir) => {
      // A corrupted real id (hostile input, not a card).
      const result = generateFrom(dir, shardBulk("zdd531b9-f615-4399-8c8c-1c5e18c4acbf"));
      expect(result.status).not.toBe(0);
      expect(result.stderr).toContain("has no shard in data-files.json");
      expect(readdirSync(dir)).toEqual(["default-cards.json"]);
    });
  }, 30_000);

  it("re-projects a full regeneration from the new candidate, not the replaced catalog", () => {
    withTempDir((dir) => {
      expect(generateFrom(dir, shardBulk()).status).toBe(0);
      const output = path.join(dir, "scryfall-printings.json");
      const legacy = Object.fromEntries(Object.entries(readJson(output)).map(([key, list]) => [
        key,
        list.map((printing) => {
          const { frame: _frame, ...rest } = printing as Record<string, unknown>;
          return rest;
        }),
      ]));
      writeFileSync(output, JSON.stringify(legacy));

      const result = generate(dir, path.join(dir, "default-cards.json"));
      expect(result.status, result.log).toBe(0);
      expect(result.log).toContain("Generating");
      expect(result.log).toContain("Projecting");
      expectPartition(dir);
      const delverRows = readJson(path.join(dir, shardName("e")))[delverUpper];
      expect(delverRows.length).toBeGreaterThan(0);
      for (const row of delverRows) {
        expect(Object.hasOwn(row as object, "frame")).toBe(true);
      }
    });
  }, 30_000);

  it("publishes no shards when the renderer validation fails", () => {
    withTempDir((dir) => {
      const bulk = shardBulk() as Array<{ image_uris?: Record<string, string> }>;
      delete bulk[0].image_uris!.normal;
      const result = generateFrom(dir, bulk);
      expect(result.status).not.toBe(0);
      expect(result.stderr).toContain("unusable faces[0].normal URL");
      expect(readdirSync(dir)).toEqual(["default-cards.json"]);
    });
  }, 30_000);

  it("skips when the catalog, singletons and every shard are current", () => {
    withTempDir((dir) => {
      expect(generateFrom(dir, shardBulk()).status).toBe(0);
      const before = snapshot(dir);
      const unreadable = path.join(dir, "unreadable-bulk.json");
      writeFileSync(unreadable, "invalid JSON");

      const result = generate(dir, unreadable);
      expect(result.status, result.log).toBe(0);
      expect(result.log).toContain("Skipping generation");
      expect(before.size).toBe(18);
      for (const [name, bytes] of before) {
        expect(readFileSync(path.join(dir, name)).equals(bytes), name).toBe(true);
      }
    });
  }, 30_000);
});

describe("shard family building blocks", () => {
  // Real oracle id (MTGJSON scryfallOracleId) of Lightning Bolt; `delverOracle`
  // above is Delver of Secrets // Insectile Aberration.
  const BOLT = "4457ed35-7c10-48c8-9776-456485fdf070";
  const manifest = JSON.parse(readFileSync(path.join(REPO_ROOT, "data-files.json"), "utf8")) as string[];
  const localeShardFile = /^scryfall-images\.v2\.[a-z]{2}\.shard-/;

  it("keys an oracle id at any width, with the printings key delegating at the printings width", () => {
    expect(oracleShardKey(BOLT, 1)).toBe("4");
    expect(oracleShardKey(BOLT, 2)).toBe("44");
    expect(oracleShardKey(BOLT.toUpperCase(), 2)).toBe("44");
    for (const id of [BOLT, delverOracle.toUpperCase(), "", "-", "zdd531b9-f615-4399-8c8c-1c5e18c4acbf"]) {
      expect(printingsShardKey(id)).toBe(oracleShardKey(id, __SCRYFALL_PRINTINGS_SHARD_PREFIX_WIDTH__));
    }
    expect(oracleShardKey(delverOracle.toUpperCase(), 1)).toBe("e");
    expect(oracleShardKey("", 1)).toBeNull();
    expect(oracleShardKey("-", 1)).toBeNull();
    expect(oracleShardKey("zdd531b9-f615-4399-8c8c-1c5e18c4acbf", 1)).toBeNull();
    expect(oracleShardKey("4", 2)).toBeNull();
  });

  it("enumerates a family's prefixes and accepts only a complete family of one width", () => {
    const width1 = shardFamilyPrefixes(1);
    const width2 = shardFamilyPrefixes(2);
    expect(width1).toEqual(["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "a", "b", "c", "d", "e", "f"]);
    expect(width2).toHaveLength(256);
    expect(width2[0]).toBe("00");
    expect(width2[255]).toBe("ff");
    expect([...width2].sort()).toEqual(width2);

    expect(shardFamilyWidth([...width1].reverse())).toBe(1);
    expect(shardFamilyWidth(width2)).toBe(2);

    expect(shardFamilyWidth(width1.filter((prefix) => prefix !== "a"))).toBeNull();
    expect(shardFamilyWidth([...width1, "a"])).toBeNull();
    expect(shardFamilyWidth([...width1, "00"])).toBeNull();
    expect(shardFamilyWidth([])).toBeNull();
    expect(shardFamilyWidth(width1.map((prefix) => (prefix === "a" ? "A" : prefix)))).toBeNull();
  });

  it("derives each family's width from data-files.json and refuses an incomplete family", () => {
    const contentLocales = manifest.flatMap((f) => /^card-data\.([a-z]{2})\.json$/.exec(f)?.[1] ?? []).sort();
    expect(contentLocales.length).toBeGreaterThan(0);
    expect(printingsShardFamilyWidth(manifest)).toBe(__SCRYFALL_PRINTINGS_SHARD_PREFIX_WIDTH__);
    expect(localeArtShardFamilies(manifest)).toEqual({
      locales: contentLocales,
      width: __SCRYFALL_IMAGES_LOCALE_SHARD_PREFIX_WIDTH__,
    });

    expect(localeArtShardFamilies(manifest.filter((f) => f !== "scryfall-images.v2.de.shard-a.json"))).toBeNull();
    expect(printingsShardFamilyWidth(manifest.filter((f) => f !== "scryfall-printings-shard-a.json"))).toBeNull();
    const zhAtWidth2 = manifest
      .filter((f) => !f.startsWith("scryfall-images.v2.zh.shard-"))
      .concat(shardFamilyPrefixes(2).map((p) => `scryfall-images.v2.zh.shard-${p}.json`));
    expect(localeArtShardFamilies(zhAtWidth2)).toBeNull();
    // Without the locale shards (a whole-map name present): no locale family, while the printings family stays complete.
    const withoutLocaleShards = manifest.filter((f) => !localeShardFile.test(f)).concat(["scryfall-images.v2.de.json"]);
    expect(localeArtShardFamilies(withoutLocaleShards)).toBeNull();
    expect(printingsShardFamilyWidth(withoutLocaleShards)).toBe(__SCRYFALL_PRINTINGS_SHARD_PREFIX_WIDTH__);

    const everyLocaleAtWidth2 = ["de", "fr"].flatMap((l) =>
      shardFamilyPrefixes(2).map((p) => `scryfall-images.v2.${l}.shard-${p}.json`));
    expect(localeArtShardFamilies(everyLocaleAtWidth2)).toEqual({ locales: ["de", "fr"], width: 2 });
  });

  it("matches the test defines to data-files.json", () => {
    expect(__SCRYFALL_IMAGES_LOCALE_SHARD_URL_TEMPLATE__).toBe("/scryfall-images.v2.{lng}.shard-{prefix}.json");
    expect(localeArtShardFamilies(manifest)?.width).toBe(__SCRYFALL_IMAGES_LOCALE_SHARD_PREFIX_WIDTH__);
  });
});

describe("per-oracle printings shard loader", () => {
  // Real oracle ids (MTGJSON scryfallOracleId). Witness and Hare share shard
  // `3`; Bolt is in `4`; Wastes is in `0`, where single-printing Seedship
  // Agrarian is absent; Reaper King is in `7`, which this map leaves empty.
  const WITNESS = "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c";
  const BOLT = "4457ed35-7c10-48c8-9776-456485fdf070";
  const HARE = hareOracle;
  const WASTES = "05d24b0c-904a-46b6-b42a-96a4d91a0dd4";
  const SEEDSHIP = "003d9c17-5d5c-469f-ad87-d78faf55e025";
  const REAPER_KING = "70034860-5198-421f-871d-7c1676337b6e";
  // Hostile: no printed card has an uppercase oracle id; stored uppercase here.
  const DELVER_UPPER = delverOracle.toUpperCase();

  const printing = (id: string, set: string): PrintingEntry => ({ ...validPrintingEntry(), id, set });
  const w = [printing("witness-mh2", "mh2"), printing("witness-5dn", "5dn")];
  const b = [printing("bolt-2xm", "2xm"), printing("bolt-lea", "lea")];
  const h = [printing("hare-woe", "woe"), printing("hare-wot", "wot")];
  const wastes = [printing("wastes-ogw-183", "ogw"), printing("wastes-ogw-184", "ogw")];
  const d = [printing("delver-isd", "isd"), printing("delver-mid", "mid")];
  const catalog = { [WITNESS]: w, [BOLT]: b, [HARE]: h, [WASTES]: wastes, [DELVER_UPPER]: d };

  afterEach(() => vi.unstubAllGlobals());

  function stubCatalogFetch(map: Record<string, readonly unknown[]> = catalog) {
    const fetchMock = vi.fn(printingsFixtureFetch(map));
    vi.stubGlobal("fetch", fetchMock);
    return fetchMock;
  }

  const calledUrls = (fetchMock: ReturnType<typeof vi.fn>) => fetchMock.mock.calls.map(([url]) => String(url));

  it("returns an oracle's list from its shard and never fetches the full catalog", async () => {
    const fetchMock = stubCatalogFetch();
    const { loadOraclePrintings, printingsShardUrl } = await loadScryfallModule();

    await expect(loadOraclePrintings(WITNESS)).resolves.toEqual(w);
    expect(calledUrls(fetchMock)).toEqual([printingsShardUrl("3")]);
    expect(calledUrls(fetchMock)).not.toContain(__SCRYFALL_PRINTINGS_URL__);
  });

  it("neither reads nor refetches a resident full catalog", async () => {
    const fetchMock = stubCatalogFetch();
    const { loadOraclePrintings, loadPrintingsData, printingsShardUrl } = await loadScryfallModule();

    await expect(loadPrintingsData()).resolves.not.toBeNull();
    await expect(loadOraclePrintings(BOLT)).resolves.toEqual(b);
    expect(calledUrls(fetchMock)).toEqual([__SCRYFALL_PRINTINGS_URL__, printingsShardUrl("4")]);
  });

  it("loads a shard once for concurrent requests", async () => {
    const fetchMock = stubCatalogFetch();
    const { loadOraclePrintings, printingsShardKey: shardKey } = await loadScryfallModule();
    expect(shardKey(HARE)).toBe(shardKey(WITNESS));

    const results = await Promise.all([
      loadOraclePrintings(HARE),
      loadOraclePrintings(WITNESS),
      loadOraclePrintings(WITNESS),
    ]);
    expect(results).toEqual([h, w, w]);
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("retains requested lists, including [] for an oracle its loaded shard lacks", async () => {
    const fetchMock = stubCatalogFetch();
    const { loadOraclePrintings, printingsShardUrl } = await loadScryfallModule();

    await expect(loadOraclePrintings(SEEDSHIP)).resolves.toEqual([]);
    expect(calledUrls(fetchMock)).toEqual([printingsShardUrl("0")]);
    await expect(loadOraclePrintings(WITNESS)).resolves.toEqual(w);
    expect(fetchMock).toHaveBeenCalledTimes(2);

    await expect(loadOraclePrintings(SEEDSHIP)).resolves.toEqual([]);
    await expect(loadOraclePrintings(WITNESS)).resolves.toEqual(w);
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("releases a parsed shard once its waiting callers have read it", async () => {
    const fetchMock = stubCatalogFetch();
    const { loadOraclePrintings, printingsShardUrl } = await loadScryfallModule();

    await expect(loadOraclePrintings(HARE)).resolves.toEqual(h);
    await expect(loadOraclePrintings(WITNESS)).resolves.toEqual(w);
    expect(calledUrls(fetchMock)).toEqual([printingsShardUrl("3"), printingsShardUrl("3")]);
  });

  it("runs at most two shard loads at once", async () => {
    const responders = new Map<string, () => void>();
    const fetchMock = vi.fn((url: string) => new Promise<Response>((resolve) => {
      responders.set(url, () => resolve(printingsFixtureResponse(catalog, url)!));
    }));
    vi.stubGlobal("fetch", fetchMock);
    const { loadOraclePrintings, printingsShardUrl } = await loadScryfallModule();

    const loads = [loadOraclePrintings(HARE), loadOraclePrintings(BOLT), loadOraclePrintings(DELVER_UPPER)];
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(calledUrls(fetchMock)).toEqual([printingsShardUrl("3"), printingsShardUrl("4")]);

    responders.get(printingsShardUrl("3"))!();
    await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(3));
    expect(calledUrls(fetchMock)[2]).toBe(printingsShardUrl("e"));
    responders.get(printingsShardUrl("4"))!();
    responders.get(printingsShardUrl("e"))!();
    await expect(Promise.all(loads)).resolves.toEqual([h, b, d]);
  });

  it("yields [] without retaining anything for a failed or invalid shard, and retries", async () => {
    const entry = validPrintingEntry();
    const fetchMock = vi.fn()
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValueOnce(rejectedJsonResponse())
      .mockResolvedValueOnce(jsonResponse({}, 503))
      .mockResolvedValueOnce(jsonResponse(null))
      .mockResolvedValueOnce(jsonResponse([]))
      .mockResolvedValueOnce(jsonResponse({ [BOLT]: [] }))
      .mockResolvedValueOnce(jsonResponse({ [BOLT]: [{ ...entry, full_art: "false" }] }))
      .mockResolvedValueOnce(jsonResponse({ [BOLT]: [entry], [HARE]: [entry] }))
      .mockResolvedValueOnce(jsonResponse({ [BOLT]: b }));
    vi.stubGlobal("fetch", fetchMock);
    const { loadOraclePrintings, printingsShardUrl } = await loadScryfallModule();

    for (let attempt = 1; attempt <= 8; attempt++) {
      await expect(loadOraclePrintings(BOLT)).resolves.toEqual([]);
      expect(fetchMock).toHaveBeenCalledTimes(attempt);
    }
    await expect(loadOraclePrintings(BOLT)).resolves.toEqual(b);
    await expect(loadOraclePrintings(BOLT)).resolves.toEqual(b);
    expect(fetchMock).toHaveBeenCalledTimes(9);
    expect(new Set(calledUrls(fetchMock))).toEqual(new Set([printingsShardUrl("4")]));
  });

  it("yields [] without retaining anything for a shard the server does not serve, and asks again", async () => {
    const fetchMock = vi.fn()
      .mockResolvedValueOnce(jsonResponse({}, 404))
      .mockResolvedValueOnce(jsonResponse({ [BOLT]: b }));
    vi.stubGlobal("fetch", fetchMock);
    const { loadOraclePrintings, printingsShardUrl } = await loadScryfallModule();

    await expect(loadOraclePrintings(BOLT)).resolves.toEqual([]);
    await expect(loadOraclePrintings(BOLT)).resolves.toEqual(b);
    expect(calledUrls(fetchMock)).toEqual([printingsShardUrl("4"), printingsShardUrl("4")]);
  });

  it("treats an empty shard as valid, not as a failure", async () => {
    const fetchMock = stubCatalogFetch();
    const { loadOraclePrintings, printingsShardUrl } = await loadScryfallModule();

    await expect(loadOraclePrintings(REAPER_KING)).resolves.toEqual([]);
    await expect(loadOraclePrintings(REAPER_KING)).resolves.toEqual([]);
    expect(calledUrls(fetchMock)).toEqual([printingsShardUrl("7")]);
  });

  it("fetches nothing for an id no shard can hold, and looks up the exact requested key", async () => {
    const fetchMock = stubCatalogFetch();
    const { loadOraclePrintings, printingsShardUrl } = await loadScryfallModule();

    for (const id of ["", "zdd531b9-f615-4399-8c8c-1c5e18c4acbf", "-"]) {
      await expect(loadOraclePrintings(id)).resolves.toEqual([]);
    }
    expect(fetchMock).not.toHaveBeenCalled();

    await expect(loadOraclePrintings("constructor")).resolves.toEqual([]);
    expect(calledUrls(fetchMock)).toEqual([printingsShardUrl("c")]);

    await expect(loadOraclePrintings(DELVER_UPPER)).resolves.toEqual(d);
    expect(calledUrls(fetchMock)[1]).toBe(printingsShardUrl("e"));
    // Exact-key lookup, as `residentOraclePrintings` does.
    await expect(loadOraclePrintings(delverOracle)).resolves.toEqual([]);
  });

  it("serves one printings map as the full catalog and as every family shard", async () => {
    const prefixes = Array.from({ length: 16 }, (_, i) => i.toString(16));
    expect(printingsFixtureBody(catalog, "scryfall-printings.json", 1)).toBe(catalog);

    const union: Record<string, unknown> = {};
    for (const prefix of prefixes) {
      const shard = printingsFixtureBody(catalog, `scryfall-printings-shard-${prefix}.json`, 1) as Record<string, unknown>;
      for (const key of Object.keys(shard)) expect(printingsShardKey(key, 1)).toBe(prefix);
      Object.assign(union, shard);
    }
    expect(union).toEqual(catalog);
    expect(Object.keys(printingsFixtureBody(catalog, "scryfall-printings-shard-3.json", 1) as object).sort())
      .toEqual([HARE, WITNESS].sort());

    for (const fileName of ["scryfall-data.json", "scryfall-printings-shard-g.json", "scryfall-printings-shard-00.json"]) {
      expect(printingsFixtureBody(catalog, fileName, 1)).toBeUndefined();
    }
    const fakeKey = { "lightning-bolt": b };
    expect(() => printingsFixtureBody(fakeKey, "scryfall-printings.json", 1)).toThrow(/has no shard/);
    expect(() => printingsFixtureBody(fakeKey, "scryfall-printings-shard-3.json", 1)).toThrow(/has no shard/);

    // Width-generic: at width 2 the family is the 256 two-digit prefixes.
    for (let i = 0; i < 256; i++) {
      const fileName = `scryfall-printings-shard-${i.toString(16).padStart(2, "0")}.json`;
      expect(printingsFixtureBody(catalog, fileName, 2)).toBeDefined();
    }
    expect(printingsFixtureBody(catalog, "scryfall-printings-shard-30.json", 2)).toEqual({ [WITNESS]: w });
    expect(printingsFixtureBody(catalog, "scryfall-printings-shard-3.json", 2)).toBeUndefined();

    const { printingsShardUrl } = await loadScryfallModule();
    const response = printingsFixtureResponse(catalog, printingsShardUrl("3"));
    await expect(response!.json()).resolves.toEqual(printingsFixtureBody(catalog, "scryfall-printings-shard-3.json", 1));
    const manifest = JSON.parse(readFileSync(path.join(REPO_ROOT, "data-files.json"), "utf8")) as string[];
    expect(printingsFixtureWidth(manifest)).toBe(__SCRYFALL_PRINTINGS_SHARD_PREFIX_WIDTH__);
  });

  it("keeps the shard key module and the printings fixture importable outside a Vite build", () => {
    const servicesDir = path.join(REPO_ROOT, "client/src/services");
    const helper = readFileSync(path.join(servicesDir, "__tests__/printingsFixture.ts"), "utf8");
    const keyModule = readFileSync(path.join(servicesDir, "printingsShard.ts"), "utf8");
    const specifiers = (source: string) =>
      [...source.matchAll(/\bfrom\s+["']([^"']+)["']|\bimport\s*\(\s*["']([^"']+)["']|^\s*import\s+["']([^"']+)["']/gm)]
        .map((match) => match[1] ?? match[2] ?? match[3]);

    expect(specifiers(helper)).toEqual(["../printingsShard.ts"]);
    expect(specifiers(keyModule)).toEqual([]);
    expect(helper).not.toContain("__SCRYFALL_");
    const defineReads = keyModule.split("\n").filter((line) => line.includes("__SCRYFALL_")).map((line) => line.trim());
    expect(defineReads).toEqual([
      "declare const __SCRYFALL_PRINTINGS_SHARD_PREFIX_WIDTH__: number;",
      "declare const __SCRYFALL_IMAGES_LOCALE_SHARD_PREFIX_WIDTH__: number;",
      "return __SCRYFALL_PRINTINGS_SHARD_PREFIX_WIDTH__;",
      "return __SCRYFALL_IMAGES_LOCALE_SHARD_PREFIX_WIDTH__;",
    ]);
  });
});

describe("per-oracle printings accessor", () => {
  const witnessCatalog = { [WITNESS_ORACLE]: WITNESS_ROWS };

  afterEach(() => vi.unstubAllGlobals());

  const calledUrls = (fetchMock: { mock: { calls: unknown[][] } }) =>
    fetchMock.mock.calls.map(([url]) => String(url));

  function stubFetch(fallback?: (url: string) => Response | Promise<Response>) {
    const fetchMock = vi.fn(printingsFixtureFetch(witnessCatalog, fallback));
    vi.stubGlobal("fetch", fetchMock);
    return fetchMock;
  }

  // The client targets ES2020, which does not expose Promise.withResolvers.
  function deferred() {
    let resolve!: () => void;
    const promise = new Promise<void>((done) => {
      resolve = done;
    });
    return { promise, resolve };
  }

  it("reads a cold oracle from its shard alone, never the full catalog", async () => {
    const fetchMock = stubFetch();
    const { getCardPrintings, printingsShardUrl } = await loadScryfallModule();

    await expect(getCardPrintings(WITNESS_ORACLE)).resolves.toEqual(WITNESS_ROWS);
    expect(calledUrls(fetchMock)).toEqual([printingsShardUrl("3")]);
  });

  it("reads a resident full catalog without refetching it, and an oracle it lacks as [] without a shard", async () => {
    const fetchMock = stubFetch();
    const { getCardPrintings, loadPrintingsData } = await loadScryfallModule();

    await expect(loadPrintingsData()).resolves.not.toBeNull();
    await expect(getCardPrintings(WITNESS_ORACLE)).resolves.toEqual(WITNESS_ROWS);
    await expect(getCardPrintings(SEEDSHIP_ORACLE)).resolves.toEqual([]);
    expect(calledUrls(fetchMock)).toEqual([__SCRYFALL_PRINTINGS_URL__]);
  });

  it("never falls back to the full catalog when a shard fails, and retries the shard", async () => {
    const { getCardPrintings, printingsShardUrl } = await loadScryfallModule();
    let failShard = true;
    const served = printingsFixtureFetch(witnessCatalog);
    const fetchMock = vi.fn(async (url: string) => {
      if (failShard && url === printingsShardUrl("3")) {
        failShard = false;
        return new Response(null, { status: 503 });
      }
      return served(url);
    });
    vi.stubGlobal("fetch", fetchMock);

    await expect(getCardPrintings(WITNESS_ORACLE)).resolves.toEqual([]);
    await expect(getCardPrintings(WITNESS_ORACLE)).resolves.toEqual(WITNESS_ROWS);
    expect(calledUrls(fetchMock)).toEqual([printingsShardUrl("3"), printingsShardUrl("3")]);
    expect(calledUrls(fetchMock)).not.toContain(__SCRYFALL_PRINTINGS_URL__);
  });

  it("joins a full-catalog load already in flight instead of fetching the shard", async () => {
    const gate = deferred();
    const served = printingsFixtureFetch(witnessCatalog);
    const fetchMock = vi.fn(async (url: string) => {
      if (url === __SCRYFALL_PRINTINGS_URL__) await gate.promise;
      return served(url);
    });
    vi.stubGlobal("fetch", fetchMock);
    const { getCardPrintings, loadPrintingsData } = await loadScryfallModule();

    void loadPrintingsData();
    const read = getCardPrintings(WITNESS_ORACLE);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(calledUrls(fetchMock)).toEqual([__SCRYFALL_PRINTINGS_URL__]);

    gate.resolve();
    await expect(read).resolves.toEqual(WITNESS_ROWS);
    expect(calledUrls(fetchMock)).toEqual([__SCRYFALL_PRINTINGS_URL__]);
  });

  it("reads the shard when the joined full-catalog load fails", async () => {
    const served = printingsFixtureFetch(witnessCatalog);
    const fetchMock = vi.fn(async (url: string) =>
      url === __SCRYFALL_PRINTINGS_URL__ ? new Response(null, { status: 503 }) : served(url));
    vi.stubGlobal("fetch", fetchMock);
    const { getCardPrintings, loadPrintingsData, printingsShardUrl } = await loadScryfallModule();

    void loadPrintingsData();
    await expect(getCardPrintings(WITNESS_ORACLE)).resolves.toEqual(WITNESS_ROWS);
    expect(calledUrls(fetchMock)).toEqual([__SCRYFALL_PRINTINGS_URL__, printingsShardUrl("3")]);
  });

  it("answers the alternates predicate from the retained per-oracle list, and never loads", async () => {
    const fetchMock = stubFetch();
    const { hasAlternatePrintingsSync, loadOraclePrintings, printingsShardUrl } = await loadScryfallModule();

    expect(hasAlternatePrintingsSync(WITNESS_ORACLE)).toBe(false);
    expect(hasAlternatePrintingsSync(SEEDSHIP_ORACLE)).toBe(false);
    expect(fetchMock).not.toHaveBeenCalled();

    await loadOraclePrintings(WITNESS_ORACLE);
    await loadOraclePrintings(SEEDSHIP_ORACLE);
    expect(hasAlternatePrintingsSync(WITNESS_ORACLE)).toBe(true);
    expect(hasAlternatePrintingsSync(SEEDSHIP_ORACLE)).toBe(false);
    expect(calledUrls(fetchMock)).toEqual([printingsShardUrl("3"), printingsShardUrl("0")]);

    const residentFetch = stubFetch();
    const resident = await loadScryfallModule();
    await expect(resident.loadPrintingsData()).resolves.not.toBeNull();
    expect(resident.hasAlternatePrintingsSync(WITNESS_ORACLE)).toBe(true);
    expect(resident.hasAlternatePrintingsSync(SEEDSHIP_ORACLE)).toBe(false);
    expect(calledUrls(residentFetch)).toEqual([__SCRYFALL_PRINTINGS_URL__]);
  });

  it("makes the alternates predicate current as soon as the accessor settles", async () => {
    const fetchMock = stubFetch();
    const { getCardPrintings, hasAlternatePrintingsSync, printingsShardUrl } = await loadScryfallModule();

    await getCardPrintings(WITNESS_ORACLE);
    expect(hasAlternatePrintingsSync(WITNESS_ORACLE)).toBe(true);
    expect(calledUrls(fetchMock)).toEqual([printingsShardUrl("3")]);
  });
});

describe("shard family warm-up", () => {
  const FAMILY = Array.from({ length: 16 }, (_, i) => i.toString(16));
  const witnessCatalog = { [WITNESS_ORACLE]: WITNESS_ROWS };

  afterEach(() => vi.unstubAllGlobals());

  const calledUrls = (fetchMock: { mock: { calls: unknown[][] } }) =>
    fetchMock.mock.calls.map(([url]) => String(url));

  /**
   * Wraps each served response so a test can see how it was consumed: the body
   * is a stream that records its URL once read to the end, and `json`, `text`,
   * `arrayBuffer` and `blob` record the call and throw.
   */
  function drainRecorder() {
    const drained: string[] = [];
    const parsed: string[] = [];
    function wrap(url: string, response: Response): Response {
      const reader = response.body!.getReader();
      const stream = new ReadableStream<Uint8Array>({
        async pull(controller) {
          const { done, value } = await reader.read();
          if (done) {
            drained.push(url);
            controller.close();
          } else {
            controller.enqueue(value);
          }
        },
      });
      const wrapped = new Response(stream, { status: response.status });
      for (const method of ["json", "text", "arrayBuffer", "blob"] as const) {
        Object.defineProperty(wrapped, method, {
          value: () => {
            parsed.push(`${method} ${url}`);
            throw new Error(`parsed ${url}`);
          },
        });
      }
      return wrapped;
    }
    return { drained, parsed, wrap };
  }

  /** A fresh module whose fetch answers each family shard with `statusOf(key)`
   *  (200 serves the shard's fixture body) and anything else with 404. */
  async function loadWithShardStatuses(statusOf: (shardKey: string) => number) {
    const scryfall = await loadScryfallModule();
    const shardKeyOfUrl = new Map(FAMILY.map((key) => [scryfall.printingsShardUrl(key), key]));
    const fetchMock = vi.fn(async (url: string) => {
      const key = shardKeyOfUrl.get(url);
      const status = key === undefined ? 404 : statusOf(key);
      return status === 200 ? printingsFixtureResponse(witnessCatalog, url)! : new Response(null, { status });
    });
    vi.stubGlobal("fetch", fetchMock);
    return { ...scryfall, fetchMock };
  }

  it("reads every shard of the family to the end, parses and retains nothing, and runs once per tab", async () => {
    const recorder = drainRecorder();
    const fetchMock = vi.fn(async (url: string) => recorder.wrap(url, printingsFixtureResponse(witnessCatalog, url)!));
    vi.stubGlobal("fetch", fetchMock);
    const { getCardPrintings, hasAlternatePrintingsSync, isCardDataResident, printingsShardUrl, warmPrintingsShards } =
      await loadScryfallModule();
    const familyUrls = FAMILY.map(printingsShardUrl);

    await expect(warmPrintingsShards()).resolves.toBe("warmed");
    expect(calledUrls(fetchMock).sort()).toEqual(familyUrls);
    expect(calledUrls(fetchMock)).not.toContain(__SCRYFALL_PRINTINGS_URL__);
    expect([...recorder.drained].sort()).toEqual(familyUrls);
    expect(recorder.parsed).toEqual([]);
    expect(hasAlternatePrintingsSync(WITNESS_ORACLE)).toBe(false);
    expect(isCardDataResident()).toBe(false);

    await expect(warmPrintingsShards()).resolves.toBe("warmed");
    expect(fetchMock).toHaveBeenCalledTimes(16);

    // The warm-up retained no shard, so the accessor fetches its own (the
    // recorder makes that read's parse throw, so the call is what is asserted).
    await getCardPrintings(WITNESS_ORACLE);
    expect(calledUrls(fetchMock).slice(16)).toEqual([printingsShardUrl("3")]);
  });

  it("reports a transient shard failure as failed and retries the family on the next call", async () => {
    let unavailable: string | null = null;
    const fetchMock = vi.fn(async (url: string) =>
      url === unavailable ? new Response(null, { status: 503 }) : printingsFixtureResponse(witnessCatalog, url)!);
    vi.stubGlobal("fetch", fetchMock);
    const { printingsShardUrl, warmPrintingsShards } = await loadScryfallModule();
    unavailable = printingsShardUrl("a");

    await expect(warmPrintingsShards()).resolves.toBe("failed");
    expect(fetchMock).toHaveBeenCalledTimes(16);
    unavailable = null;
    await expect(warmPrintingsShards()).resolves.toBe("warmed");
    expect(fetchMock).toHaveBeenCalledTimes(32);
    await expect(warmPrintingsShards()).resolves.toBe("warmed");
    expect(fetchMock).toHaveBeenCalledTimes(32);

    const rejecting = vi.fn(async () => {
      throw new TypeError("Failed to fetch");
    });
    vi.stubGlobal("fetch", rejecting);
    const offline = await loadScryfallModule();
    await expect(offline.warmPrintingsShards()).resolves.toBe("failed");
    expect(rejecting).toHaveBeenCalledTimes(16);
  });

  it("reports a shard body that errors partway through the drain as failed, and retries the family on the next call", async () => {
    let erroring: string | null = null;
    const fetchMock = vi.fn(async (url: string) => {
      const served = printingsFixtureResponse(witnessCatalog, url)!;
      if (url !== erroring) return served;
      const reader = served.body!.getReader();
      let chunks = 0;
      const stream = new ReadableStream<Uint8Array>({
        async pull(controller) {
          if (chunks === 0) {
            const { done, value } = await reader.read();
            if (!done) {
              chunks += 1;
              controller.enqueue(value);
              return;
            }
          }
          controller.error(new TypeError("network error"));
        },
      });
      return new Response(stream, { status: 200 });
    });
    vi.stubGlobal("fetch", fetchMock);
    const { printingsShardUrl, warmPrintingsShards } = await loadScryfallModule();
    erroring = printingsShardUrl("a");

    await expect(warmPrintingsShards()).resolves.toBe("failed");
    expect(fetchMock).toHaveBeenCalledTimes(16);
    erroring = null;
    await expect(warmPrintingsShards()).resolves.toBe("warmed");
    expect(fetchMock).toHaveBeenCalledTimes(32);
  });

  it.each([404, 410, 403])("reports a family whose every shard answers %i as not served, and keeps that answer", async (status) => {
    const { fetchMock, getCardPrintings, printingsShardUrl, warmPrintingsShards } =
      await loadWithShardStatuses(() => status);

    await expect(warmPrintingsShards()).resolves.toBe("not-served");
    expect(fetchMock).toHaveBeenCalledTimes(16);
    await expect(warmPrintingsShards()).resolves.toBe("not-served");
    expect(fetchMock).toHaveBeenCalledTimes(16);

    // Online reads [] where the family is not served, as offline does.
    await expect(getCardPrintings(WITNESS_ORACLE)).resolves.toEqual([]);
    expect(calledUrls(fetchMock).slice(16)).toEqual([printingsShardUrl("3")]);
  });

  it.each([503, 500, 408, 429])("reports a family whose every shard answers %i as failed, and retries it", async (status) => {
    const { fetchMock, warmPrintingsShards } = await loadWithShardStatuses(() => status);

    await expect(warmPrintingsShards()).resolves.toBe("failed");
    expect(fetchMock).toHaveBeenCalledTimes(16);
    await expect(warmPrintingsShards()).resolves.toBe("failed");
    expect(fetchMock).toHaveBeenCalledTimes(32);
  });

  it("reports a family with unserved shards beside ok ones as not served, and keeps that answer", async () => {
    const { fetchMock, warmPrintingsShards } = await loadWithShardStatuses((key) => (key === "a" || key === "b" ? 404 : 200));

    await expect(warmPrintingsShards()).resolves.toBe("not-served");
    expect(fetchMock).toHaveBeenCalledTimes(16);
    await expect(warmPrintingsShards()).resolves.toBe("not-served");
    expect(fetchMock).toHaveBeenCalledTimes(16);
  });

  it("lets a transient failure outrank an unserved shard, and settles once it clears", async () => {
    let shardBStatus = 503;
    const { fetchMock, warmPrintingsShards } = await loadWithShardStatuses((key) =>
      key === "a" ? 404 : key === "b" ? shardBStatus : 200);

    await expect(warmPrintingsShards()).resolves.toBe("failed");
    expect(fetchMock).toHaveBeenCalledTimes(16);
    shardBStatus = 200;
    await expect(warmPrintingsShards()).resolves.toBe("not-served");
    expect(fetchMock).toHaveBeenCalledTimes(32);
    await expect(warmPrintingsShards()).resolves.toBe("not-served");
    expect(fetchMock).toHaveBeenCalledTimes(32);
  });

  it("drains every shard of a language's art family, parses nothing, and keeps each family's warm-up apart", async () => {
    const recorder = drainRecorder();
    const fetchMock = vi.fn(async (url: string) =>
      recorder.wrap(url, printingsFixtureResponse(witnessCatalog, url) ?? new Response("{}")));
    vi.stubGlobal("fetch", fetchMock);
    const { localeArtShardUrl, printingsShardUrl, warmLocaleArtShards, warmPrintingsShards } = await loadScryfallModule();
    const german = FAMILY.map((key) => localeArtShardUrl("de", key));
    expect(localeArtShardUrl("de", "a")).toBe("/scryfall-images.v2.de.shard-a.json");

    await expect(warmLocaleArtShards("de")).resolves.toBe("warmed");
    expect(calledUrls(fetchMock).sort()).toEqual([...german].sort());
    expect([...recorder.drained].sort()).toEqual([...german].sort());
    expect(recorder.parsed).toEqual([]);
    await expect(warmLocaleArtShards("de")).resolves.toBe("warmed");
    expect(fetchMock).toHaveBeenCalledTimes(16);

    await expect(warmPrintingsShards()).resolves.toBe("warmed");
    await expect(warmLocaleArtShards("fr")).resolves.toBe("warmed");
    expect(calledUrls(fetchMock).slice(16).sort()).toEqual(
      [...FAMILY.map(printingsShardUrl), ...FAMILY.map((key) => localeArtShardUrl("fr", key))].sort());
    await Promise.all([warmLocaleArtShards("de"), warmPrintingsShards(), warmLocaleArtShards("fr")]);
    expect(fetchMock).toHaveBeenCalledTimes(48);
  });

  it("keeps each language's warm-up outcome apart, retrying only the language that failed", async () => {
    const statusOf: Record<string, number> = { de: 503, es: 404, fr: 200 };
    const fetchMock = vi.fn(async (url: string) => {
      const lang = /scryfall-images\.v2\.(de|es|fr)\.shard-/.exec(url)?.[1];
      const status = lang === undefined ? 404 : statusOf[lang];
      return status === 200 ? new Response("{}") : new Response(null, { status });
    });
    vi.stubGlobal("fetch", fetchMock);
    const { localeArtShardUrl, warmLocaleArtShards } = await loadScryfallModule();
    const warmAll = () => Promise.all(["de", "es", "fr"].map(warmLocaleArtShards));

    await expect(warmAll()).resolves.toEqual(["failed", "not-served", "warmed"]);
    expect(fetchMock).toHaveBeenCalledTimes(48);
    statusOf.de = 200;
    await expect(warmAll()).resolves.toEqual(["warmed", "not-served", "warmed"]);
    expect(calledUrls(fetchMock).slice(48).sort()).toEqual(FAMILY.map((key) => localeArtShardUrl("de", key)).sort());
    await expect(warmAll()).resolves.toEqual(["warmed", "not-served", "warmed"]);
    expect(fetchMock).toHaveBeenCalledTimes(64);
  });

  it.each(["en", "pl"])("answers %s, a language without an art family, with not-served and no fetch, unlike a language with a family", async (lang) => {
    const fetchMock = vi.fn(async () => new Response("{}"));
    vi.stubGlobal("fetch", fetchMock);
    const { warmLocaleArtShards } = await loadScryfallModule();

    await expect(warmLocaleArtShards(lang)).resolves.toBe("not-served");
    expect(fetchMock).not.toHaveBeenCalled();
    await expect(warmLocaleArtShards("de")).resolves.toBe("warmed");
    expect(fetchMock).toHaveBeenCalledTimes(16);
  });
});

describe("Scryfall generation scripts — scheme layouts (Archenemy)", () => {
  // Real oracle_ids, sets, and collector numbers (Behold My Grandeur is an
  // OARC — API code oe01 — scheme; Behold the Power of Destruction sits at
  // DSC 328 inside the 328-367 scheme run). Image URLs are synthetic: only
  // their flow-through matters, matching the other suites in this file.
  const grandeurOracleId = "e59e0318-85ef-4e58-92d8-c0be1d0b6072";
  const destructionOracleId = "990cea79-6413-46fc-acfb-1a77638253c0";

  function schemeImagesFixture(
    name: string,
    oracleId: string,
    colorIdentity: string[],
  ) {
    return {
      oracle_id: oracleId,
      layout: "scheme",
      name,
      mana_cost: "",
      cmc: 0,
      type_line: "Scheme",
      colors: [],
      color_identity: colorIdentity,
      keywords: [],
      image_uris: {
        normal: `https://img.example/${encodeURIComponent(name)}.jpg`,
        art_crop: `https://img.example/${encodeURIComponent(name)}-art.jpg`,
      },
    };
  }

  it("keys scheme image data by oracle_id and name like any playable card", () => {
    withTempDir((dir) => {
      const input = path.join(dir, "oracle-cards.json");
      const output = path.join(dir, "scryfall-data.json");
      writeFileSync(
        input,
        JSON.stringify([
          schemeImagesFixture("Behold My Grandeur", grandeurOracleId, ["B", "R", "U"]),
          schemeImagesFixture("Behold the Power of Destruction", destructionOracleId, []),
          {
            oracle_id: "bolt",
            layout: "normal",
            name: "Lightning Bolt",
            type_line: "Instant",
            image_uris: {
              normal: "https://img.example/bolt.jpg",
              art_crop: "https://img.example/bolt-art.jpg",
            },
          },
          {
            oracle_id: "saproling",
            layout: "token",
            name: "Saproling",
            type_line: "Token Creature — Saproling",
            image_uris: {
              normal: "https://img.example/saproling.jpg",
              art_crop: "https://img.example/saproling-art.jpg",
            },
          },
        ]),
      );

      execFileSync("bash", [path.join(REPO_ROOT, "scripts/gen-scryfall-images.sh")], {
        cwd: REPO_ROOT,
        env: {
          ...process.env,
          SCRYFALL_ORACLE_FILE: input,
          SCRYFALL_IMAGES_OUTPUT: output,
        },
        stdio: "pipe",
      });

      const generated = JSON.parse(readFileSync(output, "utf8"));
      for (const [oracleId, name] of [
        [grandeurOracleId, "Behold My Grandeur"],
        [destructionOracleId, "Behold the Power of Destruction"],
      ] as const) {
        // Canonical path: the ArchenemyPanel resolves by printed_ref.oracle_id.
        expect(generated[oracleId].name).toBe(name);
        expect(generated[oracleId].layout).toBe("scheme");
        expect(generated[oracleId].faces).toHaveLength(1);
        expect(generated[oracleId].faces[0].orientation).toBe("portrait");
        expect(generated[oracleId].faces[0].normal).toContain("https://img.example/");
        // Legacy path: name-keyed like any playable card.
        expect(generated[name.toLowerCase()]).toEqual(generated[oracleId]);
      }
      // The playable stream and the token prefix are undisturbed.
      expect(generated["lightning bolt"].name).toBe("Lightning Bolt");
      expect(generated.saproling).toBeUndefined();
      expect(generated["token:saproling"].name).toBe("Saproling");
    });
  });

  it("groups scheme printings across sets newest-first", () => {
    withTempDir((dir) => {
      const input = path.join(dir, "default-cards.json");
      const output = path.join(dir, "scryfall-printings.json");
      const destructionImages = (tag: string) => ({
        normal: `https://img.example/destruction-${tag}.jpg`,
        art_crop: `https://img.example/destruction-${tag}-art.jpg`,
      });
      writeFileSync(
        input,
        JSON.stringify([
          ...basicLandPrintingFixtures(),
          {
            id: "c539d952-5c3d-4351-b682-db966348f862",
            oracle_id: destructionOracleId,
            layout: "scheme",
            name: "Behold the Power of Destruction",
            set: "dsc",
            set_name: "Duskmourn: House of Horror Commander",
            collector_number: "328",
            released_at: "2024-09-27",
            border_color: "black",
            full_art: false,
            image_uris: destructionImages("dsc"),
          },
          {
            id: "arch-printing",
            oracle_id: destructionOracleId,
            layout: "scheme",
            name: "Behold the Power of Destruction",
            set: "arch",
            set_name: "Archenemy",
            collector_number: "12",
            released_at: "2010-06-18",
            border_color: "black",
            full_art: false,
            image_uris: destructionImages("arch"),
          },
          {
            id: "bolt-printing",
            oracle_id: "bolt",
            layout: "normal",
            name: "Lightning Bolt",
            set: "lea",
            set_name: "Limited Edition Alpha",
            collector_number: "161",
            released_at: "1993-08-05",
            border_color: "black",
            full_art: false,
            image_uris: {
              normal: "https://img.example/bolt.jpg",
              art_crop: "https://img.example/bolt-art.jpg",
            },
          },
          {
            id: "saproling-printing",
            oracle_id: "saproling",
            layout: "token",
            name: "Saproling",
            set: "mmq",
            set_name: "Mercadian Masques",
            collector_number: "7",
            released_at: "1999-10-04",
            border_color: "black",
            full_art: false,
            image_uris: {
              normal: "https://img.example/saproling.jpg",
              art_crop: "https://img.example/saproling-art.jpg",
            },
          },
        ]),
      );

      execFileSync(printingsGeneratorBash(), [path.join(REPO_ROOT, "scripts/gen-scryfall-printings.sh")], {
        cwd: REPO_ROOT,
        env: {
          ...process.env,
          SCRYFALL_DEFAULT_CARDS_FILE: input,
          SCRYFALL_PRINTINGS_OUTPUT: output,
        },
        stdio: "pipe",
      });

      const generated = JSON.parse(readFileSync(output, "utf8"));
      expect(generated[destructionOracleId]).toHaveLength(2);
      expect(generated[destructionOracleId][0].set).toBe("dsc");
      expect(generated[destructionOracleId][0].collector_number).toBe("328");
      expect(generated[destructionOracleId][1].set).toBe("arch");
      // Single-artwork cards and tokens stay out of the printings map.
      expect(generated.bolt).toBeUndefined();
      expect(generated.saproling).toBeUndefined();
    });
  }, 30_000);
});

describe("Scryfall generation scripts — planar layouts (Planechase)", () => {
  // Real oracle_ids, sets, and collector numbers (Agyrem is an OHOP plane
  // reprinted in OPCA; Spatial Merging is a phenomenon — both share
  // Scryfall's `planar` layout). Image URLs are synthetic: only their
  // flow-through matters, matching the other suites in this file.
  const agyremOracleId = "38f84e55-049c-441e-b4e2-1e207ab5dbe5";
  const mergingOracleId = "aa166578-b13b-4adb-a78e-d5183e987112";

  function planarImagesFixture(
    name: string,
    oracleId: string,
    typeLine: string,
  ) {
    return {
      oracle_id: oracleId,
      layout: "planar",
      name,
      mana_cost: "",
      cmc: 0,
      type_line: typeLine,
      colors: [],
      color_identity: [],
      keywords: [],
      image_uris: {
        normal: `https://img.example/${encodeURIComponent(name)}.jpg`,
        art_crop: `https://img.example/${encodeURIComponent(name)}-art.jpg`,
      },
    };
  }

  it("keys planar image data by oracle_id and name like any playable card", () => {
    withTempDir((dir) => {
      const input = path.join(dir, "oracle-cards.json");
      const output = path.join(dir, "scryfall-data.json");
      writeFileSync(
        input,
        JSON.stringify([
          planarImagesFixture("Agyrem", agyremOracleId, "Plane — Ravnica"),
          planarImagesFixture("Spatial Merging", mergingOracleId, "Phenomenon"),
          {
            oracle_id: "bolt",
            layout: "normal",
            name: "Lightning Bolt",
            type_line: "Instant",
            image_uris: {
              normal: "https://img.example/bolt.jpg",
              art_crop: "https://img.example/bolt-art.jpg",
            },
          },
          {
            oracle_id: "saproling",
            layout: "token",
            name: "Saproling",
            type_line: "Token Creature — Saproling",
            image_uris: {
              normal: "https://img.example/saproling.jpg",
              art_crop: "https://img.example/saproling-art.jpg",
            },
          },
        ]),
      );

      execFileSync("bash", [path.join(REPO_ROOT, "scripts/gen-scryfall-images.sh")], {
        cwd: REPO_ROOT,
        env: {
          ...process.env,
          SCRYFALL_ORACLE_FILE: input,
          SCRYFALL_IMAGES_OUTPUT: output,
        },
        stdio: "pipe",
      });

      const generated = JSON.parse(readFileSync(output, "utf8"));
      for (const [oracleId, name] of [
        [agyremOracleId, "Agyrem"],
        [mergingOracleId, "Spatial Merging"],
      ] as const) {
        // Canonical path: the PlanechasePanel resolves by printed_ref.oracle_id.
        expect(generated[oracleId].name).toBe(name);
        expect(generated[oracleId].layout).toBe("planar");
        expect(generated[oracleId].faces).toHaveLength(1);
        expect(generated[oracleId].faces[0].orientation).toBe("portrait");
        expect(generated[oracleId].faces[0].normal).toContain("https://img.example/");
        // Legacy path: name-keyed like any playable card.
        expect(generated[name.toLowerCase()]).toEqual(generated[oracleId]);
      }
      // The playable stream and the token prefix are undisturbed.
      expect(generated["lightning bolt"].name).toBe("Lightning Bolt");
      expect(generated.saproling).toBeUndefined();
      expect(generated["token:saproling"].name).toBe("Saproling");
    });
  });

  it("groups planar printings across sets newest-first", () => {
    withTempDir((dir) => {
      const input = path.join(dir, "default-cards.json");
      const output = path.join(dir, "scryfall-printings.json");
      const agyremImages = (tag: string) => ({
        normal: `https://img.example/agyrem-${tag}.jpg`,
        art_crop: `https://img.example/agyrem-${tag}-art.jpg`,
      });
      writeFileSync(
        input,
        JSON.stringify([
          ...basicLandPrintingFixtures(),
          {
            id: "6caf8b21-1807-442c-a461-c89c7591df70",
            oracle_id: agyremOracleId,
            layout: "planar",
            name: "Agyrem",
            set: "opca",
            set_name: "Planechase Anthology Planes",
            collector_number: "11",
            released_at: "2016-11-25",
            border_color: "black",
            full_art: false,
            image_uris: agyremImages("opca"),
          },
          {
            id: "3d03025d-a53e-4bd4-9f21-1249d0af5bc2",
            oracle_id: agyremOracleId,
            layout: "planar",
            name: "Agyrem",
            set: "ohop",
            set_name: "Planechase Planes",
            collector_number: "3",
            released_at: "2009-09-04",
            border_color: "black",
            full_art: false,
            image_uris: agyremImages("ohop"),
          },
          {
            id: "bolt-printing",
            oracle_id: "bolt",
            layout: "normal",
            name: "Lightning Bolt",
            set: "lea",
            set_name: "Limited Edition Alpha",
            collector_number: "161",
            released_at: "1993-08-05",
            border_color: "black",
            full_art: false,
            image_uris: {
              normal: "https://img.example/bolt.jpg",
              art_crop: "https://img.example/bolt-art.jpg",
            },
          },
          {
            id: "saproling-printing",
            oracle_id: "saproling",
            layout: "token",
            name: "Saproling",
            set: "mmq",
            set_name: "Mercadian Masques",
            collector_number: "7",
            released_at: "1999-10-04",
            border_color: "black",
            full_art: false,
            image_uris: {
              normal: "https://img.example/saproling.jpg",
              art_crop: "https://img.example/saproling-art.jpg",
            },
          },
        ]),
      );

      execFileSync(printingsGeneratorBash(), [path.join(REPO_ROOT, "scripts/gen-scryfall-printings.sh")], {
        cwd: REPO_ROOT,
        env: {
          ...process.env,
          SCRYFALL_DEFAULT_CARDS_FILE: input,
          SCRYFALL_PRINTINGS_OUTPUT: output,
        },
        stdio: "pipe",
      });

      const generated = JSON.parse(readFileSync(output, "utf8"));
      expect(generated[agyremOracleId]).toHaveLength(2);
      expect(generated[agyremOracleId][0].set).toBe("opca");
      expect(generated[agyremOracleId][0].collector_number).toBe("11");
      expect(generated[agyremOracleId][1].set).toBe("ohop");
      // Single-artwork cards and tokens stay out of the printings map.
      expect(generated.bolt).toBeUndefined();
      expect(generated.saproling).toBeUndefined();
    });
  }, 30_000);
});
describe("fetchTokenImageUrl — ability-aware printing selection (issue #502)", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  // A Scryfall token-search response whose first hit is a vanilla 1/1 Human.
  function makeTokenSearchResponse(): Response {
    return new Response(
      JSON.stringify({
        data: [{
          name: "Human Token",
          keywords: [],
          image_uris: { normal: "https://img.example/vanilla-human.jpg" },
        }],
        total_cards: 1,
        has_more: false,
      }),
      { status: 200, headers: { "Content-Type": "application/json" } },
    );
  }

  function make404(): Response {
    return new Response("", { status: 404 });
  }

  // Decode every captured search URL's `q=` query string. The first fetch
  // call is always the local Scryfall-data load; search calls follow.
  function capturedQueries(fetchMock: ReturnType<typeof vi.fn>): string[] {
    return fetchMock.mock.calls
      .map((c) => String(c[0]))
      .filter((u) => u.includes("/cards/search?"))
      .map((u) => decodeURIComponent(new URL(u).searchParams.get("q") ?? ""));
  }

  it("Test 1 — a vanilla token query carries is:vanilla", async () => {
    const fetchMock = vi
      .fn()
      // Token-less local data map — forces the API path (no `token:human` key).
      .mockResolvedValueOnce(makeEmptyCardDataMap())
      .mockResolvedValue(makeTokenSearchResponse());
    global.fetch = fetchMock;

    const { fetchTokenImageUrl } = await loadScryfallModule();
    await fetchTokenImageUrl("Human", "normal", {
      power: 1,
      toughness: 1,
      colors: ["White"],
      subtypes: ["Human"],
      hasAbilities: false,
    });

    const queries = capturedQueries(fetchMock);
    expect(queries.length).toBeGreaterThan(0);
    expect(queries[0]).toContain("is:vanilla");
  });

  it("Test 2 — is:vanilla is added only when hasAbilities === false", async () => {
    // Each sub-case re-loads the module so the module-level `loadScryfallData`
    // cache is reset and the leading empty-card-data fetch is consumed afresh.

    // hasAbilities: false → query contains is:vanilla.
    {
      const { fetchTokenImageUrl } = await loadScryfallModule();
      const falseMock = vi
        .fn()
        .mockResolvedValueOnce(makeEmptyCardDataMap())
        .mockResolvedValue(makeTokenSearchResponse());
      global.fetch = falseMock;
      await fetchTokenImageUrl("Human", "normal", {
        power: 1, toughness: 1, colors: ["White"], subtypes: ["Human"],
        hasAbilities: false,
      });
      expect(capturedQueries(falseMock)[0]).toContain("is:vanilla");
    }

    // hasAbilities: true (e.g. a Spirit with flying) → NO is:vanilla.
    {
      const { fetchTokenImageUrl } = await loadScryfallModule();
      const trueMock = vi
        .fn()
        .mockResolvedValueOnce(makeEmptyCardDataMap())
        .mockResolvedValue(makeTokenSearchResponse());
      global.fetch = trueMock;
      await fetchTokenImageUrl("Spirit", "normal", {
        power: 1, toughness: 1, colors: ["White"], subtypes: ["Spirit"],
        hasAbilities: true,
      });
      const queries = capturedQueries(trueMock);
      expect(queries.length).toBeGreaterThan(0);
      for (const q of queries) {
        expect(q).not.toContain("is:vanilla");
      }
    }

    // hasAbilities omitted (preview / no-GameObject path) → NO is:vanilla.
    {
      const { fetchTokenImageUrl } = await loadScryfallModule();
      const undefMock = vi
        .fn()
        .mockResolvedValueOnce(makeEmptyCardDataMap())
        .mockResolvedValue(makeTokenSearchResponse());
      global.fetch = undefMock;
      await fetchTokenImageUrl("Human", "normal", {
        power: 1, toughness: 1, colors: ["White"], subtypes: ["Human"],
      });
      const queries = capturedQueries(undefMock);
      expect(queries.length).toBeGreaterThan(0);
      for (const q of queries) {
        expect(q).not.toContain("is:vanilla");
      }
    }
  });

  it("Test 3 — a vanilla-narrowed query resolves to a vanilla printing", async () => {
    global.fetch = vi
      .fn()
      .mockResolvedValueOnce(makeEmptyCardDataMap())
      .mockResolvedValue(makeTokenSearchResponse());

    const { fetchTokenImageUrl } = await loadScryfallModule();
    const url = await fetchTokenImageUrl("Human", "normal", {
      power: 1,
      toughness: 1,
      colors: ["White"],
      subtypes: ["Human"],
      hasAbilities: false,
    });

    expect(url).toBe("https://img.example/vanilla-human.jpg");
  });

  it("Test 4 — a 404 on the first is:vanilla rung advances to the next rung", async () => {
    global.fetch = vi
      .fn()
      .mockResolvedValueOnce(makeEmptyCardDataMap())
      // First (narrowest) is:vanilla rung 404s — an empty Scryfall search.
      .mockResolvedValueOnce(make404())
      // The next relaxed rung yields the vanilla hit.
      .mockResolvedValue(makeTokenSearchResponse());

    const { fetchTokenImageUrl } = await loadScryfallModule();
    const url = await fetchTokenImageUrl("Human", "normal", {
      power: 1,
      toughness: 1,
      colors: ["White"],
      subtypes: ["Human"],
      hasAbilities: false,
    });

    expect(url).toBe("https://img.example/vanilla-human.jpg");
  });
});

describe("fetchTokenImageUrl - printed-shape art selection", () => {
  const LOCAL_ART = "https://img.example/local-goblin.jpg";
  const REMOTE_ART = "https://img.example/remote-goblin.jpg";

  function makeTokenLocalMap(entry: Record<string, unknown>): Response {
    return new Response(
      JSON.stringify({
        "token:goblin": {
          oracle_id: "goblin-token",
          face_names: ["goblin"],
          faces: [{ normal: LOCAL_ART, art_crop: LOCAL_ART }],
          layout: "token",
          name: "Goblin",
          mana_cost: "",
          cmc: 0,
          type_line: "Token Creature — Goblin",
          oracle_text: null,
          colors: [],
          color_identity: [],
          keywords: [],
          power: null,
          toughness: null,
          ...entry,
        },
      }),
      { status: 200, headers: { "Content-Type": "application/json" } },
    );
  }

  function makeRemoteTokenHit(): Response {
    return new Response(
      JSON.stringify({
        data: [{
          name: "Goblin Token",
          image_uris: { normal: REMOTE_ART },
        }],
        total_cards: 1,
        has_more: false,
      }),
      { status: 200, headers: { "Content-Type": "application/json" } },
    );
  }

  function make404(): Response {
    return new Response("", { status: 404 });
  }

  function capturedQueries(fetchMock: ReturnType<typeof vi.fn>): string[] {
    return fetchMock.mock.calls
      .map((c) => String(c[0]))
      .filter((u) => u.includes("/cards/search?"))
      .map((u) => decodeURIComponent(new URL(u).searchParams.get("q") ?? ""));
  }

  it("serves the local hit when every filtered axis matches", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(
      makeTokenLocalMap({
        colors: ["R"],
        power: "1",
        toughness: "1",
      }),
    );

    const { fetchTokenImageUrl } = await loadScryfallModule();
    const url = await fetchTokenImageUrl("Goblin", "normal", {
      power: 1,
      toughness: 1,
      colors: ["Red"],
      subtypes: ["Goblin"],
      hasAbilities: false,
    });

    expect(url).toBe(LOCAL_ART);
    expect(global.fetch).toHaveBeenCalledTimes(1);
  });

  it.each([
    {
      label: "P/T mismatch (stored 2/1 haste Goblin vs requested 1/1)",
      entry: { colors: ["R"], power: "2", toughness: "1", keywords: ["Haste"], oracle_text: "Haste" },
      filters: { power: 1, toughness: 1, colors: ["Red"], subtypes: ["Goblin"], hasAbilities: false },
    },
    {
      label: "color mismatch (stored blue Spirit vs requested white)",
      entry: { colors: ["U"], power: "1", toughness: "1", keywords: ["Flying"], oracle_text: "Flying", type_line: "Token Creature — Spirit" },
      filters: { power: 1, toughness: 1, colors: ["White"], subtypes: ["Spirit"], hasAbilities: true, keywords: ["flying"] },
    },
    {
      label: "vanilla requested but stored printing has abilities",
      entry: { colors: ["W"], power: "2", toughness: "2", keywords: ["Protection"], oracle_text: "Protection from red", type_line: "Token Creature — Knight" },
      filters: { power: 2, toughness: 2, colors: ["White"], subtypes: ["Knight"], hasAbilities: false },
    },
    {
      label: "keyword mismatch (stored flying vs requested vigilance)",
      entry: { colors: ["W"], power: "1", toughness: "1", keywords: ["Flying"], oracle_text: "Flying", type_line: "Token Creature — Spirit" },
      filters: { power: 1, toughness: 1, colors: ["White"], subtypes: ["Spirit"], hasAbilities: true, keywords: ["vigilance"] },
    },
    {
      label: "subtype mismatch (stored Goblin vs requested Goblin Warrior)",
      entry: { colors: ["R"], power: "1", toughness: "1" },
      filters: { power: 1, toughness: 1, colors: ["Red"], subtypes: ["Goblin", "Warrior"], hasAbilities: false },
    },
    {
      label: "star P/T never serves a numeric request",
      entry: { colors: ["B"], power: "*", toughness: "*", type_line: "Token Creature — Zombie" },
      filters: { power: 2, toughness: 2, colors: ["Black"], subtypes: ["Zombie"], hasAbilities: false },
    },
  ])("falls through to the API on $label", async ({ entry, filters }) => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(makeTokenLocalMap(entry))
      .mockResolvedValue(makeRemoteTokenHit());
    global.fetch = fetchMock;

    const { fetchTokenImageUrl } = await loadScryfallModule();
    const url = await fetchTokenImageUrl("Goblin", "normal", filters);

    expect(url).toBe(REMOTE_ART);
    expect(capturedQueries(fetchMock).length).toBeGreaterThan(0);
  });

  it("serves the local hit when its keywords cover the requested set", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(
      makeTokenLocalMap({
        colors: ["W"],
        power: "1",
        toughness: "1",
        keywords: ["Flying", "First strike"],
        oracle_text: "Flying, first strike",
        type_line: "Token Creature — Spirit",
      }),
    );

    const { fetchTokenImageUrl } = await loadScryfallModule();
    const url = await fetchTokenImageUrl("Goblin", "normal", {
      power: 1,
      toughness: 1,
      colors: ["White"],
      subtypes: ["Spirit"],
      hasAbilities: true,
      keywords: ["flying"],
    });

    expect(url).toBe(LOCAL_ART);
    expect(global.fetch).toHaveBeenCalledTimes(1);
  });

  it("leads the remote ladder with a kw-narrowed rung when keywords are present", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(makeEmptyCardDataMap())
      .mockResolvedValue(makeRemoteTokenHit());
    global.fetch = fetchMock;

    const { fetchTokenImageUrl } = await loadScryfallModule();
    await fetchTokenImageUrl("Spirit", "normal", {
      power: 1,
      toughness: 1,
      colors: ["White"],
      subtypes: ["Spirit"],
      hasAbilities: true,
      keywords: ["flying", "first strike"],
    });

    const queries = capturedQueries(fetchMock);
    // Exactly one query fires (the mock always hits), and it carries the
    // keywords — proving the kw rung leads the ladder.
    expect(queries).toHaveLength(1);
    expect(queries[0]).toContain('kw:"flying"');
    expect(queries[0]).toContain('kw:"first strike"');
  });

  it("a 404 on the kw rung degrades to the wider ladder, never to no image", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(makeEmptyCardDataMap())
      .mockResolvedValueOnce(make404())
      .mockResolvedValue(makeRemoteTokenHit());
    global.fetch = fetchMock;

    const { fetchTokenImageUrl } = await loadScryfallModule();
    const url = await fetchTokenImageUrl("Spirit", "normal", {
      power: 1,
      toughness: 1,
      colors: ["White"],
      subtypes: ["Spirit"],
      hasAbilities: true,
      keywords: ["flying"],
    });

    expect(url).toBe(REMOTE_ART);
    const queries = capturedQueries(fetchMock);
    expect(queries[0]).toContain('kw:"flying"');
    expect(queries[1]).not.toContain("kw:");
  });
});

describe("rateLimitedFetch (token/search API)", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("retries on network error with backoff", async () => {
    vi.useFakeTimers();

    const tokenResponse = new Response(
      JSON.stringify({
        data: [{
          name: "Goblin Token",
          image_uris: { normal: "https://img.example/goblin.jpg" },
        }],
        total_cards: 1,
        has_more: false,
      }),
      { status: 200, headers: { "Content-Type": "application/json" } },
    );

    global.fetch = vi
      .fn()
      .mockRejectedValueOnce(new TypeError("Failed to fetch"))
      .mockResolvedValueOnce(tokenResponse);

    const { fetchTokenImageUrl } = await loadScryfallModule();
    const pending = fetchTokenImageUrl("Goblin", "normal");

    await vi.advanceTimersByTimeAsync(2000);
    const url = await pending;

    expect(url).toBe("https://img.example/goblin.jpg");
    expect(global.fetch).toHaveBeenCalledTimes(2);
  });
});

describe("image size derivation", () => {
  // The five-path-segment shape every real `cards.scryfall.io` URL has. The
  // mainline `makeLocalDataMap` fixture is deliberately NOT used here: it emits
  // `https://img.example/<Name>.jpg`, a one-segment URL that is not derivable,
  // so every assertion below would pass vacuously against it.
  const SLUG = "front/w/r/war-room.jpg";
  const sized = (size: string, query = "") =>
    `https://cards.scryfall.io/${size}/${SLUG}${query}`;
  const SIZES = ["small", "normal", "large", "art_crop"] as const;

  it("derives every size from every other size", async () => {
    const { deriveImageUrl, imageUrlSize } = await loadScryfallModule();

    for (const from of SIZES) {
      expect(imageUrlSize(sized(from))).toBe(from);
      for (const to of SIZES) {
        const input = sized(from);
        const derived = deriveImageUrl(input, to);
        expect(derived).toBe(sized(to));
        // Non-vacuity: a broken guard that returned its input unchanged would
        // otherwise satisfy every same-size case and look green.
        if (from !== to) expect(derived).not.toBe(input);
      }
    }
  });

  it("preserves the query string", async () => {
    const { deriveImageUrl } = await loadScryfallModule();

    const input = sized("normal", "?1783905318");
    const derived = deriveImageUrl(input, "small");
    expect(derived).toBe(
      "https://cards.scryfall.io/small/front/w/r/war-room.jpg?1783905318",
    );
    expect(derived).not.toBe(input);
  });

  it("derives back faces", async () => {
    const { deriveImageUrl } = await loadScryfallModule();

    const input = "https://cards.scryfall.io/normal/back/w/r/war-room.jpg?1783905318";
    const derived = deriveImageUrl(input, "small");
    expect(derived).toBe(
      "https://cards.scryfall.io/small/back/w/r/war-room.jpg?1783905318",
    );
    expect(derived).not.toBe(input);
  });

  it("returns non-derivable input unchanged, without throwing", async () => {
    const { CARD_BACK_URL, deriveImageUrl, imageUrlSize } = await loadScryfallModule();

    const nonDerivable = [
      // Every face-down card renders through `useCardImage("")`.
      "",
      // `OpponentHand.test.tsx` mocks bare filenames — `new URL()` throws on these.
      "Focused Opponent Card.png",
      // Four path segments, so the card back never gets a ladder.
      CARD_BACK_URL,
      // One segment. Must stay byte-identical or `isPlaceholderImageUrl`'s `===`
      // stops gating the printing-fallback chain.
      "https://errors.scryfall.com/soon.jpg",
      // Six segments.
      "https://cards.scryfall.io/normal/front/w/r/extra/war-room.jpg",
      // Five segments but an unrecognized size.
      "https://cards.scryfall.io/png/front/w/r/war-room.png",
    ];

    for (const input of nonDerivable) {
      expect(deriveImageUrl(input, "small")).toBe(input);
      expect(imageUrlSize(input)).toBeNull();
    }
    expect(imageUrlSize(null)).toBeNull();
    expect(imageUrlSize(undefined)).toBeNull();
  });
});

describe("local face size resolution", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  const NORMAL = "https://cards.scryfall.io/normal/front/w/r/war-room.jpg?1783905318";
  const SMALL = "https://cards.scryfall.io/small/front/w/r/war-room.jpg?1783905318";
  const ART_CROP = "https://cards.scryfall.io/art_crop/front/w/r/war-room.jpg?1783905318";

  function makeSizedDataMap(key: string, name: string): Response {
    return new Response(
      JSON.stringify({
        [key]: {
          oracle_id: key,
          face_names: [name.toLowerCase()],
          faces: [{ normal: NORMAL, art_crop: ART_CROP }],
          layout: "normal",
          name,
          mana_cost: "",
          cmc: 0,
          type_line: "Land",
          colors: [],
          color_identity: [],
          keywords: [],
        },
      }),
      { status: 200, headers: { "Content-Type": "application/json" } },
    );
  }

  it("serves a real small asset from the stored normal URL", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(makeSizedDataMap("war room", "War Room"));

    const { fetchCardImageUrl } = await loadScryfallModule();
    const url = await fetchCardImageUrl("War Room", 0, "small");

    expect(url).toBe(SMALL);
    expect(url).not.toBe(NORMAL);
  });

  it("collapses large to normal", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(makeSizedDataMap("war room", "War Room"));

    const { fetchCardImageUrl } = await loadScryfallModule();

    expect(await fetchCardImageUrl("War Room", 0, "large")).toBe(NORMAL);
  });

  it("serves art_crop untouched", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(makeSizedDataMap("war room", "War Room"));

    const { fetchCardImageUrl } = await loadScryfallModule();

    expect(await fetchCardImageUrl("War Room", 0, "art_crop")).toBe(ART_CROP);
  });

  it("serves a real small asset for local token images", async () => {
    global.fetch = vi.fn().mockResolvedValueOnce(makeSizedDataMap("token:goblin", "Goblin"));

    const { fetchTokenImageUrl } = await loadScryfallModule();
    const url = await fetchTokenImageUrl("Goblin", "small");

    expect(url).toBe(SMALL);
    expect(url).not.toBe(NORMAL);
    // The local hit must short-circuit the Scryfall search API entirely.
    expect(global.fetch).toHaveBeenCalledTimes(1);
  });

  it("serves a real small asset from printings, and still rejects placeholders", async () => {
    const { resolvePrintingImageUrl } = await loadScryfallModule();
    const printing = {
      id: "real-printing",
      set: "cmm",
      set_name: "Commander Masters",
      collector_number: "1054",
      released_at: "2023-08-04",
      border_color: "black",
      frame_effects: [],
      full_art: false,
      faces: [{ normal: NORMAL, art_crop: ART_CROP }],
    };

    const small = resolvePrintingImageUrl(printing, 0, "small", WAR_ROOM_ORACLE);
    expect(small).toBe(SMALL);
    expect(small).not.toBe(NORMAL);
    expect(resolvePrintingImageUrl(printing, 0, "large", WAR_ROOM_ORACLE)).toBe(NORMAL);

    const placeholder = {
      ...printing,
      faces: [{
        normal: "https://errors.scryfall.com/soon.jpg",
        art_crop: "https://errors.scryfall.com/soon.jpg",
      }],
    };
    expect(resolvePrintingImageUrl(placeholder, 0, "small", WAR_ROOM_ORACLE)).toBeNull();
  });
});

describe("scryfall-fetch mv-failure recovery (PR #6775 review)", () => {
  const LIB_PATH = path
    .join(REPO_ROOT, "scripts/lib/scryfall-fetch.sh")
    .replace(/\\/g, "/");

  // Runs `scryfall_download` in a sourced shell where `curl` and `mv` are
  // shadowed by shell functions. Function-shadowing (not a `cp` reassignment
  // of SCRYFALL_CURL) is required: SCRYFALL_CURL's real curl invocation is
  // array-expanded ("${SCRYFALL_CURL[@]}" -o "$tmp" "$url"), so a stub must be
  // a same-named function to intercept it, not a value substituted in for the
  // array's first word. The shared finalizer captures mv stderr while it
  // decides whether another writer produced a valid destination, so the
  // anti-vacuity marker for mv is recorded through a shell variable rather
  // than stderr text. The validator is different: the real source
  // deliberately runs it inside a subshell (`( "$validator" "$file" )`, see
  // scryfall_download's header comment) to keep a caller-supplied
  // validator's shell-variable writes from leaking back into this library's
  // scope. That isolation is intentional and stays in place — but it means
  // a shell-variable marker for the validator would read back as "never
  // called" even when it was. A subshell isolates variable writes, not file
  // writes, so the validator stub instead records its own invocation as a
  // marker *file* under `dir`.
  function runMvFailureScript(
    dir: string,
    opts: {
      validator?: string;
      destContent?: string; // undefined => destination absent
      curlPayload?: string;
      mvSucceeds?: boolean;
    },
  ): {
    out: string;
    dest: string;
    stderr: string;
    validatorCalls: number;
  } {
    const dest = path.join(dir, "dest.json").replace(/\\/g, "/");
    const payload = path.join(dir, "fixture-payload.json").replace(/\\/g, "/");
    const marker = path.join(dir, "validator-called").replace(/\\/g, "/");
    const stderr = path.join(dir, "scryfall.stderr").replace(/\\/g, "/");
    writeFileSync(payload, opts.curlPayload ?? JSON.stringify({ ok: true }));
    if (opts.destContent !== undefined) {
      writeFileSync(dest, opts.destContent);
    }

    const validatorArg = opts.validator ? ` "${opts.validator}"` : "";
    // The marker file (not a shell variable — see the class comment above)
    // proves the caller-supplied validator was actually invoked, not just
    // that a validator arg was passed: a stub that hardcodes "validator arg
    // present -> fail" without ever calling through would leave no marker
    // behind, and the invocation count below would remain zero.
    const validatorDef = opts.validator
      ? `${opts.validator}() { echo 1 >> "${marker}"; jq -e '.data' "$1" >/dev/null 2>&1; }\n`
      : "";
    const mvDef = opts.mvSucceeds
      ? "" // no override: the real `mv` binary runs, and succeeds.
      : 'mv() { MV_CALLED=1; return 1; }\n';

    const finalScript = `
set -uo pipefail
source "${LIB_PATH}"
SCRYFALL_CURL=(curl)
curl() {
  local out=""
  while [ $# -gt 0 ]; do
    case "$1" in
      -o) out="$2"; shift 2 ;;
      *) shift ;;
    esac
  done
  cp "${payload}" "$out"
}
${mvDef}${validatorDef}scryfall_download "https://example.invalid/data.json" "${dest}"${validatorArg} 2> "${stderr}"
echo "RC=$?"
echo "MV_CALLED=\${MV_CALLED:-0}"
# BSD wc -l left-pads its count ("       0") where GNU wc -l does not, so strip
# the padding here to keep the TMP_COUNT= assertions exact on macOS and Linux.
echo "TMP_COUNT=$(ls -1 "${dest}".* 2>/dev/null | wc -l | tr -d '[:space:]')"
`;

    const out = execFileSync("bash", ["-c", finalScript], {
      cwd: REPO_ROOT,
      stdio: "pipe",
      timeout: 20_000,
    }).toString();
    const validatorCalls = existsSync(marker)
      ? readFileSync(marker, "utf8").trim().split("\n").length
      : 0;
    return {
      out,
      dest,
      stderr: readFileSync(stderr, "utf8"),
      validatorCalls,
    };
  }

  it("case 1: mv fails, destination exists and passes the default validator -> rc 0, tmp cleaned, destination byte-identical to before", () => {
    withTempDir((dir) => {
      const before = JSON.stringify({ ok: true, marker: "pre-existing" });
      const { out, dest } = runMvFailureScript(dir, { destContent: before });

      expect(out).toContain("MV_CALLED=1");
      expect(out).toContain("RC=0");
      expect(out).toMatch(/TMP_COUNT=0/);
      expect(readFileSync(dest, "utf8")).toBe(before);
    });
  });

  it("case 2: mv fails, destination absent -> rc 1, tmp cleaned", () => {
    withTempDir((dir) => {
      const { out, dest, stderr } = runMvFailureScript(dir, {});

      expect(out).toContain("MV_CALLED=1");
      expect(out).toContain("RC=1");
      expect(out).toMatch(/TMP_COUNT=0/);
      expect(stderr).toContain("scryfall: could not rename");
      expect(() => readFileSync(dest, "utf8")).toThrow();
    });
  });

  it("case 3: mv fails, destination is invalid JSON -> rc 1, tmp cleaned", () => {
    withTempDir((dir) => {
      const before = "not-json{";
      const { out, dest, stderr } = runMvFailureScript(dir, {
        destContent: before,
      });

      expect(out).toContain("MV_CALLED=1");
      expect(out).toContain("RC=1");
      expect(out).toMatch(/TMP_COUNT=0/);
      expect(stderr).toContain("scryfall: could not rename");
      // Untouched: the recovery path must never overwrite a bad destination
      // with the freshly-downloaded (but un-mv'd) tmp content either.
      expect(readFileSync(dest, "utf8")).toBe(before);
    });
  });

  it("case 4: mv fails, destination is valid JSON but fails the caller-supplied validator -> rc 1, validator actually invoked", () => {
    withTempDir((dir) => {
      // Syntactically valid JSON, but missing the `.data` field the
      // caller-supplied validator requires — must NOT be accepted merely
      // because it parses.
      const before = JSON.stringify({ foo: "bar" });
      const { out, validatorCalls } = runMvFailureScript(dir, {
        destContent: before,
        // The download itself must PASS the caller validator (it is checked
        // on the tmp file before the mv) so this case reaches the mv-failure
        // recovery branch and fails there, on the destination's shape.
        curlPayload: JSON.stringify({ data: [{ fresh: true }] }),
        validator: "scryfall_test_validate_has_data",
      });

      expect(out).toContain("MV_CALLED=1");
      expect(out).toContain("RC=1");
      // The tmp gate and the failed-rename recovery check both run the
      // caller-supplied validator. Pinning two calls proves this failed on
      // the destination's shape rather than merely at the pre-mv gate.
      expect(validatorCalls).toBe(2);
    });
  });

  it("case 4b (positive control for case 4): mv fails, destination is valid JSON and PASSES the caller-supplied validator -> rc 0, destination unchanged", () => {
    withTempDir((dir) => {
      const before = JSON.stringify({ data: [{ foo: "bar" }] });
      const { out, dest, validatorCalls } = runMvFailureScript(dir, {
        destContent: before,
        // Same pre-mv gate consideration as case 4: the download must pass
        // the caller validator for the recovery branch to be reached at all.
        curlPayload: JSON.stringify({ data: [{ fresh: true }] }),
        validator: "scryfall_test_validate_has_data",
      });

      expect(out).toContain("MV_CALLED=1");
      expect(out).toContain("RC=0");
      expect(readFileSync(dest, "utf8")).toBe(before);
      // Both acceptance points must use the caller-supplied validator.
      expect(validatorCalls).toBe(2);
    });
  });

  it("case 5: mv succeeds -> normal path, destination written from the download, no recovery marker", () => {
    withTempDir((dir) => {
      const payload = JSON.stringify({ ok: true, fresh: true });
      const { out, dest } = runMvFailureScript(dir, {
        mvSucceeds: true,
        curlPayload: payload,
      });

      expect(out).not.toContain("MV_CALLED=1");
      expect(out).toContain("RC=0");
      expect(readFileSync(dest, "utf8")).toBe(payload);
    });
  });

  it("case 5b: freshly-downloaded content fails the caller-supplied validator -> rc 1, destination never written", () => {
    withTempDir((dir) => {
      // Valid JSON (passes the transport-level scryfall_validate_json
      // default gate that always runs on the fresh tmp file) but missing the
      // `.data` field the caller-supplied validator requires. The caller
      // validator gates the tmp file BEFORE the mv, so the bad body must
      // never land at the destination where a later non-validating reader
      // (scryfall_fetch_bulk's other callers) would trust it.
      const payload = JSON.stringify({ ok: true, fresh: true });
      const { out, dest, validatorCalls } = runMvFailureScript(dir, {
        mvSucceeds: true,
        curlPayload: payload,
        validator: "scryfall_test_validate_has_data",
      });

      expect(out).not.toContain("MV_CALLED=1");
      expect(validatorCalls).toBe(1);
      expect(out).toContain("RC=1");
      expect(existsSync(dest)).toBe(false);
      // No orphaned tmp file either.
      expect(out).toMatch(/TMP_COUNT=0/);
    });
  });

  // Runs gen-scryfall-sets.sh hermetically: a stub `curl` on PATH only ever
  // serves file:// URLs (our fixture) and fails fast — no live-network
  // fallback — for anything else, so a regression that stops reading the
  // SCRYFALL_SETS_FILE/URL/OUTPUT seams can never hit the live
  // https://api.scryfall.com/sets endpoint from these tests.
  function runSetsScript(dir: string, cachedContent: string): Record<string, unknown> {
    const binDir = path.join(dir, "bin");
    mkdirSync(binDir);
    const stubPath = path.join(binDir, "curl");
    writeFileSync(
      stubPath,
      `#!/usr/bin/env bash
out=""
url=""
while [ $# -gt 0 ]; do
  case "$1" in
    -o) out="$2"; shift 2 ;;
    http*|file://*) url="$1"; shift ;;
    *) shift ;;
  esac
done
case "$url" in
  file://*)
    src="\${url#file://}"
    case "$src" in
      /?:*) src="\${src#/}" ;;
    esac
    cp "$src" "$out"
    exit 0
    ;;
  *)
    echo "stub-curl: refusing non-file:// URL: $url" >&2
    exit 1
    ;;
esac
`,
    );
    chmodSync(stubPath, 0o755);

    const badCache = path.join(dir, "sets.json");
    writeFileSync(badCache, cachedContent);
    const validFixture = path.join(dir, "fixture-sets.json");
    writeFileSync(
      validFixture,
      JSON.stringify({
        data: [
          {
            code: "abc",
            name: "A Boring Cardboard",
            icon_svg_uri: "https://img.example/abc.svg",
            released_at: "2024-01-01",
          },
        ],
      }),
    );
    const output = path.join(dir, "scryfall-sets.json");

    let threw: unknown;
    try {
      execFileSync("bash", [path.join(REPO_ROOT, "scripts/gen-scryfall-sets.sh")], {
        // A temp cwd keeps a misbehaving run (seams unread, real relative
        // "data/scryfall" + "client/public/scryfall-sets.json" paths used
        // instead) from writing into the actual repo checkout.
        cwd: dir,
        env: {
          ...process.env,
          PATH: `${binDir}${path.delimiter}${process.env.PATH ?? ""}`,
          SCRYFALL_SETS_FILE: badCache,
          SCRYFALL_SETS_URL: pathToFileURL(validFixture).href,
          SCRYFALL_SETS_OUTPUT: output,
        },
        stdio: "pipe",
        timeout: 20_000,
      });
    } catch (err) {
      threw = err;
    }

    if (threw !== undefined) {
      // Assert *why* it failed, not just *that* it failed — a broken stub,
      // missing bash, or a PATH that doesn't propagate through MSYS would
      // also throw. The only regression this branch should ever report is
      // "seams unread, so the script reached for its hardcoded
      // https://api.scryfall.com URL and our stub curl refused it"; any
      // other failure cause fails loudly on the assertion below instead.
      const err = threw as { stderr?: Buffer | string; stdout?: Buffer | string };
      const stderrText = err.stderr?.toString() ?? "";
      expect(stderrText).toContain("stub-curl: refusing non-file:// URL");
    }

    expect(threw).toBeUndefined();
    return JSON.parse(readFileSync(output, "utf8"));
  }

  it("case 6: gen-scryfall-sets.sh discards an invalid cached sets file and refetches from SCRYFALL_SETS_URL", () => {
    withTempDir((dir) => {
      const generated = runSetsScript(dir, "not-json{");
      expect(generated.abc).toMatchObject({ name: "A Boring Cardboard" });
    });
  });

  it.each([
    ["empty data array", JSON.stringify({ data: [] })],
    ["non-array data", JSON.stringify({ data: "oops" })],
  ])(
    "case 6b (%s): a cached sets file that is valid JSON but fails the .data array-shape check is discarded and refetched",
    (_label, cachedContent) => {
      withTempDir((dir) => {
        // jq -e '.data' alone is truthy for any non-null value: {"data":"oops"}
        // would crash the map() transform, and {"data":[]} would be cached as
        // a permanently-empty scryfall-sets.json behind the OUTPUT early-exit.
        // Both must be treated exactly like a corrupt cache: discard, refetch.
        const generated = runSetsScript(dir, cachedContent);
        expect(generated.abc).toMatchObject({ name: "A Boring Cardboard" });
      });
    },
  );
});

describe("localized card art", () => {
  // Real five-segment `cards.scryfall.io` shape. As with the size-derivation
  // suite above, the `makeLocalDataMap` fixture is deliberately NOT reused: its
  // one-segment `https://img.example/<Name>.jpg` URLs are not localizable, so
  // every assertion here would pass vacuously against them.
  const EN_ID = "0dbac7ce-a6fa-466e-b6ba-173cf2dec98e";
  const DE_ID = "345a1cf0-e4de-42a9-9c72-ed16826b9067";
  const UNMAPPED_ID = "11111111-2222-3333-4444-555555555555";
  // Synthetic localized printings; only the oracle keys must be real, because they pick the shard.
  const FR_ID = "f0f0f0f0-1111-4222-8333-444444444444";
  const PL_ID = "a1a1a1a1-2222-4333-8444-555555555555";
  // Real oracles (shard key = first hex digit at width 1).
  const CATHAR = "1ed2d8e0-462b-468e-8fd3-1f3c6d99fb8a"; // Brutal Cathar, shard 1
  const YUKORA = "10026343-a8cd-4a99-b4d9-ff7611f52052"; // Yukora, the Prisoner, shard 1
  const BOLT = "4457ed35-7c10-48c8-9776-456485fdf070"; // Lightning Bolt, shard 4
  // Eternal Witness's canonical English printing and its real German printing.
  const WITNESS_EN = "39704000-65d3-4d39-849e-a3b617376bbc";
  const WITNESS_DE = "fa99063e-984c-464e-9890-27b600bfe9ec";
  // A Spirit token printing, its oracle (shard d), and its real Japanese printing.
  const SPIRIT_PRINTING = "0000a54c-a511-4925-92dc-01b937f9afad";
  const SPIRIT_ORACLE = "dc4e2134-f0c2-49aa-9ea3-ebf83af1445c";
  const SPIRIT_JA = "9195ca39-64af-4c7f-8d05-5106f7645a33";
  // War Room cmm 1054 (`WAR_ROOM_ROWS[1]`) and its real German printing.
  const WAR_ROOM_DE = "ee1e3211-aaf3-4f53-a0b1-2e46e8f320ce";

  const cardUrl = (id: string, size = "normal", face = "front", query = "") =>
    `https://cards.scryfall.io/${size}/${face}/${id[0]}/${id[1]}/${id}.jpg${query}`;

  const printing = (id: string, query = ""): PrintingEntry => ({
    id,
    set: "mid",
    set_name: "Innistrad: Midnight Hunt",
    collector_number: "7",
    released_at: "2021-09-24",
    border_color: "black",
    frame_effects: [],
    full_art: false,
    faces: [
      {
        small: cardUrl(id, "small", "front", query),
        normal: cardUrl(id, "normal", "front", query),
        art_crop: cardUrl(id, "art_crop"),
      },
      {
        small: cardUrl(id, "small", "back", query),
        normal: cardUrl(id, "normal", "back", query),
        art_crop: cardUrl(id, "art_crop", "back"),
      },
    ],
  });

  function localizedArt(id: string) {
    return {
      id,
      faces: [
        {
          small: cardUrl(id, "small", "front", "?exact-small"),
          normal: cardUrl(id),
          art_crop: cardUrl(id, "art_crop"),
        },
        {
          small: cardUrl(id, "small", "back", "?exact-small"),
          normal: cardUrl(id, "normal", "back"),
          art_crop: cardUrl(id, "art_crop", "back"),
        },
      ],
    };
  }

  /** Brutal Cathar's English printing localized to `DE_ID`. */
  const CATHAR_DE: LocaleArtFixture = { [CATHAR]: { [EN_ID]: localizedArt(DE_ID) } };

  /** Serves `art` as every locale shard; anything else (a whole map included) is a 404. */
  function stubLocaleArt(art: LocaleArtFixture | ((lang: string) => LocaleArtFixture)) {
    const fetchMock = vi.fn(async (url: string) =>
      localeArtFixtureResponse(art, url) ?? new Response(null, { status: 404 }));
    vi.stubGlobal("fetch", fetchMock);
    return fetchMock;
  }

  /**
   * Holds the FIRST request of each `held` URL until `release(url)`; later requests to it answer
   * at once. A loaded install warms the language's family, which re-requests the read's URL, and
   * holding every request would let that warm request take the read's resolver.
   */
  function holdingFetch(answer: (url: string) => Response, held: readonly string[]) {
    const responders = new Map<string, () => void>();
    const fetchMock = vi.fn(async (url: string) => {
      if (held.includes(url) && !responders.has(url)) {
        await new Promise<void>((resolve) => responders.set(url, resolve));
      }
      return answer(url);
    });
    vi.stubGlobal("fetch", fetchMock);
    return { fetchMock, release: (url: string) => responders.get(url)!() };
  }

  const calledUrls = (fetchMock: { mock: { calls: unknown[][] } }) =>
    fetchMock.mock.calls.map(([url]) => String(url));
  const countOf = (fetchMock: { mock: { calls: unknown[][] } }, url: string) =>
    calledUrls(fetchMock).filter((called) => called === url).length;
  // `readShard` fetches only after it acquires a parsed-shard slot, so a read is not visible synchronously.
  const tick = () => new Promise((resolve) => setTimeout(resolve, 0));
  const indexPage = () =>
    new Response("<!doctype html><html></html>", { status: 200, headers: { "Content-Type": "text/html" } });

  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => vi.unstubAllGlobals());

  it("localizes a printing of the requested oracle from its shard, never a whole map", async () => {
    const mod = await loadScryfallModule();
    const fetchMock = stubLocaleArt(CATHAR_DE);
    await mod.loadLocaleArt("de", CATHAR);

    const resolved = mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", CATHAR);

    expect(resolved).toBe(cardUrl(DE_ID));
    // Non-vacuity: a no-op `localizeImageUrl` would return the English URL.
    expect(resolved).not.toBe(cardUrl(EN_ID));
    expect(calledUrls(fetchMock)[0]).toBe(mod.localeArtShardUrl("de", "1"));
    expect(calledUrls(fetchMock).some((url) => url.endsWith("scryfall-images.v2.de.json"))).toBe(false);
  });

  it("retains nothing from an invalid or failed shard, so the next request reads again", async () => {
    const mod = await loadScryfallModule();
    const url = mod.localeArtShardUrl("de", "1");
    const rounds: Array<() => Promise<Response>> = [
      // (a) an entry that is not an entry
      async () => jsonResponse({ [CATHAR]: { [EN_ID]: DE_ID } }),
      // (b) a face without `art_crop`
      async () => jsonResponse({ [CATHAR]: { [EN_ID]: { id: DE_ID, faces: [{ small: "a", normal: "b" }] } } }),
      // (c) an oracle of another shard
      async () => jsonResponse({ ...CATHAR_DE, [BOLT]: {} }),
      // (d) not an object
      async () => jsonResponse([]),
      // (e) a status a retry may change
      async () => new Response(null, { status: 503 }),
      // (f) a rejected fetch
      async () => { throw new Error("offline"); },
    ];
    let round = 0;
    const fetchMock = vi.fn(async () => rounds[round - 1]?.() ?? jsonResponse(CATHAR_DE));
    vi.stubGlobal("fetch", fetchMock);

    for (round = 1; round <= rounds.length; round += 1) {
      await mod.loadLocaleArt("de", CATHAR);
      expect(mod.isLocaleArtReady("de", CATHAR)).toBe(false);
      expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", CATHAR)).toBe(cardUrl(EN_ID));
      expect(fetchMock).toHaveBeenCalledTimes(round);
    }
    // No warm without evidence: only the read's own shard was ever requested.
    expect(calledUrls(fetchMock).every((called) => called === url)).toBe(true);

    // (g) Reach guard: a valid body localizes.
    await mod.loadLocaleArt("de", CATHAR);
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", CATHAR)).toBe(cardUrl(DE_ID));
  });

  it("keeps English art when the printing has no localized sibling", async () => {
    const mod = await loadScryfallModule();
    stubLocaleArt(CATHAR_DE);
    await mod.loadLocaleArt("de", CATHAR);

    // Reach guard FIRST: prove the shard actually loaded and the lookup runs.
    // Without this, a failed read would make the real assertion below pass for
    // entirely the wrong reason.
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", CATHAR)).toBe(cardUrl(DE_ID));

    expect(mod.resolvePrintingImageUrl(printing(UNMAPPED_ID), 0, "normal", CATHAR)).toBe(
      cardUrl(UNMAPPED_ID),
    );
  });

  it("localizes the back face, the art crop and the small image", async () => {
    const mod = await loadScryfallModule();
    stubLocaleArt(CATHAR_DE);
    await mod.loadLocaleArt("de", CATHAR);

    // A localized Scryfall id addresses the whole printing; front/back is a path
    // segment, so one mapping covers both faces of a DFC.
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 1, "normal", CATHAR)).toBe(
      cardUrl(DE_ID, "normal", "back"),
    );
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "art_crop", CATHAR)).toBe(
      cardUrl(DE_ID, "art_crop"),
    );
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "small", CATHAR)).toBe(
      cardUrl(DE_ID, "small", "front", "?exact-small"),
    );
  });

  it("treats English as the absence of a resident locale, and reads nothing for it", async () => {
    const mod = await loadScryfallModule();
    const fetchMock = stubLocaleArt(CATHAR_DE);
    await mod.loadLocaleArt("de", CATHAR);
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", CATHAR)).toBe(cardUrl(DE_ID));

    // Assert the *gate*, not just the reset. `useCardImage` skips the load
    // entirely when this reports ready, so an unconditionally-ready English
    // would strand the German art resident and keep serving it —
    // `loadLocaleArt("en", …)` below would never run in production.
    expect(mod.isLocaleArtReady("en", CATHAR)).toBe(false);

    // Switching back to English must drop the German art, not keep serving it.
    const before = fetchMock.mock.calls.length;
    await mod.loadLocaleArt("en", CATHAR);
    expect(mod.isLocaleArtReady("en", CATHAR)).toBe(true);
    expect(mod.isLocaleArtReady("de", CATHAR)).toBe(false);
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", CATHAR)).toBe(cardUrl(EN_ID));
    expect(fetchMock).toHaveBeenCalledTimes(before);
  });

  it("never rewrites the card back or the placeholder", async () => {
    const mod = await loadScryfallModule();
    // Map the placeholder's and card back's own ids too, so the guard is doing
    // the work rather than a lookup simply missing.
    stubLocaleArt({
      [CATHAR]: {
        [EN_ID]: localizedArt(DE_ID),
        soon: localizedArt(DE_ID),
        "0aeebaf5-8c7d-4636-9e82-8c27447861f7": localizedArt(DE_ID),
      },
    });
    await mod.loadLocaleArt("de", CATHAR);
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", CATHAR)).toBe(cardUrl(DE_ID));

    // `deriveImageUrl` is the exported probe for the same `splitSizedImageUrl`
    // guard `localizeImageUrl` relies on; a URL it rejects is one localization
    // also leaves alone. The placeholder must stay byte-identical or
    // `isPlaceholderImageUrl`'s `===` stops gating the printing fallback.
    for (const input of [mod.CARD_BACK_URL, "https://errors.scryfall.com/soon.jpg"]) {
      expect(mod.imageUrlSize(input)).toBeNull();
      expect(mod.deriveImageUrl(input, "small")).toBe(input);
    }
  });

  it("remembers a shard the server does not serve for the tab, and retries a failed one", async () => {
    const mod = await loadScryfallModule();
    const de1 = mod.localeArtShardUrl("de", "1");
    const fetchMock = vi.fn(async (url: string) => url === de1
      ? new Response(null, { status: 404 })
      : localeArtFixtureResponse({ ...CATHAR_DE, [BOLT]: {} }, url) ?? new Response(null, { status: 404 }));
    vi.stubGlobal("fetch", fetchMock);

    // A 404 still settles the oracle (otherwise `useCardImage` would refetch on
    // every render); it keeps English art and starts no warm.
    await mod.loadLocaleArt("de", CATHAR);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(mod.isLocaleArtReady("de", CATHAR)).toBe(true);
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", CATHAR)).toBe(cardUrl(EN_ID));
    // Another oracle of the same shard is settled without asking again.
    await mod.loadLocaleArt("de", YUKORA);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(mod.isLocaleArtReady("de", YUKORA)).toBe(true);

    // The memory is per shard URL: another shard, and another language's shard, are read.
    await mod.loadLocaleArt("de", BOLT);
    expect(calledUrls(fetchMock)).toContain(mod.localeArtShardUrl("de", "4"));
    await mod.loadLocaleArt("fr", CATHAR);
    expect(calledUrls(fetchMock)).toContain(mod.localeArtShardUrl("fr", "1"));
  });

  it("does not remember a shard that failed with a status a retry may change", async () => {
    const mod = await loadScryfallModule();
    const de1 = mod.localeArtShardUrl("de", "1");
    let status = 503;
    const fetchMock = vi.fn(async (url: string) => url === de1 && status !== 200
      ? new Response(null, { status })
      : localeArtFixtureResponse(CATHAR_DE, url) ?? new Response(null, { status: 404 }));
    vi.stubGlobal("fetch", fetchMock);

    await mod.loadLocaleArt("de", CATHAR);
    expect(mod.isLocaleArtReady("de", CATHAR)).toBe(false);
    expect(fetchMock).toHaveBeenCalledTimes(1);

    status = 200;
    await mod.loadLocaleArt("de", CATHAR);
    expect(calledUrls(fetchMock)[1]).toBe(de1);
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", CATHAR)).toBe(cardUrl(DE_ID));
  });

  it("shares one read between concurrent oracles of one shard", async () => {
    const mod = await loadScryfallModule();
    const de1 = mod.localeArtShardUrl("de", "1")!;
    const { fetchMock, release } = holdingFetch(
      (url) => localeArtFixtureResponse(CATHAR_DE, url) ?? new Response(null, { status: 404 }), [de1]);

    // Several tiles mounting at once is the normal case, so the second must join
    // the pending read rather than opening its own request.
    const both = Promise.all([mod.loadLocaleArt("de", CATHAR), mod.loadLocaleArt("de", YUKORA)]);
    await tick();
    expect(countOf(fetchMock, de1)).toBe(1);

    release(de1);
    await both;
    expect(mod.isLocaleArtReady("de", CATHAR)).toBe(true);
    expect(mod.isLocaleArtReady("de", YUKORA)).toBe(true);
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", CATHAR)).toBe(cardUrl(DE_ID));
    // Yukora is absent from the shard, so it settles with no art.
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", YUKORA)).toBe(cardUrl(EN_ID));
  });

  it("scopes art to its oracle", async () => {
    const mod = await loadScryfallModule();
    stubLocaleArt({ ...CATHAR_DE, [YUKORA]: {} });
    // The synchronous funnel localizes only what is resident.
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", CATHAR)).toBe(cardUrl(EN_ID));

    await mod.loadLocaleArt("de", CATHAR);
    await mod.loadLocaleArt("de", YUKORA);

    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", CATHAR)).toBe(cardUrl(DE_ID));
    // The English printing is mapped under Cathar, not under Yukora.
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", YUKORA)).toBe(cardUrl(EN_ID));
  });

  it("lets the latest language request win, discarding a superseded read", async () => {
    const mod = await loadScryfallModule();
    const de1 = mod.localeArtShardUrl("de", "1")!;
    const fr1 = mod.localeArtShardUrl("fr", "1")!;
    const art = (lang: string): LocaleArtFixture => ({ [CATHAR]: { [EN_ID]: localizedArt(lang === "fr" ? FR_ID : DE_ID) } });
    const answer = (url: string) => localeArtFixtureResponse(art, url) ?? new Response(null, { status: 404 });
    const { fetchMock, release } = holdingFetch(answer, [de1, fr1]);

    const de = mod.loadLocaleArt("de", CATHAR);
    const fr = mod.loadLocaleArt("fr", CATHAR);
    await tick();
    release(de1);
    await de;
    await tick();
    // A read superseded by a later language must not warm its family: only the de1 read went out.
    expect(calledUrls(fetchMock).filter((u) => u.includes(".de.")).length).toBe(1);
    expect(mod.isLocaleArtReady("de", CATHAR)).toBe(false);
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", CATHAR)).not.toBe(cardUrl(DE_ID));
    release(fr1);
    await fr;
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", CATHAR)).toBe(cardUrl(FR_ID));
  });

  it("moves the latch back on de → fr → de: the second de request joins the read and installs it", async () => {
    const mod = await loadScryfallModule();
    const de1 = mod.localeArtShardUrl("de", "1")!;
    const fr1 = mod.localeArtShardUrl("fr", "1")!;
    const art = (lang: string): LocaleArtFixture => ({ [CATHAR]: { [EN_ID]: localizedArt(lang === "fr" ? FR_ID : DE_ID) } });
    const answer = (url: string) => localeArtFixtureResponse(art, url) ?? new Response(null, { status: 404 });
    const { fetchMock, release } = holdingFetch(answer, [de1, fr1]);

    const loads = [
      mod.loadLocaleArt("de", CATHAR),
      mod.loadLocaleArt("fr", CATHAR),
      mod.loadLocaleArt("de", CATHAR),
    ];
    await tick();
    expect(countOf(fetchMock, de1)).toBe(1);
    release(de1);
    release(fr1);
    await Promise.all(loads);
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", CATHAR)).toBe(cardUrl(DE_ID));
  });

  it("retains only the oracles requested, not the whole shard", async () => {
    const mod = await loadScryfallModule();
    const de1 = mod.localeArtShardUrl("de", "1")!;
    const fetchMock = stubLocaleArt({ ...CATHAR_DE, [YUKORA]: { [UNMAPPED_ID]: localizedArt(DE_ID) } });
    await mod.loadLocaleArt("de", CATHAR);
    expect(mod.isLocaleArtReady("de", YUKORA)).toBe(false);

    // The read plus the warm's request for the same shard.
    const before = countOf(fetchMock, de1);
    expect(before).toBe(2);
    await mod.loadLocaleArt("de", YUKORA);
    expect(countOf(fetchMock, de1)).toBe(before + 1);
    expect(mod.isLocaleArtReady("de", YUKORA)).toBe(true);
  });

  it("verifies the specific token face whose art the log would show", async () => {
    const mod = await loadScryfallModule();
    const ref = { scryfall_id: SPIRIT_PRINTING, scryfall_oracle_id: SPIRIT_ORACLE, preset_id: "spirit" };
    const goblin = { art_crop: "/goblin.jpg" };
    const token = {
      name: "Spirit // Goblin",
      face_names: ["spirit", "goblin"],
      faces: [{ art_crop: "/spirit.jpg" }, goblin],
      oracle_id: SPIRIT_ORACLE,
      scryfall_id: SPIRIT_PRINTING,
      layout: "double_faced_token",
    };
    vi.stubGlobal("fetch", vi.fn(async () => jsonResponse({
      [`scryfall:${SPIRIT_PRINTING}`]: token,
      [`oracle:${SPIRIT_ORACLE}:goblin`]: token,
      "scryfall:shared-image": { ...token, faces: [goblin, goblin] },
    })));

    const back = { ...ref, face_name: "Goblin" };
    await expect(mod.fetchTokenImageAssetByRef(back, "art_crop", "Goblin")).resolves.toEqual({ src: "/goblin.jpg", faceIndex: 1 });
    await expect(mod.fetchTokenImageAssetByRef({ ...back, scryfall_id: "" }, "art_crop", "Goblin")).resolves.toEqual({ src: "/goblin.jpg", faceIndex: 1 });
    await expect(mod.fetchTokenImageAssetByRef(ref, "art_crop", "Spirit")).resolves.toEqual({ src: "/spirit.jpg", faceIndex: 0 });
    await expect(mod.fetchTokenImageAssetByRef(ref, "art_crop", "Goblin")).resolves.toBeNull();
    await expect(mod.fetchTokenImageAssetByRef(back, "art_crop", "Legitimate Businessperson")).resolves.toBeNull();
    await expect(mod.fetchTokenImageAssetByRef({ ...ref, face_name: "Missing" }, "art_crop", "Spirit")).resolves.toBeNull();
    await expect(mod.fetchTokenImageAssetByRef({ ...back, scryfall_id: "shared-image" }, "art_crop", "Goblin")).resolves.toBeNull();
    await expect(mod.fetchTokenImageAssetByRef({ ...ref, scryfall_id: "missing" }, "art_crop", "Spirit")).resolves.toBeNull();
  });

  it("retries an unavailable token image catalog", async () => {
    const mod = await loadScryfallModule();
    const fetchMock = vi.fn()
      .mockResolvedValueOnce(jsonResponse({}, 503))
      .mockResolvedValueOnce(jsonResponse({
        [`scryfall:${SPIRIT_PRINTING}`]: {
          face_names: ["spirit", "goblin"], faces: [{ art_crop: "/spirit.jpg" }, { art_crop: "/goblin.jpg" }],
        },
      }));
    vi.stubGlobal("fetch", fetchMock);
    const ref = { scryfall_id: SPIRIT_PRINTING, preset_id: "spirit", face_name: "Goblin" };

    await expect(mod.fetchTokenImageAssetByRef(ref, "art_crop", "Goblin")).resolves.toBeNull();
    await expect(mod.fetchTokenImageAssetByRef(ref, "art_crop", "Goblin")).resolves.toEqual({ src: "/goblin.jpg", faceIndex: 1 });
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("resolves the async funnels, tokens included, already localized; a token without an oracle stays English", async () => {
    const mod = await loadScryfallModule();
    const tokenEntry = {
      ...WITNESS_DATA,
      oracle_id: SPIRIT_ORACLE,
      name: "Spirit",
      face_names: ["spirit"],
      scryfall_id: SPIRIT_PRINTING,
      layout: "token",
      faces: [{ normal: cardUrl(SPIRIT_PRINTING), art_crop: cardUrl(SPIRIT_PRINTING, "art_crop") }],
    };
    const NULL_ORACLE_PRINTING = "5d02dee4-0000-4000-8000-000000000000";
    const nullOracleToken = { ...tokenEntry, oracle_id: null, scryfall_id: NULL_ORACLE_PRINTING };
    const art = (lang: string): LocaleArtFixture => lang === "de"
      ? { [WITNESS_ORACLE]: { [WITNESS_EN]: localizedArt(WITNESS_DE) } }
      : { [SPIRIT_ORACLE]: { [SPIRIT_PRINTING]: localizedArt(SPIRIT_JA) } };
    const fetchMock = vi.fn(async (url: string) => {
      if (url === __SCRYFALL_DATA_URL__) {
        return jsonResponse({ [WITNESS_ORACLE]: WITNESS_DATA, "eternal witness": WITNESS_DATA, "token:spirit": tokenEntry });
      }
      if (url === __SCRYFALL_TOKEN_IMAGES_URL__) {
        return jsonResponse({
          [`scryfall:${SPIRIT_PRINTING}`]: tokenEntry,
          [`scryfall:${NULL_ORACLE_PRINTING}`]: nullOracleToken,
        });
      }
      return localeArtFixtureResponse(art, url) ?? new Response(null, { status: 404 });
    });
    vi.stubGlobal("fetch", fetchMock);
    const shardCalls = () => calledUrls(fetchMock).filter((url) => url.includes(".shard-")).length;

    // The latch moves without a read: no oracle is named.
    await mod.loadLocaleArt("de", "");
    expect(fetchMock).not.toHaveBeenCalled();
    // The funnel itself reads the oracle's shard before its first resolution.
    const asset = await mod.fetchCardImageAssetByOracleId(WITNESS_ORACLE, "Eternal Witness", "normal");
    expect(asset.src).toBe(cardUrl(WITNESS_DE));
    expect(calledUrls(fetchMock)).toContain(mod.localeArtShardUrl("de", "3"));
    expect((await mod.fetchCardImageAsset("Eternal Witness", 0)).src).toBe(cardUrl(WITNESS_DE));

    await mod.loadLocaleArt("ja", "");
    const ref = { scryfall_id: SPIRIT_PRINTING, preset_id: "spirit" };
    expect((await mod.fetchTokenImageAssetByRef(ref, "normal"))?.src).toBe(cardUrl(SPIRIT_JA));
    expect(calledUrls(fetchMock)).toContain(mod.localeArtShardUrl("ja", "d"));
    expect(await mod.fetchTokenImageUrl("Spirit", "normal")).toBe(cardUrl(SPIRIT_JA));

    // A token Scryfall gives no oracle has no shard to read: English, and no shard request.
    const before = shardCalls();
    const nullOracle = await mod.fetchTokenImageAssetByRef({ scryfall_id: NULL_ORACLE_PRINTING, preset_id: "spirit" }, "normal");
    expect(nullOracle?.src).toBe(cardUrl(SPIRIT_PRINTING));
    expect(shardCalls()).toBe(before);

    // Reach guards: under English the same funnels return the stored English URLs.
    await mod.loadLocaleArt("en", "");
    expect((await mod.fetchCardImageAssetByOracleId(WITNESS_ORACLE, "Eternal Witness", "normal")).src)
      .toBe(WITNESS_DATA.faces[0].normal);
    expect((await mod.fetchCardImageAsset("Eternal Witness", 0)).src).toBe(WITNESS_DATA.faces[0].normal);
    expect((await mod.fetchTokenImageAssetByRef(ref, "normal"))?.src).toBe(cardUrl(SPIRIT_PRINTING));
  });

  it("keeps the canonical finish lookup English while German art is resident", async () => {
    const mod = await loadScryfallModule();
    const cmm = WAR_ROOM_ROWS[1];
    const warRoom = {
      ...placeholderWarRoom().entry,
      faces: [{ normal: cmm.faces[0].normal, art_crop: cmm.faces[0].art_crop }],
    };
    const fetchMock = vi.fn(async (url: string) => {
      if (url === __SCRYFALL_DATA_URL__) return jsonResponse({ [WAR_ROOM_ORACLE]: warRoom, "war room": warRoom });
      return localeArtFixtureResponse({ [WAR_ROOM_ORACLE]: { [cmm.id]: localizedArt(WAR_ROOM_DE) } }, url)
        ?? new Response(null, { status: 404 });
    });
    vi.stubGlobal("fetch", fetchMock);
    await mod.loadLocaleArt("de", WAR_ROOM_ORACLE);

    // The id it matches must be a row of the English printings list.
    expect((await mod.getCanonicalFinishPrinting(WAR_ROOM_ORACLE, [...WAR_ROOM_ROWS]))?.id).toBe(cmm.id);
    // Reach guard: the German art is resident, and a display funnel applies it.
    expect((await mod.fetchCardImageAssetByOracleId(WAR_ROOM_ORACLE, "War Room")).src).toBe(cardUrl(WAR_ROOM_DE));
  });

  it("warms the language's family after a loaded read, and re-warms a failed warm only on the next loaded read", async () => {
    const mod = await loadScryfallModule();
    const fetchMock = stubLocaleArt({ ...CATHAR_DE, [BOLT]: {} });
    await mod.loadLocaleArt("de", CATHAR);
    const family = shardFamilyPrefixes(1).map((prefix) => mod.localeArtShardUrl("de", prefix));
    expect(calledUrls(fetchMock).filter((url) => url.includes("scryfall-images.v2.de.shard-")).sort())
      .toEqual([...family, mod.localeArtShardUrl("de", "1")].sort());
    // Warmed once per tab: another loaded read adds only its own read.
    const warmed = fetchMock.mock.calls.length;
    await mod.loadLocaleArt("de", BOLT);
    expect(calledUrls(fetchMock).slice(warmed)).toEqual([mod.localeArtShardUrl("de", "4")]);
  });

  it("retries a failed warm on the next loaded read, and only then", async () => {
    const mod = await loadScryfallModule();
    const de7 = mod.localeArtShardUrl("de", "7");
    let failShard7 = true;
    const fetchMock = vi.fn(async (url: string) => url === de7 && failShard7
      ? new Response(null, { status: 503 })
      : localeArtFixtureResponse({ ...CATHAR_DE, [BOLT]: {} }, url) ?? new Response(null, { status: 404 }));
    vi.stubGlobal("fetch", fetchMock);

    await mod.loadLocaleArt("de", CATHAR);
    // Joins the memoized warm; fetches nothing of its own.
    expect(await mod.warmLocaleArtShards("de")).toBe("failed");
    expect(fetchMock).toHaveBeenCalledTimes(17);
    failShard7 = false;
    await mod.loadLocaleArt("de", BOLT);
    // Its read and the re-warm.
    expect(fetchMock).toHaveBeenCalledTimes(34);
  });

  it("reads nothing for an oracle id no shard can hold, and still moves the latch", async () => {
    const mod = await loadScryfallModule();
    const fetchMock = stubLocaleArt(CATHAR_DE);
    await mod.loadLocaleArt("de", "oracle-1");
    await mod.loadLocaleArt("de", "");
    expect(fetchMock).not.toHaveBeenCalled();
    expect(mod.isLocaleArtReady("de", "oracle-1")).toBe(true);
    // The latch is de.
    expect(mod.isLocaleArtReady("en", CATHAR)).toBe(false);
    expect(mod.resolvePrintingImageUrl(printing(EN_ID), 0, "normal", "oracle-1")).toBe(cardUrl(EN_ID));
  });

  it.each(["served", "index page"] as const)(
    "treats a UI language with no declared art family (pl) as English: it reads nothing (%s pl shards)",
    async (plShards) => {
      const mod = await loadScryfallModule();
      const art = (lang: string): LocaleArtFixture =>
        ({ [WITNESS_ORACLE]: { [WITNESS_EN]: localizedArt(lang === "pl" ? PL_ID : WITNESS_DE) } });
      // A host that answers every unknown path with its index page.
      const fetchMock = vi.fn(async (url: string) => {
        if (url === __SCRYFALL_DATA_URL__) return jsonResponse({ [WITNESS_ORACLE]: WITNESS_DATA });
        if (plShards === "index page" && url.includes(".pl.")) return indexPage();
        return localeArtFixtureResponse(art, url) ?? indexPage();
      });
      vi.stubGlobal("fetch", fetchMock);
      const shardCalls = () => calledUrls(fetchMock).filter((url) => url.includes(".shard-"));
      const english = WITNESS_DATA.faces[0].normal;

      // Reach guard: this host serves shards to a declared language, and the funnel localizes from them.
      await mod.loadLocaleArt("de", WITNESS_ORACLE);
      expect((await mod.fetchCardImageAssetByOracleId(WITNESS_ORACLE, "Eternal Witness", "normal")).src)
        .toBe(cardUrl(WITNESS_DE));
      const before = shardCalls().length;

      await mod.loadLocaleArt("pl", WITNESS_ORACLE);
      expect(mod.isLocaleArtReady("pl", WITNESS_ORACLE)).toBe(true);
      expect(mod.isLocaleArtReady("de", WITNESS_ORACLE)).toBe(false);
      for (let i = 0; i < 5; i += 1) {
        expect((await mod.fetchCardImageAssetByOracleId(WITNESS_ORACLE, "Eternal Witness", "normal")).src)
          .toBe(english);
      }
      for (let i = 0; i < 3; i += 1) await mod.loadLocaleArt("pl", WITNESS_ORACLE);
      await expect(mod.warmLocaleArtShards("pl")).resolves.toBe("not-served");

      expect(shardCalls()).toHaveLength(before);
      expect(calledUrls(fetchMock).filter((url) => url.includes(".pl."))).toEqual([]);
      expect(mod.localeArtShardUrl("pl", "3")).toBeNull();
    },
  );
});

describe("owner reader locale art", () => {
  const EN_ID = "0dbac7ce-a6fa-466e-b6ba-173cf2dec98e";
  const DE_ID = "345a1cf0-e4de-42a9-9c72-ed16826b9067";
  const FR_ID = "f0f0f0f0-1111-4222-8333-444444444444";
  const PL_ID = "a1a1a1a1-2222-4333-8444-555555555555";
  const CATHAR = "1ed2d8e0-462b-468e-8fd3-1f3c6d99fb8a"; // Brutal Cathar, shard 1
  const YUKORA = "10026343-a8cd-4a99-b4d9-ff7611f52052"; // Yukora, the Prisoner, shard 1
  const TUNNELER = "1005bc16-8a6a-476a-a647-4ed40d2e96de"; // Goblin Tunneler, shard 1
  const BOLT = "4457ed35-7c10-48c8-9776-456485fdf070"; // Lightning Bolt, shard 4

  const cardUrl = (id: string) => `https://cards.scryfall.io/normal/front/${id[0]}/${id[1]}/${id}.jpg`;
  const entry = (id: string) => ({ id, faces: [{ small: cardUrl(id), normal: cardUrl(id), art_crop: cardUrl(id) }] });
  const printing = (id: string): PrintingEntry => ({
    id, set: "mid", set_name: "Innistrad: Midnight Hunt", collector_number: "7", released_at: "2021-09-24",
    border_color: "black", frame_effects: [], full_art: false,
    faces: [{ small: cardUrl(id), normal: cardUrl(id), art_crop: cardUrl(id) }],
  });
  /** Cathar, Tunneler and Bolt have art in every language; Yukora has none (absent from the shard). */
  const art = (lang: string): LocaleArtFixture => {
    const localized = entry(lang === "fr" ? FR_ID : lang === "de" ? DE_ID : PL_ID);
    return { [CATHAR]: { [EN_ID]: localized }, [TUNNELER]: { [EN_ID]: localized }, [BOLT]: { [EN_ID]: localized } };
  };
  const lookup = (oracleId: string, language: string) => ({ cardName: "", oracleId, faceIndex: 0, offline: false, language });

  function stubLocaleArt(answer: (url: string) => Response | undefined = () => undefined) {
    const fetchMock = vi.fn(async (url: string, _init?: RequestInit) =>
      answer(url) ?? localeArtFixtureResponse(art, url) ?? new Response(null, { status: 404 }));
    vi.stubGlobal("fetch", fetchMock);
    const calls = () => fetchMock.mock.calls.map(([url]) => String(url));
    return { fetchMock, calls, privateCalls: () => calls().filter((url) => url.includes("phase-owner-art=1")) };
  }

  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it.each(["canonical locale first", "owner locale first"] as const)(
    "keeps at most two parsed shards in flight across the canonical and owner readers (%s)",
    async (order) => {
      const mod = await loadScryfallModule();
      // Phase 2 keeps a "warmed" family for the tab, so the canonical install below starts no warm.
      vi.stubGlobal("fetch", vi.fn(async (url: string) =>
        localeArtFixtureResponse({}, url) ?? new Response(null, { status: 404 })));
      expect(await mod.warmLocaleArtShards("de")).toBe("warmed");

      let open!: () => void;
      const gate = new Promise<void>((resolve) => { open = resolve; });
      const shardRequests: string[] = [];
      let inFlight = 0;
      let peak = 0;
      vi.stubGlobal("fetch", vi.fn(async (input: string) => {
        const url = new URL(input, "http://localhost/");
        const response = printingsFixtureResponse({ [WITNESS_ORACLE]: WITNESS_ROWS }, url.href)
          ?? localeArtFixtureResponse(art, url.href);
        if (!response) return new Response(null, { status: 404 });
        if (url.pathname.includes("-shard-") || url.pathname.includes(".shard-")) {
          shardRequests.push(url.pathname + url.search);
        }
        inFlight += 1;
        peak = Math.max(peak, inFlight);
        await gate;
        const json = response.json.bind(response);
        response.json = async () => {
          try {
            return await json();
          } finally {
            inFlight -= 1;
          }
        };
        return response;
      }));
      const reader = mod.createOwnerArtCatalogReader();
      try {
        const canonical = () => mod.loadLocaleArt("de", CATHAR);
        const owner = () => reader.prepareLocale("de", BOLT, false);
        const work: Array<Promise<unknown>> = order === "canonical locale first"
          ? [canonical(), owner()]
          : [owner(), canonical()];
        work.push(mod.getCardPrintings(WITNESS_ORACLE));

        await vi.waitFor(() => expect(shardRequests).toHaveLength(2));
        for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setTimeout(resolve, 0));
        expect(shardRequests).toHaveLength(2);
        expect(inFlight).toBe(2);

        open();
        await Promise.all(work);
        // No warm request: the three reads only, one of them the owner's private read.
        expect(shardRequests).toHaveLength(3);
        expect(shardRequests.filter((request) => request.includes("phase-owner-art=1"))).toHaveLength(1);
        expect(peak).toBe(2);
        // Reach guards: all three completed.
        expect(mod.isLocaleArtReady("de", CATHAR)).toBe(true);
        expect(reader.imageUrl(printing(EN_ID), 0, "normal", "de", BOLT)).toBe(cardUrl(DE_ID));
        expect((await mod.getCardPrintings(WITNESS_ORACLE)).length).toBeGreaterThan(0);
      } finally {
        reader.release();
      }
    },
  );

  it("coalesces private reads per shard, keeps only the oracles asked for, and leaves canonical state alone", async () => {
    const mod = await loadScryfallModule();
    const { fetchMock, privateCalls } = stubLocaleArt();
    const first = mod.createOwnerArtCatalogReader();
    const second = mod.createOwnerArtCatalogReader();
    try {
      await Promise.all([first.prepareLocale("fr", CATHAR, false), second.prepareLocale("fr", YUKORA, false)]);
      expect(fetchMock).toHaveBeenCalledTimes(1);
      expect(privateCalls()).toHaveLength(1);
      expect(new URL(privateCalls()[0]).pathname + new URL(privateCalls()[0]).search)
        .toBe(`${mod.localeArtShardUrl("fr", "1")}?phase-owner-art=1`);
      expect(fetchMock.mock.calls[0][1]).toEqual({ cache: "no-store" });
      expect(first.imageUrl(printing(EN_ID), 0, "normal", "fr", CATHAR)).toBe(cardUrl(FR_ID));
      // The canonical loader is untouched.
      expect(mod.isLocaleArtReady("fr", CATHAR)).toBe(false);

      // A shard-mate nobody asked for was not kept, so it reads again; an oracle asked for was kept.
      await first.prepareLocale("fr", TUNNELER, false);
      expect(privateCalls()).toHaveLength(2);
      await first.prepareLocale("fr", CATHAR, false);
      expect(privateCalls()).toHaveLength(2);
    } finally {
      vi.useFakeTimers();
      first.release();
      second.release();
    }
    // Last-consumer release keeps the snapshot for 2000 ms, then drops it.
    await vi.advanceTimersByTimeAsync(2000);
    vi.useRealTimers();
    const third = mod.createOwnerArtCatalogReader();
    try {
      await third.prepareLocale("fr", CATHAR, false);
      expect(privateCalls()).toHaveLength(3);
    } finally {
      third.release();
    }
  });

  it("prefers resident canonical art per oracle, without a private read", async () => {
    const mod = await loadScryfallModule();
    const { privateCalls } = stubLocaleArt();
    const reader = mod.createOwnerArtCatalogReader();
    try {
      const keyBefore = reader.read(lookup(CATHAR, "fr")).key;
      await mod.loadLocaleArt("fr", CATHAR);
      await reader.prepareLocale("fr", CATHAR, false);
      expect(privateCalls()).toHaveLength(0);
      expect(reader.imageUrl(printing(EN_ID), 0, "normal", "fr", CATHAR)).toBe(cardUrl(FR_ID));
      expect(reader.read(lookup(CATHAR, "fr")).key).not.toBe(keyBefore);

      // Positive: canonical art has no Bolt, so the owner reads Bolt's shard privately.
      await reader.prepareLocale("fr", BOLT, false);
      expect(privateCalls()).toHaveLength(1);
    } finally {
      reader.release();
    }
  });

  it("reads the shard from CacheStorage only while offline", async () => {
    const mod = await loadScryfallModule();
    const fr1 = mod.localeArtShardUrl("fr", "1");
    const match = vi.fn(async (url: string) =>
      url === fr1 ? localeArtFixtureResponse(art, url) : undefined);
    vi.stubGlobal("caches", { match });
    const { fetchMock, privateCalls } = stubLocaleArt();
    const reader = mod.createOwnerArtCatalogReader();
    try {
      await reader.prepareLocale("fr", CATHAR, true);
      expect(match).toHaveBeenCalledWith(fr1);
      expect(fetchMock).not.toHaveBeenCalled();
      expect(reader.imageUrl(printing(EN_ID), 0, "normal", "fr", CATHAR)).toBe(cardUrl(FR_ID));

      // A cache miss offline: no fetch, English.
      await reader.prepareLocale("fr", BOLT, true);
      expect(fetchMock).not.toHaveBeenCalled();
      expect(reader.imageUrl(printing(EN_ID), 0, "normal", "fr", BOLT)).toBe(cardUrl(EN_ID));
      // Online after the miss: one private read.
      await reader.prepareLocale("fr", BOLT, false);
      expect(privateCalls()).toHaveLength(1);
      expect(reader.imageUrl(printing(EN_ID), 0, "normal", "fr", BOLT)).toBe(cardUrl(FR_ID));
    } finally {
      reader.release();
    }
  });

  it.each(["en", "pl"])("reads nothing for %s, a language without an art family", async (lang) => {
    const mod = await loadScryfallModule();
    const { fetchMock } = stubLocaleArt();
    const reader = mod.createOwnerArtCatalogReader();
    try {
      await mod.loadLocaleArt("de", CATHAR);
      // The read plus the warm.
      const before = fetchMock.mock.calls.length;
      await reader.prepareLocale(lang, CATHAR, false);
      expect(fetchMock).toHaveBeenCalledTimes(before);
      expect(reader.imageUrl(printing(EN_ID), 0, "normal", lang, CATHAR)).toBe(cardUrl(EN_ID));
      // Reach guard: the German art is resident and the owner path applies it.
      expect(reader.imageUrl(printing(EN_ID), 0, "normal", "de", CATHAR)).toBe(cardUrl(DE_ID));
    } finally {
      reader.release();
    }
  });

  it("does not read privately a shard the canonical loader found not served", async () => {
    const mod = await loadScryfallModule();
    const fr1 = mod.localeArtShardUrl("fr", "1");
    const { privateCalls } = stubLocaleArt((url) => url === fr1 ? new Response(null, { status: 404 }) : undefined);
    const reader = mod.createOwnerArtCatalogReader();
    try {
      await mod.loadLocaleArt("fr", CATHAR);
      await reader.prepareLocale("fr", YUKORA, false);
      expect(privateCalls()).toHaveLength(0);
      expect(reader.imageUrl(printing(EN_ID), 0, "normal", "fr", YUKORA)).toBe(cardUrl(EN_ID));

      // Positive: another shard is read privately.
      await reader.prepareLocale("fr", BOLT, false);
      expect(privateCalls()).toHaveLength(1);
    } finally {
      reader.release();
    }
  });
});

describe("logArtCard", () => {
  const named = (name: string, type_line: string, extra: object = {}) => ({
    ...validCardEntry(), name, face_names: [name.toLowerCase()], type_line, ...extra,
  });

  it("uses cached and resident art catalogs without fetching", async () => {
    const ref = { scryfall_id: "test-spirit", preset_id: "spirit" };
    const fetchCatalog = vi.fn();
    const match = vi.fn((url: string) => url === __SCRYFALL_DATA_URL__
      ? jsonResponse({ "lightning bolt": validCardEntry() })
      : jsonResponse({
        "scryfall:test-spirit": { face_names: ["spirit"], faces: [{ art_crop: "/spirit.jpg" }] },
      }));
    vi.stubGlobal("fetch", fetchCatalog);
    vi.stubGlobal("caches", { match });
    try {
      const mod = await loadScryfallModule();
      const cacheOnly = { cacheOnly: true };
      await mod.loadScryfallData(cacheOnly);
      expect(mod.logArtCard("Lightning Bolt")?.name).toBe("Lightning Bolt");
      await expect(mod.fetchTokenImageAssetByRef(ref, "art_crop", "Spirit", cacheOnly))
        .resolves.toEqual({ src: "/spirit.jpg", faceIndex: 0 });
      expect(match.mock.calls).toEqual([[__SCRYFALL_DATA_URL__], [__SCRYFALL_TOKEN_IMAGES_URL__]]);

      match.mockClear();
      await mod.loadScryfallData(cacheOnly);
      await mod.fetchTokenImageAssetByRef(ref, "art_crop", "Spirit", cacheOnly);
      expect(match).not.toHaveBeenCalled();
      expect(fetchCatalog).not.toHaveBeenCalled();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("fetches a missing art catalog only on the online retry", async () => {
    const ref = { scryfall_id: "test-spirit", preset_id: "spirit" };
    const fetchCatalog = vi.fn(async (url: string) => url === __SCRYFALL_DATA_URL__
      ? jsonResponse({ "lightning bolt": validCardEntry() })
      : jsonResponse({
        "scryfall:test-spirit": { face_names: ["spirit"], faces: [{ art_crop: "/spirit.jpg" }] },
      }));
    vi.stubGlobal("caches", { match: vi.fn() });
    vi.stubGlobal("fetch", fetchCatalog);
    try {
      const mod = await loadScryfallModule();
      await expect(mod.loadScryfallData({ cacheOnly: true })).resolves.toBeNull();
      await expect(mod.fetchTokenImageAssetByRef(ref, "art_crop", "Spirit", { cacheOnly: true })).resolves.toBeNull();
      expect(fetchCatalog).not.toHaveBeenCalled();

      await mod.loadScryfallData();
      expect(mod.logArtCard("Lightning Bolt")?.name).toBe("Lightning Bolt");
      await expect(mod.fetchTokenImageAssetByRef(ref, "art_crop", "Spirit"))
        .resolves.toEqual({ src: "/spirit.jpg", faceIndex: 0 });
      expect(fetchCatalog.mock.calls).toEqual([[__SCRYFALL_DATA_URL__], [__SCRYFALL_TOKEN_IMAGES_URL__]]);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("places a name only when it stands for one card", async () => {
    const delver = named("Delver of Secrets // Insectile Aberration", "Creature — Human Wizard // Creature — Human Insect", {
      face_names: ["delver of secrets", "insectile aberration"], colors: ["U"],
    });
    global.fetch = vi.fn().mockResolvedValue(jsonResponse({
      "delver of secrets": delver,
      "llanowar elves": named("Llanowar Elves", "Creature — Elf Druid"),
      "token:llanowar elves": named("Llanowar Elves", "Token Creature — Elf Druid"),
      "emeritus of conflict": named("Emeritus of Conflict // Lightning Bolt", "Creature // Instant", {
        face_names: ["emeritus of conflict", "lightning bolt"], oracle_id: "emeritus",
      }),
      "lightning bolt": validCardEntry(),
      scrap: named("Scrap", "Instant"),
      start: named("Start // Finish", "Instant // Instant", { face_names: ["start", "finish"], oracle_id: "start-finish" }),
      fire: named("Fire // Ice", "Instant // Instant", { face_names: ["fire", "ice"], oracle_id: "fire-ice" }),
      "start // fire": named("Start // Fire", "Instant // Sorcery", { face_names: ["start", "fire"], oracle_id: "start-fire" }),
      "token:scrap": named("Scrap", "Token Artifact"),
      treasure: named("Treasure", "Card", { layout: "front_card" }),
    }));
    const { loadScryfallData, logArtCard } = await loadScryfallModule();
    await loadScryfallData();

    expect(logArtCard("Delver of Secrets")?.faceIndex).toBe(0);
    // The data has no key for a back face; its card is found by the face list.
    expect(logArtCard("Insectile Aberration")).toMatchObject({ faceIndex: 1, name: delver.name });
    // A token that copies the card is that card; a different one is not.
    expect(logArtCard("Llanowar Elves")).not.toBeNull();
    expect(logArtCard("Scrap")).toBeNull();
    // Half of two different cards.
    expect(logArtCard("Fire")).toBeNull();
    // The first half of two different cards.
    expect(logArtCard("Start")).toBeNull();
    // Not the card that merely has a face of that name.
    expect(logArtCard("Lightning Bolt")).toMatchObject({ name: "Lightning Bolt", faceIndex: 0 });
    expect(logArtCard("Treasure")).toBeNull();
    expect(logArtCard("No Such Card")).toBeNull();
  });
});

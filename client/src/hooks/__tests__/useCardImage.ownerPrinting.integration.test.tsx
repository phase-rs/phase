import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { useState } from "react";
import { MemoryRouter } from "react-router";
import * as engineRuntime from "../../services/engineRuntime";
import { act, cleanup, fireEvent, render, renderHook, screen, within, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import init, {
  clear_game_state, clear_replay_playback, export_game_state_json, export_replay_log,
  get_filtered_game_state, get_game_state, get_legal_actions_for_viewer_js, initialize_game,
  initialize_multiplayer_host_game, load_card_database,
  load_replay_for_playback, replay_header_js, replay_seek_js, restore_game_state, set_multiplayer_mode, submit_action,
} from "@wasm/engine";
import { getSharedAdapter } from "../../adapter/wasm-adapter";
import type { CardPrinting, GameAction, GameObject, GameState } from "../../adapter/types";
import { DeckBuilder } from "../../components/deck-builder/DeckBuilder";
import { DeckList } from "../../components/deck-builder/DeckList";
import { DeckStack } from "../../components/deck-builder/DeckStack";
import { useDeckBuilder } from "../../components/deck-builder/useDeckBuilder";
import { installFifoWebLocks, resetSavedDeckLibraryForTests, uninstallWebLocks } from "../../test/helpers/webLocks";
import { DeckCardContextMenu } from "../../components/deck-builder/DeckCardContextMenu";
import { restoreGameState } from "../../game/dispatch";
import { PrintingPickerModal } from "../../components/deck-builder/PrintingPickerModal";
import { CardImage } from "../../components/card/CardImage";
import { CardPreview, type CardHoverInfo } from "../../components/card/CardPreview";
import { MyDecks } from "../../components/menu/MyDecks";
import { ACTIVE_DECK_KEY, loadActiveDeck, loadSavedDeck, STORAGE_KEY_PREFIX } from "../../constants/storage";
import { addOneCopy, parseMtgaDeck, type FinishIntent } from "../../services/deckParser";
import { submitDeckList, submitParsedDeck, type SubmissionArtSnapshot, type SubmissionDeck } from "../../services/deckSubmission";
import { fetchCardImageByOracleId, getCanonicalFinishPrinting, getCardPrintings, type PrintingEntry } from "../../services/scryfall";
import type { VisualPackBackend } from "../../services/visualPacks/backend";
import { encodeCandidateKey } from "../../services/visualPacks/candidateKeys";
import { assetKey, catalogRoot, decodeCandidateKey, installedRevision, packId } from "../../services/visualPacks/types";
import type { ResolutionKey, ResolutionResponse, RevisionEvent } from "../../services/visualPacks/types";
import { useConnectivityStore } from "../../stores/connectivityStore";
import { useGameStore } from "../../stores/gameStore";
import { FORMAT_DEFAULTS } from "../../stores/multiplayerStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useCardImage } from "../useCardImage";

const forestOracle = "b34bb2dc-c1af-4d77-b0b3-a0fb342a5fc6";
const forest = {
  name: "Forest", scryfall_oracle_id: forestOracle, mana_cost: { type: "NoCost" },
  card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
  keywords: [], abilities: [], triggers: [], static_abilities: [], replacements: [],
};
const slotZero = "3279314f-d639-4489-b2ab-3621bb3ca64b";
const slotOne = "a4df3e89-610c-4f42-a93a-e694342307cc";
const alias = "5ac2dbbc-8bf4-45fd-a5c1-7597c885fc6b";
const newest = "b460f5f7-c7c9-400c-8419-23d614f45bf9";
const viewer = "a305e44f-4253-4754-b83f-1e34103d77b0";
const canonicalForest: PrintingEntry = {
  id: "2e781bfd-f8cb-4d20-b977-4359f3a21311", set: "mdd", collector_number: "301",
  set_name: "Marvel: Darkhold Destiny", released_at: "2027-04-09",
  games: ["paper", "mtgo", "arena"], finishes: ["nonfoil", "foil"],
  border_color: "black", frame_effects: [], full_art: false,
  faces: [{ normal: imageUrl("2e781bfd-f8cb-4d20-b977-4359f3a21311") }],
};
const entries: PrintingEntry[] = [
  { id: newest, set: "ecl", collector_number: "273", released_at: "2026-01-23" },
  { id: viewer, set: "tla", collector_number: "286", released_at: "2025-11-21" },
  { id: slotOne, set: "m21", collector_number: "273", released_at: "2020-07-03" },
  { id: slotZero, set: "m21", collector_number: "272", released_at: "2020-07-03" },
  { id: alias, set: "m12", collector_number: "247", released_at: "2011-07-15" },
].map((entry) => ({
  ...entry, set_name: entry.set, border_color: "black", frame_effects: [], full_art: false,
  faces: [{ normal: `https://images.example/${entry.id}.jpg` }],
}));
const oracleEntry = {
  oracle_id: forestOracle, name: "Forest", face_names: ["forest"], layout: "normal",
  mana_cost: "", cmc: 0, type_line: "Basic Land — Forest", colors: [], color_identity: ["G"],
  keywords: [], faces: [{ normal: "/ordinary-forest.jpg", orientation: "portrait" }],
};
const list: SubmissionDeck = { main_deck: ["Forest", "Forest"], sideboard: [], commander: [] };
const plain: SubmissionArtSnapshot = { artChain: [], artOverrides: {} };
const viewerPin = { scryfallId: viewer, setCode: "tla", collectorNumber: "286" };
const installedPack = packId("curated");
const locations = new Map<string, string>();
const revisionListeners = new Set<(event: RevisionEvent) => void>();
let revision = installedRevision("0");
let revisionNumber = 0;
let beforeResolve: ((keys: ResolutionKey[]) => Promise<void>) | undefined;

const resolveAssets = vi.fn(async (keys: ResolutionKey[]): Promise<ResolutionResponse> => {
  await beforeResolve?.(keys);
  return {
    revision,
    entries: keys.map((key, ordinal) => {
      const url = locations.get(key.key);
      return {
        ordinal, key,
        matches: url ? [{
          packId: installedPack, assetKey: assetKey("asset:v1:exact_printing:QQ"),
          catalogRoot: catalogRoot("a".repeat(64)), url, media: "image/jpeg",
        }] : [],
      };
    }),
  };
});
const backend = {
  resolve: resolveAssets,
  async subscribeRevision(listener: (event: RevisionEvent) => void) {
    revisionListeners.add(listener);
    return () => { revisionListeners.delete(listener); };
  },
} as unknown as VisualPackBackend;
vi.mock("../../services/platform", async (original) => ({
  ...await original<typeof import("../../services/platform")>(),
  loadVisualPackBackend: async () => backend,
}));

function install(id: string, url: string) {
  for (const rung of ["small", "normal"] as const) {
    locations.set(encodeCandidateKey("english_printing", [id, 0, "full_card", rung]), url);
  }
}
function requestsExact(keys: ResolutionKey[], id: string) {
  return keys.some((key) => key.kind === "candidate" && decodeCandidateKey(key.key)[1][0] === id);
}
function exactRequested(id: string) {
  return resolveAssets.mock.calls.some(([keys]) => requestsExact(keys, id));
}
const singletonName = "Seedship Agrarian";
const singletonOracle = "003d9c17-5d5c-469f-ad87-d78faf55e025";
const singletonId = "2fc7946d-37b0-4dc8-9daa-8d2204d8e4d2";
const palinchronName = "Palinchron";
const palinchronOracle = "0023888e-7bec-43e0-8dee-d1a4eb94b372";
const palinchronDigitalId = "ef772879-44aa-428d-8c12-50d38f8bac80";
const huatliName = "Huatli, Dinosaur Knight";
const huatliOracle = "04aa210a-235f-4e07-87d1-0d28cdf6888b";
const huatliId = "6a5a6f7b-149d-46d3-9814-d38a302db17c";
const huatliPrinting: PrintingEntry = {
  id: huatliId, set: "xln", set_name: "Ixalan", collector_number: "285",
  released_at: "2017-09-29", border_color: "black", frame_effects: [], full_art: false,
  games: ["arena", "paper", "mtgo"], finishes: ["foil"], promo_types: ["planeswalkerdeck"],
  faces: [{ normal: imageUrl(huatliId) }],
};

function imageUrl(id: string) {
  return `https://cards.scryfall.io/normal/front/${id[0]}/${id[1]}/${id}.jpg`;
}

function canonicalEntry(name: string, oracleId: string, printingId: string) {
  return {
    ...oracleEntry, name, oracle_id: oracleId, face_names: [name.toLowerCase()],
    faces: [{ normal: imageUrl(printingId) }],
  };
}

const minstrelName = "The Wandering Minstrel";
const minstrelOracle = "e6e6e3d2-f2fb-46a1-8798-13a2f2efe8cc";
const rograkhName = "Rograkh, Son of Rohgahh";
const rograkhOracle = "584cee10-f18c-4633-95cc-f2e7a11841ac";
const rograkhAlias = "ROGRAKH, SON OF ROHGAHH";
function commanderPrinting(
  id: string, set: string, collector_number: string, finishes: string[],
): PrintingEntry {
  return {
    ...entries[0], id, set, collector_number, finishes, games: ["paper", "mtgo"],
    faces: [{ normal: imageUrl(id) }],
  };
}
const minstrelCanonical = commanderPrinting("77bc419d-ff69-4e7c-afe6-faca383a5ed7", "fin", "249", ["nonfoil", "foil"]);
const minstrelFoil = commanderPrinting("f39b9892-9b82-4dea-bae0-e1735618341e", "fin", "403", ["nonfoil", "foil"]);
const rograkhCanonical = commanderPrinting("a4fab67f-00c2-4125-9262-d21a29411797", "cmr", "197", ["nonfoil", "foil"]);
const rograkhEtched = commanderPrinting("c7e7c27a-47e4-47d1-90b3-88a936839cbc", "cmr", "575", ["etched"]);
const gandalfName = "Gandalf the Grey";
const gandalfOracle = "dfd12e3c-2b2a-4461-a08d-09d4e6c4626e";
const gandalfPinned = commanderPrinting("e2b975e6-e709-481f-bfbc-41a832508283", "ltr", "207", ["nonfoil", "foil"]);
const gandalfPicked = commanderPrinting("d0ff7dea-1ed2-4987-b42a-6d1d8c493f5a", "ltr", "322", ["nonfoil", "foil"]);

const ardennName = "Ardenn, Intrepid Archaeologist";
const ardennOracle = "7c521612-21c6-4c4b-b10e-66e70928609b";
const wilsonName = "Wilson, Refined Grizzly";
const wilsonOracle = "d2766fd7-5cf9-4037-9f34-9ae3982c613a";
const giantsName = "Raised by Giants";
const giantsOracle = "1682cf24-17a3-49ad-8b6f-9b7f13ebf53c";
const ardennEtchedPrinting = commanderPrinting("6eb712a0-b648-460b-8d3d-7d920ed11a8c", "cmr", "549", ["etched"]);
const wilsonFoilPrinting = commanderPrinting("fb3ebc0c-ae58-46c9-addc-a91d32201a95", "clb", "411", ["nonfoil", "foil"]);
const giantsFoilPrinting = commanderPrinting("11c93414-935e-462b-ad89-27ca21d01bf9", "clb", "250", ["nonfoil", "foil"]);
const giantsEtchedPrinting = commanderPrinting("dc9caae7-fb67-42bf-bee0-b935a1b88d79", "clb", "520", ["etched"]);

function response(input: string) {
  if (new URL(input, document.baseURI).pathname.endsWith("/scryfall-printings-singletons.json")) {
    return Response.json({
      [singletonOracle]: singletonPrinting, [palinchronOracle]: palinchronPaper,
      [huatliOracle]: huatliPrinting,
    });
  }
  if (input.includes("scryfall-printings")) {
    return Response.json({
      [forestOracle]: [...entries, canonicalForest], [witnessOracle]: [witnessAlternate, witnessPrinting], [shelobOracle]: [shelobPrinting],
      [palinchronOracle]: [palinchronDigital, palinchronPaper],
      [minstrelOracle]: [minstrelCanonical, minstrelFoil], [rograkhOracle]: [rograkhCanonical, rograkhEtched],
      [gandalfOracle]: [gandalfPinned, gandalfPicked],
      [ardennOracle]: [ardennEtchedPrinting], [wilsonOracle]: [wilsonFoilPrinting], [giantsOracle]: [giantsEtchedPrinting, giantsFoilPrinting],
      [medallionOracle]: [medallionPrinting, normalMedallionPrinting], [lurrusOracle]: [lurrusPrinting], [signetOracle]: [signetPrinting],
    });
  }
  if (input.includes("scryfall-data")) return Response.json({
    [forestOracle]: canonicalEntry("Forest", forestOracle, canonicalForest.id),
    forest: canonicalEntry("Forest", forestOracle, canonicalForest.id),
    [singletonOracle]: canonicalEntry(singletonName, singletonOracle, singletonId),
    [palinchronOracle]: canonicalEntry(palinchronName, palinchronOracle, palinchronDigitalId),
    "pearl medallion": canonicalEntry("Pearl Medallion", medallionOracle, normalMedallionPrinting.id),
    [medallionOracle]: canonicalEntry("Pearl Medallion", medallionOracle, normalMedallionPrinting.id),
    [witnessOracle]: canonicalEntry(witnessName, witnessOracle, witnessPrinting.id),
    [huatliOracle]: canonicalEntry(huatliName, huatliOracle, huatliId),
    [minstrelOracle]: canonicalEntry(minstrelName, minstrelOracle, minstrelCanonical.id),
    [gandalfOracle]: canonicalEntry(gandalfName, gandalfOracle, gandalfPinned.id),
    [gandalfName.toLowerCase()]: {
      ...canonicalEntry(gandalfName, gandalfOracle, gandalfPinned.id), cmc: 5,
    },
    [rograkhOracle]: canonicalEntry(rograkhName, rograkhOracle, rograkhCanonical.id),
    [rograkhName.toLowerCase()]: { ...canonicalEntry(rograkhName, rograkhOracle, rograkhCanonical.id), cmc: 0 },
    [ardennName.toLowerCase()]: { ...canonicalEntry(ardennName, ardennOracle, ardennEtchedPrinting.id), cmc: 3 },
    [wilsonName.toLowerCase()]: { ...canonicalEntry(wilsonName, wilsonOracle, wilsonFoilPrinting.id), cmc: 2 },
    [giantsName.toLowerCase()]: { ...canonicalEntry(giantsName, giantsOracle, giantsEtchedPrinting.id), cmc: 6 },
  });
  if (input.includes("card-data.json")) return Response.json({ forest });
  return new Response(null, { status: 404 });
}

beforeAll(async () => {
  const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
  const module = await WebAssembly.compile(bytes);
  expect((await init({ module_or_path: module })).memory).toBeInstanceOf(WebAssembly.Memory);
  vi.stubGlobal("Worker", class {
    constructor() { throw new Error("force the production main-thread fallback"); }
  });
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) => response(String(input))));
  vi.stubGlobal("caches", { match: async (input: string) => response(input) });
  await getSharedAdapter().initialize();
}, 60_000);

it("reopens a saved singleton foil when the catalogs are served offline from cache", async () => {
  await getSharedAdapter().warmCardDatabase();
  expect(load_card_database(JSON.stringify(await realFinishCards(singletonName)))).toBe(3);
  const name = "Saved EOE foil";
  const storageKey = STORAGE_KEY_PREFIX + name;
  const saved = parseMtgaDeck(`Deck\n1 ${singletonName} *F*`);
  const urls = ["/scryfall-data.json", "/scryfall-printings.json", "/scryfall-printings-singletons.json"];
  const onlineFetch = vi.mocked(fetch).getMockImplementation()!;
  const cached = new Map(await Promise.all(urls.map(async (url) => [
    url, await onlineFetch(url),
  ] as const)));
  expect([...cached.values()].every((value) => value.ok)).toBe(true);
  localStorage.setItem(storageKey, JSON.stringify(saved));
  useConnectivityStore.setState({ browserOnline: false });
  const cacheHit = vi.fn((input: RequestInfo | URL): Response => {
    const path = new URL(String(input), document.baseURI).pathname;
    return cached.get(path)?.clone() ?? Response.error();
  });
  vi.mocked(fetch).mockImplementation(async (input) => cacheHit(input));
  try {
    const reopened = loadSavedDeck(name);
    expect(reopened?.main).toEqual(saved.main);
    const deck = await submitParsedDeck(reopened!, plain);
    expect(cacheHit.mock.calls.some(([url]) => String(url).endsWith("/scryfall-printings-singletons.json"))).toBe(true);
    expect(deck.printings).toEqual([{
      name: singletonName, section: "main_deck", count: 1,
      printing: { set_code: "eoe", collector_number: "204", finish: { foil: "standard" } },
    }]);
  } finally {
    vi.mocked(fetch).mockImplementation(onlineFetch);
    localStorage.removeItem(storageKey);
    load_card_database(JSON.stringify({ forest }));
  }
}, 60_000);

it("restores raw and trusted finish values on both objects and detached printing rows", async () => {
  expect(load_card_database(JSON.stringify(await realFinishCards()))).toBe(2);
  try {
    const initial = initialize_game({
      player: {
        main_deck: [witnessName, ...Array<string>(6).fill("Forest")], sideboard: [],
        printings: [{
          section: "main_deck", name: witnessName, count: 1,
          printing: { set_code: "cmm", collector_number: "286" },
        }],
      },
      opponent: { main_deck: Array<string>(12).fill("Forest"), sideboard: [] },
    }, 42, FORMAT_DEFAULTS.Freeform, null, 2, 0);
    expect(initial.error).toBeUndefined();
    const visible = get_game_state().state as GameState;
    const id = visible.players[0].hand.find((id) => visible.objects[id].name === witnessName);
    expect(id).toBeDefined();
    const before = export_game_state_json();
    for (const [finish, resolved] of [
      [{ foil: "future-treatment" }, { foil: "standard" }],
      [{ foil: 7 }, "nonfoil"],
      [null, "nonfoil"],
      [{ foil: "surge", extension: true }, "nonfoil"],
      [undefined, undefined],
      [{ foil: "standard" }, { foil: "standard" }],
      ["etched", "etched"],
      [{ foil: "surge" }, { foil: "surge" }],
      ["a".repeat(255), "nonfoil"],
    ] as const) {
      for (const envelope of ["raw", "trusted"]) {
        const input = JSON.parse(before);
        const objectPrinting = input.state.objects[id!].printing;
        const poolRow = input.state.deck_pools.find((pool: { player: number }) => pool.player === 0).printings.rows[0];
        expect(poolRow).toMatchObject({ name: witnessName, count: 1, section: "main_deck" });
        expect(objectPrinting).toEqual({ set_code: "cmm", collector_number: "286" });
        if (finish !== undefined) {
          objectPrinting.finish = finish;
          poolRow.printing.finish = finish;
        }
        const expected = { ...objectPrinting };
        if (resolved !== undefined) expected.resolved_finish = resolved;
        objectPrinting.resolved_finish = resolved === "etched" ? "nonfoil" : "etched";
        clear_game_state();
        restore_game_state(JSON.stringify(envelope === "raw" ? input.state : input));
        const restored = get_filtered_game_state(0).state as GameState;
        expect(restored.players[0].hand).toContain(id);
        expect(restored.objects[id!]).toMatchObject({ id, owner: 0, zone: "Hand", name: witnessName });
        expect(restored.objects[id!].printing).toEqual(expected);
        const sibling = get_filtered_game_state(1).state as GameState;
        expect(sibling.objects[id!]).toMatchObject({ id, owner: 0, zone: "Hand", name: "Hidden Card" });
        expect(sibling.objects[id!].printing).toBeUndefined();
        expect(sibling.objects[id!]).not.toHaveProperty("base_printing");
        const exported = JSON.parse(export_game_state_json()).state;
        expect(exported.objects[id!].printing).toEqual(expected);
        expect(exported.deck_pools.find((pool: { player: number }) => pool.player === 0).printings.rows[0]).toEqual(poolRow);
      }
    }
  } finally {
    load_card_database(JSON.stringify({ forest }));
  }
}, 60_000);

it("validates external import printings before replacing the authoritative game", async () => {
  const cards = await realFinishCards(lurrusName);
  expect(load_card_database(JSON.stringify(cards))).toBe(3);
  const adapter = getSharedAdapter();
  const oldStore = useGameStore.getState();
  useGameStore.setState({ adapter, gameId: null });
  try {
    const printing = { set_code: "m21", collector_number: "272" };
    const seat = { main_deck: Array<string>(7).fill("Forest"), sideboard: [] };
    const loaded = initialize_game({
      player: { ...seat, printings: [{ section: "main_deck", name: "Forest", count: 1, printing }] },
      opponent: seat,
    }, 42, FORMAT_DEFAULTS.Freeform, null, 2, 0);
    expect(loaded.error).toBeUndefined();
    const candidate = JSON.parse(export_game_state_json());
    const saved = candidate.state;
    const id = Object.keys(saved.objects).find((key) => saved.objects[key].printing?.set_code === "m21"
      && saved.objects[key].printing?.collector_number === "272"
      && saved.objects[key].printing?.automatic_art_catalog_version === undefined);
    expect(id).toBeDefined();
    saved.players[0].companion = {
      card: { card: cards[lurrusName.toLowerCase()], count: 1 },
      used: true,
      printing: { set_code: "mul", collector_number: "181z" },
    };
    const poolIndex = saved.deck_pools.findIndex((pool: { player: number }) => pool.player === 0);
    expect(poolIndex).toBeGreaterThanOrEqual(0);
    const carriers = [
      [`objects.${id}.printing`, (state: typeof saved) => state.objects[id!].printing],
      [`objects.${id}.base_printing`, (state: typeof saved) => state.objects[id!].base_printing],
      [`deck_pools[${poolIndex}].printings.rows[0].printing`,
        (state: typeof saved) => state.deck_pools[poolIndex].printings.rows[0].printing],
      ["players[0].companion.printing", (state: typeof saved) => state.players[0].companion.printing],
    ] as const;
    for (const [, readPrinting] of carriers) expect(readPrinting(saved)).toBeDefined();

    clear_game_state();
    const current = initialize_game({
      player: { ...seat, main_deck: Array<string>(7).fill(witnessName) }, opponent: seat,
    }, 7, FORMAT_DEFAULTS.Freeform, null, 2, 0);
    expect(current.error).toBeUndefined();
    const before = export_game_state_json();
    for (const [path, readPrinting] of carriers) {
      const attempted = structuredClone(candidate);
      readPrinting(attempted.state).finish = "a".repeat(255);
      const refusal = await restoreGameState(attempted, { source: "external" });
      expect.soft(refusal, path)
        .toEqual(expect.stringContaining(`${path}.finish must be at most 256 compact JSON bytes`));
      expect.soft(export_game_state_json(), path).toBe(before);
    }

    const finish = { foil: 7, extension: [null, "opaque"] };
    for (const [, readPrinting] of carriers) readPrinting(saved).finish = finish;
    saved.deck_pools[poolIndex].printings.rows[0].printing =
      [printing.set_code, printing.collector_number, finish];
    expect(await restoreGameState(candidate, { source: "external" })).toBeNull();
    const after = JSON.parse(export_game_state_json()).state;
    expect(after.objects[id!].name).toBe("Forest");
    expect(after.players[0].hand).toContain(Number(id));
    for (const [, readPrinting] of carriers) expect(readPrinting(after).finish).toEqual(finish);
  } finally {
    useGameStore.setState(oldStore);
    load_card_database(JSON.stringify({ forest }));
  }
}, 60_000);

beforeEach(() => {
  beforeResolve = undefined;
  locations.clear();
  resolveAssets.mockClear();
  useConnectivityStore.setState({ forcedOffline: true, browserOnline: true });
  usePreferencesStore.setState({
    language: "en", showOwnerPrintings: true, artChain: [], artOverrides: { [forestOracle]: viewerPin },
  });
  install(viewer, "/viewer.jpg");
  install(slotZero, "/slot-zero.jpg");
  install(slotOne, "/slot-one.jpg");
  install(alias, "/alias.jpg");
  install(newest, "/newest.jpg");
  revision = installedRevision(String(++revisionNumber));
  for (const listener of revisionListeners) {
    listener({ cause: "install", revision, operationId: null, catalogRoot: null });
  }
});

afterEach(() => {
  cleanup();
  clear_replay_playback();
  clear_game_state();
});

const witnessName = "Eternal Witness";
const witnessOracle = "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c";
const witnessPrinting: PrintingEntry = {
  ...entries[0], id: "39704000-65d3-4d39-849e-a3b617376bbc",
  set: "cmm", set_name: "Commander Masters", collector_number: "286",
  games: ["paper"], finishes: ["foil", "nonfoil"],
  faces: [{ normal: imageUrl("39704000-65d3-4d39-849e-a3b617376bbc") }],
};
const witnessAlternate: PrintingEntry = {
  ...witnessPrinting, id: "f13553a6-d565-4c18-a60d-20021bc813e7",
  set: "m3c", set_name: "Modern Horizons 3 Commander", collector_number: "227",
  faces: [{ normal: imageUrl("f13553a6-d565-4c18-a60d-20021bc813e7") }],
};
const singletonPrinting: PrintingEntry = {
  ...witnessPrinting, id: singletonId, set: "eoe", set_name: "Edge of Eternities", collector_number: "204",
  faces: [{ normal: imageUrl(singletonId) }], games: ["paper", "arena", "mtgo"],
};
const palinchronDigital: PrintingEntry = {
  ...witnessPrinting, id: palinchronDigitalId, set: "vma", set_name: "Vintage Masters", collector_number: "86",
  games: ["mtgo"], faces: [{ normal: imageUrl(palinchronDigitalId) }],
};
const palinchronPaper: PrintingEntry = {
  ...witnessPrinting, id: "5621db3f-a9e7-4350-9c6a-0ba04a628947",
  set: "ulg", set_name: "Urza's Legacy", collector_number: "38",
};
const shelobName = "Shelob, Child of Ungoliant";
const shelobOracle = "8372115d-c963-4a41-8759-72f7f6a8935a";
const shelobPrinting: PrintingEntry = {
  ...witnessPrinting, id: "8d2138bd-da85-46af-8f22-fe8b737f6080",
  set: "ltr", set_name: "The Lord of the Rings: Tales of Middle-earth", collector_number: "785",
  finishes: ["foil"], promo_types: ["surgefoil", "universesbeyond", "boosterfun"],
  faces: [{ normal: "https://cards.scryfall.io/normal/front/8/d/8d2138bd-da85-46af-8f22-fe8b737f6080.jpg?1783913980" }],
};
const medallionOracle = "19015380-1332-4960-8cc6-0732009525a2";
const medallionPrinting: PrintingEntry = {
  ...witnessPrinting, id: "33eec8c7-0391-4d9d-a388-d4bbd11abf03",
  collector_number: "612", finishes: ["etched"], promo_types: ["boosterfun"],
};
const normalMedallionPrinting: PrintingEntry = {
  ...witnessPrinting, id: "f256e868-92b5-4506-b409-9e1190b049dd",
  collector_number: "401",
};
const lurrusName = "Lurrus of the Dream-Den";
const lurrusOracle = "3bc757c1-3adb-4321-8832-8e1cc9e687f7";
const lurrusPrinting: PrintingEntry = {
  ...witnessPrinting, id: "c2c9065c-54e5-473b-b2cd-f2826d92bc17",
  set: "mul", set_name: "Multiverse Legends", collector_number: "181z",
  games: ["paper"], finishes: ["foil"], promo_types: ["serialized", "doublerainbow"],
};
const signetName = "Arcane Signet";
const signetOracle = "0bc7f093-bef0-4f1a-852c-4b75ebf54838";
const signetPrinting: PrintingEntry = {
  ...witnessPrinting, id: "7b4b3e1c-1dc4-46d9-9234-f9d1d2ebb8f8",
  set: "fdc", set_name: "Foundations Commander", collector_number: "1",
  games: ["paper"], finishes: ["foil"], promo_types: ["startercollection"],
};

it("resolves paper eligibility and availability through the real engine binding", async () => {
  const { resolveDeckPrintingFinishes } = await import("@wasm/engine");
  const inputs = [
    { intent: "foil", games: ["mtgo"], finishes: ["nonfoil", "foil"] }, // ME4 186
    { intent: "foil", games: ["paper"], finishes: ["nonfoil"] }, // LEG 276
    { intent: "foil", games: ["paper", "mtgo"], finishes: ["nonfoil", "foil"] }, // CMM 286
    { intent: "etched", games: ["paper", "mtgo"], finishes: ["nonfoil", "foil"] }, // CMM 286
    { intent: "foil", games: ["paper", "mtgo"], finishes: ["etched"] }, // CMM 612
    { intent: "etched", games: ["paper", "mtgo"], finishes: ["etched"] }, // CMM 612
    { intent: "foil", games: ["paper", "mtgo"], finishes: ["foil"], promo_types: ["surgefoil"] }, // FIN 547
    { intent: "surge", games: ["paper", "arena", "mtgo"], finishes: ["nonfoil", "foil"] }, // FIN 243
    { intent: "foil", finishes: ["foil"] },
    { intent: "foil", games: ["paper"], finishes: ["future"] },
    { intent: "foil", games: ["paper"], finishes: ["future", "foil"] },
    { games: ["paper"], finishes: ["foil"], promo_types: ["surgefoil"] }, // LTR 785
    { games: ["paper"], finishes: ["etched"] }, // CMM 612
    { games: ["paper"], finishes: ["nonfoil", "foil"] }, // CMM 286
    { games: ["paper"], finishes: ["foil", "etched"] },
    { games: ["mtgo"], finishes: ["foil"] },
  ];
  expect(resolveDeckPrintingFinishes(inputs)).toEqual([
    "nonfoil", "nonfoil", { foil: "standard" }, "nonfoil", "etched", "etched",
    { foil: "surge" }, { foil: "standard" }, "nonfoil", "nonfoil", { foil: "standard" },
    { foil: "surge" }, "etched", "nonfoil", "nonfoil", "nonfoil",
  ]);
});

it("admits fresh finish rows through the real binding without dropping their neighbors", async () => {
  const { admitDeckPrintings } = await import("@wasm/engine");
  const pair = { set_code: "cmm", collector_number: "286" };
  const witness = { section: "main_deck", name: witnessName, count: 2 };
  const medallion = { section: "sideboard", name: "Pearl Medallion", count: 1 };
  const etched = { set_code: "cmm", collector_number: "612", finish: "etched" };
  const commander = { section: "commander", name: shelobName, count: 1 };
  const commanderArt = { set_code: "ltr", collector_number: "785", finish: { foil: "surge" } };
  const companion = { section: "companion", name: lurrusName, count: 1 };
  const companionArt = { set_code: "mul", collector_number: "181z" };
  const rows = [
    { ...witness, printing: { ...pair, finish: { foil: 7 } } },
    { ...medallion, printing: etched },
    { ...commander, printing: commanderArt },
    { ...companion, printing: { ...companionArt, finish: { foil: "standard" } } },
    { ...witness, count: 1, printing: { ...pair, finish: { foil: "future-treatment" } } },
  ];
  expect(admitDeckPrintings(rows)).toEqual([
    { ...witness, printing: pair },
    { ...medallion, printing: etched },
    { ...commander, printing: commanderArt },
    { ...companion, printing: companionArt },
    { ...witness, count: 1, printing: { ...pair, finish: { foil: "standard" } } },
  ]);
});

async function realFinishCards(...extraNames: string[]): Promise<Record<string, { oracle_text?: string }>> {
  const contents = await readFile(resolve(__dirname, "../../../public/card-data.json"), "utf8");
  const cards: Record<string, { oracle_text?: string }> = JSON.parse(contents);
  const witness = cards["eternal witness"];
  expect(witness.oracle_text).toContain("When this creature enters");
  return {
    "eternal witness": witness, forest: cards.forest,
    ...Object.fromEntries(extraNames.map((name) => [name.toLowerCase(), cards[name.toLowerCase()]])),
  };
}

it("renders the foil on the loaded opening-hand image of a real paper singleton", async () => {
  const adapter = getSharedAdapter();
  await adapter.warmCardDatabase();
  expect(load_card_database(JSON.stringify(await realFinishCards(singletonName)))).toBe(3);
  try {
    const parsed = parseMtgaDeck(`Deck
1 ${singletonName}
6 Forest`);
    const [entry, ...lands] = parsed.main;
    const renderFinish = vi.fn<(finish: FinishIntent | undefined) => void>();
    render(<DeckCardContextMenu x={20} y={20} cardName={singletonName} entry={entry}
      oracleId={singletonOracle} hasAlternates={false} hasOverride={false}
      onChooseArt={vi.fn()} onClearOverride={vi.fn()} onClose={vi.fn()} onFinish={renderFinish}
    />);

    expect(await screen.findByRole("menuitemradio", { name: "Normal" })).toBeChecked();
    expect(screen.queryByRole("menuitem", { name: "Choose Art…" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("menuitemradio", { name: "Foil" }));
    expect(renderFinish).toHaveBeenCalledWith("foil");
    expect(entry.sourcePrinting).toBeUndefined();

    const printing = { set_code: "eoe", collector_number: "204", finish: { foil: "standard" } };
    expect((await submitParsedDeck(parsed, plain)).printings).toBeUndefined();
    const deck = await submitParsedDeck({
      ...parsed, main: [{ ...entry, finishIntent: renderFinish.mock.calls[0][0] }, ...lands],
    }, plain);
    expect(deck.printings).toEqual([{ section: "main_deck", name: singletonName, count: 1, printing }]);
    expect((await submitParsedDeck(parseMtgaDeck(`Deck
1 ${singletonName} (EOE) 204 *F*`), plain)).printings)
      .toEqual(deck.printings);

    const initial = initialize_game({
      player: deck,
      opponent: { main_deck: Array<string>(7).fill("Forest"), sideboard: [] },
    }, 42, FORMAT_DEFAULTS.Freeform, null, 2, 0);
    expect(initial.error).toBeUndefined();
    const state = get_game_state().state as GameState;
    const hand = state.players[0].hand.map((id) => state.objects[id]);
    const card = hand.find((card) => card.name === singletonName)!;
    expect(card.printing).toEqual({ ...printing, resolved_finish: printing.finish });
    expect(await getCardPrintings(singletonOracle)).toEqual([]);

    useConnectivityStore.setState({ forcedOffline: false });
    render(<CardImage cardName={singletonName} {...imageProps(card)} />);
    const loadedImages = new WeakSet<HTMLImageElement>();
    await waitFor(() => {
      const image = screen.getByRole<HTMLImageElement>("img", { name: singletonName });
      expect(image).toHaveAttribute("src", imageUrl(singletonId));
      if (!loadedImages.has(image)) {
        loadedImages.add(image);
        Object.defineProperties(image, {
          complete: { value: true }, currentSrc: { value: image.src },
          naturalWidth: { value: 488 }, naturalHeight: { value: 680 },
          decode: { value: async () => {} },
        });
        fireEvent.load(image);
      }
      expect(image.nextElementSibling).toHaveAttribute("data-card-foil", "standard");
    });
  } finally {
    load_card_database(JSON.stringify({ forest }));
  }
}, 60_000);

it("carries the fixed foil for name-added Huatli XLN 285 into the opening hand with the same art", async () => {
  await getSharedAdapter().warmCardDatabase();
  expect(load_card_database(JSON.stringify(await realFinishCards(huatliName)))).toBe(3);
  try {
    const parsed = parseMtgaDeck("Deck\n6 Forest");
    parsed.main = addOneCopy(parsed.main, huatliName);
    const entry = parsed.main[1];
    expect(entry).toEqual({ name: huatliName, count: 1 });

    useConnectivityStore.setState({ forcedOffline: false });
    const baselineArt = await fetchCardImageByOracleId(huatliOracle, huatliName);
    expect(baselineArt).toBe(imageUrl(huatliId));
    const menu = render(<DeckCardContextMenu x={20} y={20} cardName={huatliName} entry={entry}
      oracleId={huatliOracle} hasAlternates={false} hasOverride={false}
      onChooseArt={vi.fn()} onClearOverride={vi.fn()} onClose={vi.fn()} onFinish={vi.fn()} />);
    const fixedFinish = await screen.findByRole("menuitemradio", { name: "Foil" });
    expect(fixedFinish).toBeChecked();
    expect(fixedFinish).toBeDisabled();
    menu.unmount();

    const deck = await submitParsedDeck(parsed, plain);
    const initial = initialize_game({
      player: deck,
      opponent: { main_deck: Array<string>(7).fill("Forest"), sideboard: [] },
    }, 42, FORMAT_DEFAULTS.Freeform, null, 2, 0);
    expect(initial.error).toBeUndefined();
    const state = get_game_state().state as GameState;
    const card = state.players[0].hand.map((id) => state.objects[id]).find(({ name }) => name === huatliName);
    expect(card?.printing).toEqual({ set_code: "xln", collector_number: "285", finish: { foil: "standard" }, resolved_finish: { foil: "standard" } });
    render(<CardImage cardName={huatliName} {...imageProps(card!)} />);
    await waitFor(() => expect(screen.getByRole("img", { name: huatliName })).toHaveAttribute("src", baselineArt));
  } finally {
    load_card_database(JSON.stringify({ forest }));
  }
}, 60_000);

it("keeps source-less Palinchron on VMA 86 without borrowing paper finishes from ULG 38", async () => {
  await getSharedAdapter().warmCardDatabase();
  expect(load_card_database(JSON.stringify(await realFinishCards(palinchronName)))).toBe(3);
  try {
    const parsed = parseMtgaDeck(`Deck\n1 ${palinchronName} *F*`);
    expect(await fetchCardImageByOracleId(palinchronOracle, palinchronName)).toBe(imageUrl(palinchronDigitalId));
    expect((await getCardPrintings(palinchronOracle)).map(({ set }) => set)).toEqual(["vma", "ulg"]);
    await act(async () => {
      render(<DeckCardContextMenu x={20} y={20} cardName={palinchronName} entry={parsed.main[0]}
        oracleId={palinchronOracle} hasAlternates hasOverride={false}
        onChooseArt={vi.fn()} onClearOverride={vi.fn()} onClose={vi.fn()} onFinish={vi.fn()} />);
    });
    expect(screen.getByRole("menuitem", { name: "Choose Art…" })).toBeEnabled();
    expect(screen.queryByRole("menuitemradio")).not.toBeInTheDocument();
    const deck = await submitParsedDeck(parsed, plain);
    expect(deck.main_deck).toEqual([palinchronName]);
    expect(deck.printings).toBeUndefined();
  } finally {
    load_card_database(JSON.stringify({ forest }));
  }
}, 60_000);

it.each(["menu", "picker"] as const)("submits one default-art Eternal Witness foil from the %s", async (control) => {
  usePreferencesStore.setState({ artOverrides: {} });
  await getSharedAdapter().warmCardDatabase();
  expect(load_card_database(JSON.stringify(await realFinishCards()))).toBe(2);
  try {
    const parsed = parseMtgaDeck(`Deck\n2 ${witnessName}`);
    const [entry] = parsed.main;
    const onFinish = vi.fn<(finish: FinishIntent | undefined, source?: typeof entry.sourcePrinting) => void>();
    const baselineArt = await fetchCardImageByOracleId(witnessOracle, witnessName);
    expect(baselineArt).toBe(imageUrl(witnessPrinting.id));
    expect((await submitParsedDeck(parsed, plain)).printings).toBeUndefined();
    if (control === "menu") {
      render(<DeckCardContextMenu x={20} y={20} cardName={witnessName} entry={entry}
        oracleId={witnessOracle} hasAlternates hasOverride={false}
        onChooseArt={vi.fn()} onClearOverride={vi.fn()} onClose={vi.fn()} onFinish={onFinish} />);
    } else {
      render(<PrintingPickerModal cardName={witnessName} oracleId={witnessOracle} entry={entry}
        onClose={vi.fn()} onApplyPrinting={onFinish} />);
    }
    fireEvent.click(await screen.findByRole(control === "menu" ? "menuitemradio" : "button", { name: "Foil" }));
    expect(onFinish.mock.calls).toHaveLength(1);
    const [finishIntent, source] = onFinish.mock.calls[0];
    expect(finishIntent).toBe("foil");
    expect(source).toBeUndefined();
    expect(entry.sourcePrinting).toBeUndefined();
    expect(usePreferencesStore.getState()).toMatchObject({
      artChain: [], artOverrides: {},
    });
    const deck = await submitParsedDeck({
      ...parsed, main: [{ ...entry, count: 1, finishIntent }, { ...entry, count: 1 }],
    }, plain);
    expect(deck.main_deck).toEqual([witnessName, witnessName]);
    expect(deck.printings).toEqual([{
      name: witnessName, section: "main_deck", count: 1,
      printing: { set_code: "cmm", collector_number: "286", finish: { foil: "standard" } },
    }]);
    useConnectivityStore.setState({ forcedOffline: false });
    const { result } = renderHook(() => useCardImage(witnessName, {
      oracleId: witnessOracle, ownerPrinting: deck.printings?.[0].printing,
    }));
    await waitFor(() => {
      expect(result.current.ownerFace?.printingId).toBe(witnessPrinting.id);
      expect(result.current.src).toBe(baselineArt);
    });
  } finally {
    load_card_database(JSON.stringify({ forest }));
  }
}, 60_000);

it("previews both saved Pearl Medallion printings in stack and list view and starts with both", async () => {
  const name = "Pearl Medallion";
  const deckName = "Two Medallion printings";
  const pin = { scryfallId: normalMedallionPrinting.id, setCode: "cmm", collectorNumber: "401" };
  usePreferencesStore.setState({ artOverrides: { [medallionOracle]: pin } });
  install(normalMedallionPrinting.id, "/medallion-401.jpg");
  install(medallionPrinting.id, "/medallion-612.jpg");

  await resetSavedDeckLibraryForTests();
  installFifoWebLocks();
  await getSharedAdapter().warmCardDatabase();
  const cards = await realFinishCards(name, "Plains");
  expect(load_card_database(JSON.stringify(cards))).toBe(4);
  try {
    const { result } = renderHook(() => useDeckBuilder({
      format: "Freeform", onFormatChange: vi.fn(), searchFilters: {} as never,
    }));
    act(() => {
      result.current.handleImport(parseMtgaDeck(`Deck\n2 ${name}\n58 Plains`));
      result.current.handleDeckNameChange(deckName);
    });
    const preview = vi.fn();
    const stack = () => <DeckStack deck={result.current.deck} commanders={[]}
      cardDataCache={result.current.cardDataCache} groupMode="type"
      onAddCard={vi.fn()} canAddCard={() => true} onRemoveCard={vi.fn()}
      onMoveCard={vi.fn()} onRemoveCommander={vi.fn()} onCardHover={preview}
      onChangePrinting={result.current.handleChangePrinting} />;
    const editor = render(stack());
    const initialImage = await screen.findByRole("img", { name });
    expect(initialImage).toHaveAttribute("src", "/medallion-401.jpg");
    await waitFor(() => {
      fireEvent.contextMenu(initialImage);
      expect(screen.getByRole("menuitem", { name: "Choose Art…" })).toBeEnabled();
    });
    fireEvent.click(screen.getByRole("menuitem", { name: "Choose Art…" }));
    fireEvent.click(await screen.findByRole("button", { name: /#612/ }));
    editor.unmount();

    await act(async () => expect(await result.current.handleSave()).toBe("saved"));
    act(() => result.current.handleImport({ main: [], sideboard: [] }));
    await act(async () => expect(await result.current.handleLoad(deckName)).toBe(true));
    const reopenedStack = render(stack());
    function tileImage(removeLabel: RegExp) {
      const tile = screen.getByRole("button", { name: removeLabel }).closest('[aria-haspopup="menu"]');
      expect(tile).toBeInstanceOf(HTMLElement);
      return within(tile as HTMLElement).getByRole("img", { name });
    }
    const editedLabel = /^Remove one Pearl Medallion \(CMM 612/;
    await waitFor(() => {
      expect(tileImage(/^Remove one Pearl Medallion$/)).toHaveAttribute("src", "/medallion-401.jpg");
      expect(tileImage(editedLabel)).toHaveAttribute("src", "/medallion-612.jpg");
    });
    fireEvent.click(tileImage(editedLabel));
    expect(preview).toHaveBeenLastCalledWith(expect.objectContaining({ name, scryfallId: medallionPrinting.id }));
    reopenedStack.unmount();

    function ListWithPreview() {
      const [hovered, setHovered] = useState<CardHoverInfo | null>(null);
      return <>
        <DeckList deck={result.current.deck} cardDataCache={result.current.cardDataCache}
          groupMode="type" onRemoveCard={vi.fn()} onIncrementCard={vi.fn()}
          canIncrementCard={() => true} onMoveCard={vi.fn()} onImport={vi.fn()} onCardHover={setHovered} />
        <CardPreview cardName={hovered?.name ?? null} scryfallId={hovered?.scryfallId}
          sourcePrinting={hovered?.sourcePrinting} />
      </>;
    }
    const list = render(<ListWithPreview />);
    for (const [removeLabel, image] of [
      [/^Remove one Pearl Medallion$/, "/medallion-401.jpg"],
      [editedLabel, "/medallion-612.jpg"],
    ] as const) {
      const row = screen.getByRole("button", { name: removeLabel }).closest("[data-card-name]");
      expect(row).toBeInstanceOf(HTMLElement);
      fireEvent.click(within(row as HTMLElement).getByText(name));
      await waitFor(() => expect(screen.getByRole("img", { name })).toHaveAttribute("src", image));
    }
    expect(usePreferencesStore.getState().artOverrides).toEqual({ [medallionOracle]: pin });
    list.unmount();

    const submitted = await submitParsedDeck(result.current.deck);
    const standard = { set_code: "cmm", collector_number: "401" };
    const etched = { set_code: "cmm", collector_number: "612", finish: "etched" };
    expect(submitted.printings).toEqual([
      { section: "main_deck", name, count: 1, printing: standard },
      { section: "main_deck", name, count: 1, printing: etched },
    ]);
    expect(submitted.main_deck).toHaveLength(60);
    // Seed 41 puts both Medallions in the owner's opening hand.
    const started = initialize_game({
      player: submitted, opponent: { main_deck: Array<string>(60).fill("Plains"), sideboard: [] },
    }, 41, FORMAT_DEFAULTS.FreeForAll, null, 2, 0);
    expect(started.error).toBeUndefined();
    expect(get_legal_actions_for_viewer_js(0).actions).toContainEqual(expect.objectContaining({ type: "MulliganDecision" }));
    const state = get_filtered_game_state(0).state as GameState;
    const stamps = state.players[0].hand.map((id) => state.objects[id]).filter((card) => card.name === name)
      .map((card) => card.printing).sort((a, b) => a!.collector_number.localeCompare(b!.collector_number));
    expect(stamps).toEqual([standard, { ...etched, resolved_finish: "etched" }]);
  } finally {
    uninstallWebLocks();
    await resetSavedDeckLibraryForTests();
    load_card_database(JSON.stringify({ forest }));
  }
}, 60_000);

it.each(["list", "stack"] as const)("resets only the copy selected in the %s art picker", async (view) => {
  const name = "Pearl Medallion";
  const deckName = "Medallion copy reset";
  const pin = { scryfallId: medallionPrinting.id, setCode: "cmm", collectorNumber: "612" };
  const standard = { set_code: "cmm", collector_number: "401" };
  const etched = { set_code: "cmm", collector_number: "612", finish: "etched" };
  const row = (count: number, printing: typeof standard) =>
    ({ section: "main_deck", name, count, printing });
  usePreferencesStore.setState({ artOverrides: { [medallionOracle]: pin } });
  install(normalMedallionPrinting.id, "/medallion-401.jpg");
  install(medallionPrinting.id, "/medallion-612.jpg");

  await resetSavedDeckLibraryForTests();
  installFifoWebLocks();
  await getSharedAdapter().warmCardDatabase();
  const cards = await realFinishCards(name, "Plains");
  expect(load_card_database(JSON.stringify(cards))).toBe(4);
  try {
    const seed = renderHook(() => useDeckBuilder({
      format: "Freeform", onFormatChange: vi.fn(), searchFilters: {} as never,
    }));
    act(() => {
      seed.result.current.handleImport(parseMtgaDeck(`Deck\n2 ${name} (CMM) 401\n58 Plains`));
      seed.result.current.handleDeckNameChange(deckName);
    });
    await act(async () => expect(await seed.result.current.handleSave()).toBe("saved"));
    seed.unmount();

    const openEditor = () => render(<MemoryRouter>
      <DeckBuilder format="Freeform" onFormatChange={vi.fn()} initialDeckName={deckName}
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()} onResetSearch={vi.fn()} />
    </MemoryRouter>);
    const openPicker = async (label: RegExp, copies: number) => {
      await waitFor(() => {
        const buttons = screen.getAllByRole("button", { name: label });
        expect(buttons).toHaveLength(copies);
        // Rows preserve copy order within this printing; the edited copy was appended.
        fireEvent.contextMenu(buttons[copies - 1]);
        expect(screen.getByRole("menuitem", { name: "Choose Art…" })).toBeEnabled();
      });
      fireEvent.click(screen.getByRole("menuitem", { name: "Choose Art…" }));
    };
    const save = () => {
      fireEvent.click(screen.getByRole("button", { name: /^(Save|Saved ✓)$/ }));
    };
    const submittedRows = async () => {
      const saved = loadSavedDeck(deckName);
      expect(saved).toBeDefined();
      return (await submitParsedDeck(saved!)).printings;
    };
    const editor = openEditor();
    if (view === "stack") fireEvent.click(screen.getByRole("button", { name: "Stack view" }));
    await openPicker(/^Remove one Pearl Medallion$/, 1);
    fireEvent.click(await screen.findByRole("button", { name: /#401/ }));
    fireEvent.click(await screen.findByRole("button", { name: "Normal" }));
    save();
    await waitFor(async () => expect(await submittedRows()).toEqual([row(1, etched), row(1, standard)]));

    await openPicker(/^Remove one Pearl Medallion \(CMM 401/, 2);
    fireEvent.click(await screen.findByRole("button", { name: "Use Default" }));
    expect(usePreferencesStore.getState().artOverrides).toEqual({ [medallionOracle]: pin });
    // The imported sibling keeps its source. The reset copy has neither a source nor a finish intent.
    save();
    const resetEntries = [
      { name, count: 1, sourcePrinting: { setCode: "cmm", collectorNumber: "401" } },
      { name, count: 1 },
    ];
    const savedCopies = () => loadSavedDeck(deckName)?.main.filter((entry) => entry.name === name);
    await waitFor(() => expect(savedCopies()).toEqual(resetEntries));
    editor.unmount();
    openEditor();
    expect(await screen.findAllByRole("button", { name: /^Remove one Pearl Medallion/ })).toHaveLength(2);
    expect(savedCopies()).toEqual(resetEntries);
    expect(await submittedRows()).toEqual([row(2, etched)]);
    expect(usePreferencesStore.getState().artOverrides).toEqual({ [medallionOracle]: pin });
  } finally {
    uninstallWebLocks();
    await resetSavedDeckLibraryForTests();
    load_card_database(JSON.stringify({ forest }));
  }
}, 60_000);

it("projects the unmarked LTR 785 commander as Surge and unmarked opening-hand finishes", async () => {
  const medallionName = "Pearl Medallion";
  await getSharedAdapter().warmCardDatabase();
  const cards = await realFinishCards(shelobName, medallionName, lurrusName, signetName);
  expect(load_card_database(JSON.stringify(cards))).toBe(6);
  try {
    const pin = ({ id, set, collector_number }: PrintingEntry) => ({
      scryfallId: id, setCode: set, collectorNumber: collector_number,
    });
    const snapshot = {
      ...plain,
      artOverrides: { [shelobOracle]: pin(shelobPrinting), [lurrusOracle]: pin(lurrusPrinting) },
    };
    const parsed = parseMtgaDeck("Deck\n1 Arcane Signet (FDC) 1\n1 Pearl Medallion (CMM) 612\n1 Eternal Witness (CMM) 286\n4 Forest");
    const deck = await submitParsedDeck({ ...parsed, commander: [shelobName] }, snapshot);
    const standard = { set_code: "fdc", collector_number: "1", finish: { foil: "standard" } };
    const etched = { set_code: "cmm", collector_number: "612", finish: "etched" };
    const nonfoil = { set_code: "cmm", collector_number: "286" };
    const surge = { set_code: "ltr", collector_number: "785", finish: { foil: "surge" } };
    expect(deck.printings).toEqual([
      { section: "main_deck", name: signetName, count: 1, printing: standard },
      { section: "main_deck", name: medallionName, count: 1, printing: etched },
      { section: "main_deck", name: witnessName, count: 1, printing: nonfoil },
      { section: "commander", name: shelobName, count: 1, printing: surge },
    ]);
    const extras = await submitParsedDeck({
      main: [], sideboard: [{ name: medallionName, count: 1 }], commander: [shelobName], companion: lurrusName,
    }, { ...snapshot, artOverrides: { ...snapshot.artOverrides, [medallionOracle]: pin(medallionPrinting) } });
    expect(extras.printings).toEqual([
      { section: "sideboard", name: medallionName, count: 1, printing: etched },
      { section: "commander", name: shelobName, count: 1, printing: surge },
      { section: "companion", name: lurrusName, count: 1, printing: { set_code: "mul", collector_number: "181z" } },
    ]);

    const initial = initialize_game({
      player: {
        ...deck,
        printings: [
          ...(deck.printings ?? []).map((row) => row.name === witnessName
            ? { ...row, printing: { ...row.printing, finish: { foil: 7 } } }
            : row),
          printingRow("m21", "272", 4),
        ],
      },
      opponent: { main_deck: Array<string>(7).fill("Forest"), sideboard: [], commander: [shelobName] },
    }, 42, FORMAT_DEFAULTS.FreeformCommander, null, 2, 0);
    expect(initial.error).toBeUndefined();
    const state = get_game_state().state as GameState;
    for (const [name, printing] of [
      [signetName, { ...standard, resolved_finish: standard.finish }],
      [medallionName, { ...etched, resolved_finish: etched.finish }],
      [witnessName, nonfoil],
      ["Forest", printingRow("m21", "272", 4).printing],
    ] as const) {
      const id = state.players[0].hand.find((id) => state.objects[id].name === name);
      expect(id).toBeDefined();
      expect(state.objects[id!]).toMatchObject({ id, owner: 0, zone: "Hand", name });
      expect(state.objects[id!].printing).toEqual(printing);
    }
    const commanderId = state.command_zone?.find((id) =>
      state.objects[id].owner === 0 && state.objects[id].name === shelobName);
    expect(commanderId).toBeDefined();
    const commander = state.objects[commanderId!];
    const surgeView = { ...surge, resolved_finish: surge.finish };
    expect(commander).toMatchObject({
      id: commanderId, owner: 0, zone: "Command", printing: surgeView, base_printing: surgeView,
    });

    install(shelobPrinting.id, "/shelob-surge.jpg");
    render(<CardImage cardName={shelobName} {...imageProps(commander!)} />);
    const image = await waitFor(() => {
      const exact = screen.getByRole<HTMLImageElement>("img", { name: shelobName });
      expect(exact.getAttribute("src")).toBe("/shelob-surge.jpg");
      return exact;
    });
    Object.defineProperties(image, {
      complete: { value: true }, currentSrc: { value: image.src },
      naturalWidth: { value: 488 }, naturalHeight: { value: 680 },
      decode: { value: async () => {} },
    });
    fireEvent.load(image);
    await waitFor(() => expect(image.nextElementSibling).toHaveAttribute("data-card-foil", "surge"));
  } finally {
    load_card_database(JSON.stringify({ forest }));
  }
}, 60_000);

it.each(["host bounds", "host admission with the compatibility argument", "replay import"] as const)(
  "checks every seat at %s", async (entry) => {
  expect(load_card_database(JSON.stringify({ forest }))).toBe(1);
  const seat = (collector_number: string, finish: string | { foil: string }) => ({
    main_deck: Array<string>(60).fill("Forest"), sideboard: [],
    printings: [{ section: "main_deck", name: "Forest", count: 1,
      printing: { set_code: "m21", collector_number, finish } }],
  });
  const deck = {
    player: seat("272", { foil: "future-player" }),
    opponent: seat("273", { foil: "future-opponent" }),
    ai_decks: [seat("274", { foil: "future-ai" })],
  };
  const seats = [
    ["Player", (list: typeof deck) => list.player],
    ["AI opponent", (list: typeof deck) => list.opponent],
    ["AI player 2", (list: typeof deck) => list.ai_decks[0]],
  ] as const;
  try {
    if (entry === "host bounds") {
      for (const [label, getSeat] of seats) {
        const over = structuredClone(deck);
        getSeat(over).printings[0].printing.finish = "a".repeat(255);
        const result = initialize_multiplayer_host_game(over, 42, FORMAT_DEFAULTS.FreeForAll, null, 3, 0, true);
        expect(result.error).toBe(true);
        expect(result.reasons).toEqual([expect.stringContaining(`${label} deck: printings[0].printing.finish`)]);
      }
      return;
    }
    if (entry === "host admission with the compatibility argument") {
      const started = initialize_multiplayer_host_game(deck, 42, FORMAT_DEFAULTS.FreeForAll, null, 3, 0, true);
      expect(started.error).toBeUndefined();
      const log: { header: { deck_data: typeof deck } } = JSON.parse(export_replay_log());
      for (const [, getSeat] of seats) {
        expect(getSeat(log.header.deck_data).printings[0].printing).toEqual({
          ...getSeat(deck).printings[0].printing, finish: { foil: "standard" },
        });
      }
      return;
    }
    const started = initialize_game(deck, 42, FORMAT_DEFAULTS.FreeForAll, null, 3, 0);
    expect(started.error).toBeUndefined();
    const recorded = export_replay_log();
    const log: { header: { deck_data: typeof deck } } = JSON.parse(recorded);
    expect(load_replay_for_playback(recorded)).toBe(0);
    for (const [label, getSeat] of seats) {
      const over = structuredClone(log);
      getSeat(over.header.deck_data).printings[0].printing.finish = "a".repeat(255);
      expect.soft(() => load_replay_for_playback(JSON.stringify(over)), label)
        .toThrow(`${label} deck: printings[0].printing.finish`);
      expect.soft(replay_header_js().deck_data, label).toEqual(log.header.deck_data);
    }
  } finally {
    set_multiplayer_mode(false);
  }
}, 60_000);

it("preserves saved replay finishes through real playback header decode and seeks", async () => {
  expect(load_card_database(JSON.stringify(await realFinishCards()))).toBe(2);
  try {
    const row = {
      section: "main_deck", name: witnessName, count: 1,
      printing: { set_code: "cmm", collector_number: "286" },
    };
    const initial = initialize_game({
      player: { main_deck: [witnessName, ...Array<string>(6).fill("Forest")], sideboard: [], printings: [row] },
      opponent: { main_deck: Array<string>(12).fill("Forest"), sideboard: [] },
    }, 42, FORMAT_DEFAULTS.Freeform, null, 2, 0);
    expect(initial.error).toBeUndefined();

    for (const actor of [0, 1]) {
      const keep: GameAction = { type: "MulliganDecision", data: { choice: { type: "Keep" } } };
      expect(get_legal_actions_for_viewer_js(actor).actions).toEqual(expect.arrayContaining([keep]));
      expect(submit_action(actor, keep).error).toBeUndefined();
    }
    const pass: GameAction = { type: "PassPriority" };
    expect(get_legal_actions_for_viewer_js(0).actions).toEqual(expect.arrayContaining([pass]));
    expect(submit_action(0, pass).error).toBeUndefined();

    const original = export_replay_log();
    const live = export_game_state_json();
    const actionCount = load_replay_for_playback(original);
    expect(actionCount).toBe(3);
    function visibleWitness(state: GameState) {
      const witnesses = state.players[0].hand.map((id) => state.objects[id]).filter(
        (card) => card.name === witnessName && card.printing?.set_code === "cmm"
          && card.printing.collector_number === "286",
      );
      expect(witnesses).toHaveLength(1);
      return witnesses[0];
    }
    const reachedId = visibleWitness(replay_seek_js(actionCount).state).id;
    expect(visibleWitness(replay_seek_js(0).state).id).toBe(reachedId);

    for (const finish of [{ foil: "future-treatment" }, { foil: 7 }, null, undefined, "etched"]) {
      const log = JSON.parse(original);
      const recordedRow = log.header.deck_data.player.printings[0];
      expect(recordedRow).toEqual(row);
      if (finish !== undefined) recordedRow.printing.finish = finish;
      expect(load_replay_for_playback(JSON.stringify(log))).toBe(actionCount);
      const loadedRows = replay_header_js().deck_data.player.printings;
      expect(loadedRows).toEqual([recordedRow]);
      expect(Object.hasOwn(loadedRows[0].printing, "finish")).toBe(finish !== undefined);
      for (const seek of [actionCount, 0, actionCount]) {
        const card = visibleWitness(replay_seek_js(seek).state);
        expect(card.id).toBe(reachedId);
        expect(Object.hasOwn(card.printing!, "finish")).toBe(finish !== undefined);
        expect(card.printing?.finish).toEqual(finish);
      }
      expect(get_game_state().state.players[0].hand).toContain(reachedId);
      expect(export_game_state_json()).toBe(live);
    }
  } finally {
    load_card_database(JSON.stringify({ forest }));
  }
}, 60_000);

it.each(["worker", "fallback"] as const)("validates finished runs through the real %s binding", async (route) => {
  const cards = await realFinishCards();
  const originalWorker = globalThis.Worker;
  const originalFetch = globalThis.fetch;
  const originalCache = globalThis.caches;
  const originalPost = self.postMessage;
  const originalHandler = self.onmessage;
  let corruptReply = false;
  let workerRequests = 0;
  let workerResolutions = 0;
  getSharedAdapter().dispose();

  const fetchCards = (input: RequestInfo | URL) => String(input).includes("card-data.json")
    ? Promise.resolve(Response.json(cards))
    : originalFetch(input);
  vi.stubGlobal("fetch", fetchCards);
  vi.stubGlobal("caches", { match: fetchCards });
  try {
    if (route === "worker") {
      await import("../../adapter/engine-worker");
      const handler = self.onmessage;
      expect(handler).not.toBe(originalHandler);
      const replyIds = new Set<number>();
      vi.stubGlobal("Worker", class {
        onmessage?: (event: { data: unknown }) => void;
        constructor() {
          self.postMessage = ((response: { id: number; data?: unknown; type: string }) => {
            if (replyIds.delete(response.id) && response.type === "result") {
              workerResolutions++;
              expect(response.data).toEqual(workerResolutions === 1 ? ["nonfoil"] : [{ foil: "standard" }, "nonfoil"]);
              if (corruptReply) response = { ...response, data: [{ foil: 7 }, "nonfoil"] };
            }
            queueMicrotask(() => this.onmessage?.({ data: response }));
          }) as typeof self.postMessage;
        }
        postMessage(data: { id: number; type: string }) {
          if (data.type === "resolveDeckPrintingFinishes") {
            workerRequests++;
            replyIds.add(data.id);
          }
          queueMicrotask(() => { handler?.call(self, { data } as MessageEvent); });
        }
        terminate() {}
      });
    } else {
      expect(load_card_database(JSON.stringify(cards))).toBe(2);
    }
    await getSharedAdapter().warmCardDatabase();
    const baseDeck = parseMtgaDeck("Deck\n2 Eternal Witness (CMM) 286");
    const mixed = parseMtgaDeck("Deck\n1 Eternal Witness (CMM) 286 *F*\n1 Eternal Witness (CMM) 286");
    const base = await submitParsedDeck(baseDeck, plain);
    const baseline = {
      section: "main_deck", name: witnessName, count: 2,
      printing: { set_code: "cmm", collector_number: "286" },
    };
    expect(base.printings).toEqual([baseline]);
    const delivered = await submitParsedDeck(mixed, plain);
    expect(workerRequests).toBe(route === "worker" ? 2 : 0);
    expect(delivered.printings).toEqual([
      { ...baseline, count: 1, printing: { ...baseline.printing, finish: { foil: "standard" } } },
      { ...baseline, count: 1 },
    ]);
    expect(workerResolutions).toBe(route === "worker" ? 2 : 0);
    if (route === "worker") {
      corruptReply = true;
      expect(await submitParsedDeck(mixed, plain)).toEqual(base);
      expect(workerResolutions).toBe(3);
    } else {
      const alternating = Array.from({ length: 2047 }, (_, index) => ({
        count: 1, name: "Forest",
        sourcePrinting: { setCode: "m21", collectorNumber: index % 2 === 0 ? "272" : "273" },
      }));
      const atCap = await submitParsedDeck({ main: [...alternating, ...baseDeck.main], sideboard: [] }, plain);
      expect(atCap.printings).toHaveLength(2048);
      expect(atCap.printings?.at(-1)).toEqual(baseline);
      const adapter = getSharedAdapter();
      const check = vi.spyOn(adapter, "checkDeckPrintingsBounds");
      const resolveFinishes = vi.spyOn(adapter, "resolveDeckPrintingFinishes");
      try {
        expect(await submitParsedDeck({ main: [...alternating, ...mixed.main], sideboard: [] }, plain)).toEqual(atCap);
        await expect(resolveFinishes.mock.results[0].value).resolves.toEqual([{ foil: "standard" }, "nonfoil"]);
        expect(check.mock.calls.map(([rows]) => (rows as unknown[]).length)).toEqual([2048, 2049]);
        const refusal = await check.mock.results[1].value.then(() => null, String);
        expect(refusal).toContain("2048");
      } finally {
        check.mockRestore();
        resolveFinishes.mockRestore();
      }
    }
  } finally {
    getSharedAdapter().dispose();
    self.onmessage = originalHandler;
    self.postMessage = originalPost;
    vi.stubGlobal("Worker", originalWorker);
    vi.stubGlobal("fetch", originalFetch);
    vi.stubGlobal("caches", originalCache);
    load_card_database(JSON.stringify({ forest }));
    await getSharedAdapter().initialize();
  }
}, 60_000);

async function initializeDeck(deck: SubmissionDeck) {
  const adapter = getSharedAdapter();
  await adapter.initializeGame({
    player: deck, opponent: { ...list, main_deck: Array<string>(12).fill("Forest") },
  }, FORMAT_DEFAULTS.Freeform, 2, undefined, 0);
  const { state, actions } = await adapter.getViewerSnapshot(0);
  expect(actions.some((action) => action.type === "MulliganDecision")).toBe(true);
  const cards = state.players[0].hand.map((id) => state.objects[id]);
  expect(cards).toHaveLength(2);
  for (const card of cards) {
    expect(card.name).toBe("Forest");
    expect(card.printed_ref?.oracle_id).toBe(forestOracle);
    expect(card.printing).toBeDefined();
    expect(card).toHaveProperty("base_printing", card.printing);
  }
  return cards;
}

function imageProps(card: GameObject) {
  return {
    oracleId: card.printed_ref?.oracle_id,
    faceName: card.printed_ref?.face_name,
    ownerPrintedRef: card.printed_ref,
    ownerPrinting: card.printing,
  };
}
function renderCard(card: GameObject) {
  const tile = render(<CardImage cardName={card.name} oracleText="({T}: Add {G}.)" {...imageProps(card)} />);
  return {
    img: () => tile.container.querySelector<HTMLImageElement>('img[alt="Forest"]'),
    fallback: () => within(tile.container).queryByTestId("card-art-fallback"),
    unmount: tile.unmount,
  };
}
async function expectArt(card: GameObject, url: string, asset: string) {
  const tile = renderCard(card);
  await waitFor(() => expect(tile.img()?.getAttribute("src")).toBe(url));
  expect(exactRequested(asset)).toBe(true);
  tile.unmount();
}
function printingRow(set_code: string, collector_number: string, count: number) {
  return { section: "main_deck" as const, name: "Forest", count, printing: { set_code, collector_number } };
}

it.each(["menu", "picker"] as const)("requires a Forest art choice before offering a finish in the %s", async (control) => {
  usePreferencesStore.setState({ artOverrides: {} });
  const parsed = parseMtgaDeck("Deck\n2 Forest");
  const [entry] = parsed.main;
  expect(entry.sourcePrinting).toBeUndefined();
  const printings = await getCardPrintings(forestOracle);
  expect(await getCanonicalFinishPrinting(forestOracle, printings)).toMatchObject(canonicalForest);

  const onFinish = vi.fn<(finish: FinishIntent | undefined, source?: typeof entry.sourcePrinting) => void>();
  if (control === "menu") {
    const chooseArt = vi.fn();
    await act(async () => {
      render(<DeckCardContextMenu x={20} y={20} cardName="Forest" entry={entry}
        oracleId={forestOracle} hasAlternates hasOverride={false}
        onChooseArt={chooseArt} onClearOverride={vi.fn()} onClose={vi.fn()} onFinish={onFinish} />);
    });
    expect(screen.queryByRole("menuitemradio")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("menuitem", { name: "Choose Art…" }));
    expect(chooseArt).toHaveBeenCalledOnce();
  } else {
    await act(async () => {
      render(<PrintingPickerModal cardName="Forest" oracleId={forestOracle} entry={entry}
        onClose={vi.fn()} onApplyPrinting={onFinish} />);
    });
    const art = await screen.findByRole("button", { name: /Marvel: Darkhold Destiny.*#301/i });
    expect(screen.queryByRole("button", { name: "Foil" })).not.toBeInTheDocument();
    fireEvent.click(art);
    fireEvent.click(await screen.findByRole("button", { name: "Foil" }));
    expect(onFinish).toHaveBeenCalledExactlyOnceWith("foil", { setCode: "mdd", collectorNumber: "301" });
    const [finishIntent, sourcePrinting] = onFinish.mock.calls[0];
    const submitted = await submitParsedDeck({
      ...parsed, main: [{ ...entry, count: 1, finishIntent, sourcePrinting }, { ...entry, count: 1 }],
    }, plain);
    const explicit = { ...printingRow("mdd", "301", 1).printing, finish: { foil: "standard" } };
    expect(submitted.printings).toEqual([{ ...printingRow("mdd", "301", 1), printing: explicit }]);
    expect((await initializeDeck(submitted)).map((card) => card.printing)).toContainEqual({ ...explicit, resolved_finish: explicit.finish });
  }
});

it("keeps source-less Forests in the automatic art rotation even with a saved finish marker", async () => {
  const parsed = parseMtgaDeck("Deck\n1 Forest *F*\n1 Forest");
  expect(parsed.main[0]).toMatchObject({ name: "Forest", count: 1, finishIntent: "foil" });
  expect(parsed.main[0].sourcePrinting).toBeUndefined();
  const submitted = await submitParsedDeck(parsed, plain);
  expect(submitted.main_deck).toEqual(list.main_deck);
  expect(submitted.printings).toBeUndefined();
  const cards = await initializeDeck(submitted);
  expect(cards.map((card) => card.printing).sort((a, b) =>
    a!.collector_number.localeCompare(b!.collector_number))).toEqual(
    ["272", "273"].map((collector_number) => ({
      set_code: "m21", collector_number, automatic_art_catalog_version: 1,
    })),
  );
});

it("submits plain and unresolved lists as vacancies and renders both catalog choices", async () => {
  for (const snapshot of [plain, {
    ...plain, artChain: [{ type: "set", setCode: "unresolved", label: "Unresolved" }],
    artOverrides: { [forestOracle]: { ...viewerPin, scryfallId: "stale" } },
  } satisfies SubmissionArtSnapshot]) {
    const submitted = await submitDeckList(list, snapshot);
    expect(submitted.printings).toBeUndefined();
    const cards = await initializeDeck(submitted);
    expect(cards.map((card) => card.printing?.collector_number).sort()).toEqual(["272", "273"]);
    for (const card of cards) {
      expect(card.printing?.automatic_art_catalog_version).toBe(1);
      const first = card.printing?.collector_number === "272";
      await expectArt(card, first ? "/slot-zero.jpg" : "/slot-one.jpg", first ? slotZero : slotOne);
    }
  }
});

it.each([
  { chain: { type: "newest" }, set: "ecl", collector: "273", id: newest, url: "/newest.jpg" },
  { chain: { type: "oldest" }, set: "m12", collector: "247", id: alias, url: "/alias.jpg" },
  { chain: { type: "set", setCode: "m21", label: "Core Set 2021" }, set: "m21", collector: "273", id: slotOne, url: "/slot-one.jpg" },
] satisfies { chain: SubmissionArtSnapshot["artChain"][number]; set: string; collector: string; id: string; url: string }[])(
  "renders the submitted $chain.type choice for every copy",
  async ({ chain, set, collector, id, url }) => {
    const row = printingRow(set, collector, 2);
    const submitted = await submitDeckList(list, { artOverrides: {}, artChain: [chain] });
    expect(submitted.printings).toEqual([row]);
    for (const card of await initializeDeck(submitted)) {
      expect(card.printing).toEqual(row.printing);
      await expectArt(card, url, id);
    }
  },
);

it("preserves pin, import and preference precedence through rendering", async () => {
  const preference: SubmissionArtSnapshot = { artOverrides: {}, artChain: [{ type: "newest" }] };
  const pin = { scryfallId: slotOne, setCode: "m21", collectorNumber: "273" };
  const stale = { ...pin, scryfallId: "stale" };
  for (const [override, imported, set, collector, id, url] of [
    [pin, "272", "m21", "273", slotOne, "/slot-one.jpg"],
    [stale, "272", "m21", "272", slotZero, "/slot-zero.jpg"],
    [stale, "999", "ecl", "273", newest, "/newest.jpg"],
  ] as const) {
    const parsed = {
      main: [{ name: "Forest", count: 2, sourcePrinting: { setCode: "m21", collectorNumber: imported } }],
      sideboard: [],
    };
    const deck = await submitParsedDeck(parsed, { ...preference, artOverrides: { [forestOracle]: override } });
    const row = printingRow(set, collector, 2);
    expect(deck.printings).toEqual([row]);
    for (const card of await initializeDeck(deck)) {
      expect(card.printing).toEqual(row.printing);
      await expectArt(card, url, id);
    }
  }
});

it.each([
  { set: "m21", collector: "272", id: slotZero, url: "/slot-zero.jpg" },
  { set: "m12", collector: "247", id: alias, url: "/alias.jpg" },
])("preserves an authoritative $set/$collector row and uses slot one for the vacancy", async ({ set, collector, id, url }) => {
  const row = printingRow(set, collector, 1);
  const input = { ...list, printings: [row] };
  const submitted = await submitDeckList(input, { ...plain, artChain: [{ type: "newest" }] });
  expect(submitted).toBe(input);
  const cards = await initializeDeck(submitted);
  const owner = cards.find((card) => card.printing?.automatic_art_catalog_version === undefined)!;
  const automatic = cards.find((card) => card.printing?.automatic_art_catalog_version === 1)!;
  expect(owner.printing).toEqual(row.printing);
  expect(automatic.printing).toEqual({ set_code: "m21", collector_number: "273", automatic_art_catalog_version: 1 });
  await expectArt(owner, url, id);
  await expectArt(automatic, "/slot-one.jpg", slotOne);
});

async function slotZeroCard(automatic: boolean) {
  const input = automatic ? list : { ...list, printings: [printingRow("m21", "272", 1)] };
  const submitted = await submitDeckList(input, plain);
  const expected: CardPrinting = {
    set_code: "m21", collector_number: "272", ...(automatic ? { automatic_art_catalog_version: 1 } : {}),
  };
  const card = (await initializeDeck(submitted)).find((card) => card.printing?.collector_number === "272")!;
  expect(card.printing).toEqual(expected);
  return card;
}

it.each([true, false])("handles missing admitted offline art, automatic=%s", async (automatic) => {
  const card = await slotZeroCard(automatic);
  locations.delete(encodeCandidateKey("english_printing", [slotZero, 0, "full_card", "small"]));
  locations.delete(encodeCandidateKey("english_printing", [slotZero, 0, "full_card", "normal"]));
  let release!: () => void;
  const pending = new Promise<void>((done) => { release = done; });
  beforeResolve = async (keys) => {
    if (requestsExact(keys, slotZero)) await pending;
  };
  usePreferencesStore.setState({ showOwnerPrintings: false });
  const tile = renderCard(card);
  const hook = renderHook(() => useCardImage(card.name, imageProps(card)));
  await waitFor(() => expect(tile.img()?.getAttribute("src")).toBe("/viewer.jpg"));
  act(() => usePreferencesStore.setState({ showOwnerPrintings: true }));
  try {
    await waitFor(() => expect(exactRequested(slotZero)).toBe(true));
    if (automatic) expect(tile.img()?.getAttribute("src")).toBe("/viewer.jpg");
  } finally {
    await act(async () => {
      release();
      const exactLookups = resolveAssets.mock.calls.flatMap(([keys], index) =>
        requestsExact(keys, slotZero) ? [resolveAssets.mock.results[index].value] : []);
      await Promise.all(exactLookups);
    });
  }
  await waitFor(() => {
    expect(hook.result.current).toMatchObject({ src: automatic ? "/viewer.jpg" : null, isLoading: false });
    if (automatic) expect(tile.img()?.getAttribute("src")).toBe("/viewer.jpg");
    else {
      expect(tile.img()).toBeNull();
      expect(tile.fallback()).toBeInTheDocument();
    }
  });
});

it.each([true, false])("uses the viewer toggle for delivered art, automatic=%s", async (automatic) => {
  const card = await slotZeroCard(automatic);
  usePreferencesStore.setState({ showOwnerPrintings: false });
  const tile = renderCard(card);
  await waitFor(() => expect(tile.img()?.getAttribute("src")).toBe("/viewer.jpg"));
  act(() => usePreferencesStore.setState({ showOwnerPrintings: true }));
  await waitFor(() => expect(tile.img()?.getAttribute("src")).toBe("/slot-zero.jpg"));
  expect(exactRequested(slotZero)).toBe(true);
  act(() => usePreferencesStore.setState({ showOwnerPrintings: false }));
  await waitFor(() => expect(tile.img()?.getAttribute("src")).toBe("/viewer.jpg"));
});

const commanderState = () => get_game_state().state as GameState;

function designatedObjects(state: GameState, zone: "command_zone" | "battlefield") {
  return state[zone]?.map((id) => state.objects[id])
    .filter((object) => object.owner === 0 && object.is_commander) ?? [];
}

async function expectCommanderArt(
  object: GameObject,
  expected: CardPrinting | undefined,
  imageId: string,
  overlay?: string,
) {
  const stamped = expected?.finish ? { ...expected, resolved_finish: expected.finish } : expected;
  expect(object.printing).toEqual(stamped);
  if (stamped) expect(object).toHaveProperty("base_printing", stamped);
  else expect(object).not.toHaveProperty("base_printing");
  const url = expected ? `/commander-${imageId}.jpg` : imageUrl(imageId);
  if (expected) install(imageId, url);
  else {
    useConnectivityStore.setState({ forcedOffline: false });
    expect(await fetchCardImageByOracleId(rograkhOracle, object.name)).toBe(url);
  }
  const tile = render(<CardImage cardName={object.name} {...imageProps(object)} />);
  try {
    const image = await waitFor(() => {
      const node = within(tile.container).getByRole<HTMLImageElement>("img", { name: object.name });
      expect(node).toHaveAttribute("src", url);
      return node;
    });
    Object.defineProperties(image, {
      complete: { value: true }, currentSrc: { value: image.src },
      naturalWidth: { value: 488 }, naturalHeight: { value: 680 },
      decode: { value: async () => {} },
    });
    fireEvent.load(image);
    if (overlay) {
      await waitFor(() => expect(image.nextElementSibling).toHaveAttribute("data-card-foil", overlay));
    } else {
      expect(tile.container.querySelector("[data-card-foil]")).toBeNull();
    }
  } finally {
    tile.unmount();
    if (!expected) useConnectivityStore.setState({ forcedOffline: true });
  }
}

const standardFoil = { foil: "standard" } as const;
const minstrelExpected: CardPrinting = { set_code: "fin", collector_number: "403", finish: standardFoil };
const rograkhExpected: CardPrinting = { set_code: "cmr", collector_number: "575", finish: "etched" };
const rograkhDefault: CardPrinting = { set_code: "cmr", collector_number: "197" };
const rograkhFoil: CardPrinting = { ...rograkhDefault, finish: standardFoil };

it("shows and launches the saved Gandalf picker choice over a competing pin", async () => {
  const deckName = "Saved Gandalf picker choice";
  const pin = { scryfallId: gandalfPinned.id, setCode: "ltr", collectorNumber: "207" };
  for (const printing of [gandalfPinned, gandalfPicked]) {
    locations.set(
      encodeCandidateKey("english_printing", [printing.id, 0, "art_crop", "art_crop"]),
      `/gandalf-${printing.collector_number}-crop.jpg`,
    );
  }

  const adapter = getSharedAdapter();
  await adapter.warmCardDatabase();
  load_card_database(JSON.stringify(await realFinishCards(gandalfName, "Island", "Mountain")));
  await resetSavedDeckLibraryForTests();
  installFifoWebLocks();
  try {
    usePreferencesStore.getState().setArtOverride(gandalfOracle, pin);
    const seed = renderHook(() => useDeckBuilder({
      format: "Commander", onFormatChange: vi.fn(), searchFilters: {} as never,
    }));
    act(() => {
      seed.result.current.handleImport(parseMtgaDeck(`Commander\n1 ${gandalfName}\nDeck\n50 Island\n49 Mountain`));
      seed.result.current.handleDeckNameChange(deckName);
    });
    await act(async () => expect(await seed.result.current.handleSave()).toBe("saved"));
    seed.unmount();

    const editor = render(<MemoryRouter>
      <DeckBuilder format="Commander" onFormatChange={vi.fn()} initialDeckName={deckName}
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()} onResetSearch={vi.fn()} />
    </MemoryRouter>);
    fireEvent.click(await screen.findByRole("button", { name: `Choose art for ${gandalfName}` }));
    const picker = await screen.findByRole("dialog", { name: "Choose Art" });
    fireEvent.click(await within(picker).findByRole("button", { name: /#322/ }));
    fireEvent.click(within(picker).getByRole("button", { name: "Foil" }));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(loadSavedDeck(deckName)?.commander).toEqual([{
      name: gandalfName, sourcePrinting: { setCode: "ltr", collectorNumber: "322", selection: "explicit" },
      finishIntent: "foil",
    }]));
    editor.unmount();

    const library = render(<MemoryRouter><MyDecks mode="manage" /></MemoryRouter>);
    const title = await screen.findByText(deckName);
    expect(title).toBeVisible();
    const tile = title.closest('[role="button"]');
    await waitFor(() => expect(tile?.querySelector('img[alt=""]')).toHaveAttribute("src", "/gandalf-322-crop.jpg"));
    library.unmount();
    expect(usePreferencesStore.getState().artOverrides[gandalfOracle]).toEqual(pin);

    const player = await submitParsedDeck(loadSavedDeck(deckName)!);
    await adapter.initializeGame({ player, opponent: player }, FORMAT_DEFAULTS.Commander, 2, undefined, 0);
    const state = commanderState();
    expect(state.waiting_for.type).toBe("MulliganDecision");
    // CR 903.6: Each player's designated commander starts in the command zone.
    const commanders = designatedObjects(state, "command_zone");
    expect(commanders.map(({ name }) => name)).toEqual([gandalfName]);
    await expectCommanderArt(
      commanders[0], { set_code: "ltr", collector_number: "322", finish: standardFoil }, gandalfPicked.id, "standard",
    );
  } finally {
    cleanup();
    uninstallWebLocks();
    await resetSavedDeckLibraryForTests();
    load_card_database(JSON.stringify({ forest }));
  }
}, 60_000);

it.each([
  { name: minstrelName, set: "FIN", collector: "403", marker: "*F*", main: "50 Forest\n49 Island",
    image: minstrelFoil.id, printing: minstrelExpected, overlay: "standard" },
  { name: rograkhName, set: "CMR", collector: "575", marker: "*E*", main: "99 Mountain",
    image: rograkhEtched.id, printing: rograkhExpected, overlay: "etched" },
])("casts the saved printing of $name and renders it after resolution", async (fixture) => {
  const adapter = getSharedAdapter();
  await adapter.warmCardDatabase();
  const cards = await realFinishCards(fixture.name, "Island", "Mountain");
  load_card_database(JSON.stringify(cards));
  const key = "Saved printed commander";
  const saved = parseMtgaDeck(`Commander\n1 ${fixture.name} (${fixture.set}) ${fixture.collector} ${fixture.marker}\nDeck\n${fixture.main}`);
  localStorage.setItem(STORAGE_KEY_PREFIX + key, JSON.stringify({ ...saved, format: "Commander" }));
  localStorage.setItem(ACTIVE_DECK_KEY, key);
  const seed = vi.spyOn(Math, "random").mockReturnValue(42 / Number.MAX_SAFE_INTEGER);
  try {
    const active = loadActiveDeck();
    expect(active).toBeTruthy();
    const player = await submitParsedDeck(active!, plain);
    await adapter.initializeGame({ player, opponent: player }, FORMAT_DEFAULTS.Commander, 2, undefined, 0);
    expect(commanderState().waiting_for.type).toBe("MulliganDecision");
    for (const actor of [0, 1]) {
      const actions = await adapter.getLegalActionsForViewer(actor);
      const keep = actions.actions.find((action) => action.type === "MulliganDecision" && action.data.choice.type === "Keep");
      expect(keep).toBeDefined();
      await adapter.submitAction(keep!, actor);
    }

    const ownerMain = () => {
      const state = commanderState();
      return state.waiting_for.type === "Priority" && state.active_player === 0
        && state.priority_player === 0 && state.phase === "PreCombatMain" && state.stack.length === 0;
    };
    async function advanceToMain(afterTurn = 0) {
      for (let steps = 0; steps < 90; steps++) {
        const state = commanderState();
        if (ownerMain() && state.turn_number > afterTurn) return;
        const discard = state.waiting_for.type === "DiscardToHandSize" ? state.waiting_for.data : undefined;
        const actor = discard?.player ?? state.priority_player;
        const choices = (await adapter.getLegalActionsForViewer(actor)).actions;
        const action = choices.find(({ type }) => type === "PassPriority")
          ?? choices.find(({ type }) => type === "DeclareAttackers" || type === "DeclareBlockers" || type === "SelectCards");
        expect(action, JSON.stringify(state.waiting_for)).toBeDefined();
        await adapter.submitAction(action!, actor);
      }
      throw new Error("owner main phase was not reached");
    }
    await advanceToMain();
    const [commander] = designatedObjects(commanderState(), "command_zone");
    expect(commander.name).toBe(fixture.name);
    if (fixture.name === minstrelName) {
      for (const land of ["Forest", "Island"]) {
        const state = commanderState();
        const action = (await adapter.getLegalActionsForViewer(0)).actions.find((choice) =>
          choice.type === "PlayLand" && state.objects[choice.data.object_id].name === land,
        );
        expect(action, `play ${land} on turn ${state.turn_number}`).toBeDefined();
        await adapter.submitAction(action!, 0);
        if (land === "Forest") await advanceToMain(state.turn_number);
      }
      const state = commanderState();
      const lands = state.battlefield.map((id) => state.objects[id]).filter((object) => object.owner === 0);
      expect(lands.map(({ name }) => name)).toEqual(["Forest", "Island"]);
      for (const land of lands) {
        const legal = await adapter.getLegalActionsForViewer(0);
        const mana = [...legal.actions, ...(legal.legalActionsByObject?.[land.id] ?? [])].find((action) =>
          (action.type === "TapLandForMana" || action.type === "ActivateManaSource")
          && action.data.selection.source.object_id === land.id,
        );
        expect(mana).toBeDefined();
        await adapter.submitAction(mana!, 0);
        expect(commanderState().objects[land.id].tapped).toBe(true);
      }
      expect(commanderState().players[0].mana_pool.mana.map(({ color }) => color)).toEqual(["Green", "Blue"]);
    }

    const cast = (await adapter.getLegalActionsForViewer(0)).actions.find((action) =>
      action.type === "CastSpell" && action.data.object_id === commander.id,
    );
    expect(cast).toBeDefined();
    await adapter.submitAction(cast!, 0);
    const committed = commanderState();
    expect(committed.stack).toHaveLength(1);
    expect(committed.objects[committed.stack[0].source_id].name).toBe(fixture.name);
    expect(committed.players[0].mana_pool.mana).toHaveLength(0);
    for (let passes = 0; passes < 2; passes++) {
      const actor = commanderState().priority_player;
      const pass = (await adapter.getLegalActionsForViewer(actor)).actions.find((action) => action.type === "PassPriority");
      expect(pass).toBeDefined();
      await adapter.submitAction(pass!, actor);
    }
    expect(ownerMain()).toBe(true);
    const [permanent] = designatedObjects(commanderState(), "battlefield");
    expect(permanent.name).toBe(fixture.name);
    await expectCommanderArt(permanent, fixture.printing, fixture.image, fixture.overlay);
    await expectCommanderArt(commander, fixture.printing, fixture.image, fixture.overlay);
  } finally {
    seed.mockRestore();
    localStorage.removeItem(ACTIVE_DECK_KEY);
    localStorage.removeItem(STORAGE_KEY_PREFIX + key);
    load_card_database(JSON.stringify({ forest }));
  }
}, 60_000);

it.each([
  { label: "same spelling", first: rograkhName, mode: "fill", expected: [rograkhDefault, rograkhExpected] },
  { label: "alias spelling", first: rograkhAlias, mode: "fill", expected: [rograkhDefault, rograkhExpected] },
  { label: "bound foil then etched", first: rograkhName, mode: "foil", expected: [rograkhFoil, rograkhExpected] },
  { label: "two etched copies", first: rograkhName, mode: "etched", expected: [rograkhExpected, rograkhExpected] },
  { label: "missing canonical fill with the same spelling", first: rograkhName, mode: "gap", expected: [] },
  { label: "missing canonical fill with an alias", first: rograkhAlias, mode: "gap", expected: [] },
  { label: "inadmissible canonical fill", first: rograkhName, mode: "invalid-fill", expected: [] },
  { label: "unknown preceding identity", first: rograkhAlias, mode: "unknown", expected: [] },
  { label: "unknown preceding identity at the art-only deadline", first: rograkhAlias, mode: "deadline", expected: [] },
])("places the dense Rograkh stream for $label", async ({ first, mode, expected }) => {
  const adapter = getSharedAdapter();
  await adapter.warmCardDatabase();
  load_card_database(JSON.stringify(await realFinishCards(rograkhName, "Mountain")));
  const originalFace = adapter.getCardFaceData.bind(adapter);
  for (const name of [first, rograkhName]) {
    expect(await originalFace(name)).toMatchObject({ name: rograkhName, round_trip_name: rograkhName });
  }
  const firstCard = mode === "foil" ? `${first} (CMR) 197 *F*`
    : mode === "etched" ? `${first} (CMR) 575 *E*` : first;
  const parsed = parseMtgaDeck(`Commander\n1 ${firstCard}\n1 ${rograkhName} (CMR) 575 *E*\nDeck\n58 Mountain`);
  const fault = mode === "unknown" || mode === "deadline"
    ? vi.spyOn(adapter, "getCardFaceData").mockImplementation((name) => name === first ? Promise.resolve(null) : originalFace(name))
    : undefined;
  const originalCanonical = getCanonicalFinishPrinting;
  const canonicalFault = mode === "gap" || mode === "invalid-fill"
    ? vi.spyOn(await import("../../services/scryfall"), "getCanonicalFinishPrinting")
      .mockImplementation((oracleId, printings) => oracleId === rograkhOracle
        ? Promise.resolve(mode === "invalid-fill" ? { ...rograkhCanonical, set: "" } : undefined)
        : originalCanonical(oracleId, printings))
    : undefined;
  let releaseCodec!: () => void;
  const holdCodec = new Promise<void>((resolve) => { releaseCodec = resolve; });
  let observedCodec: unknown;
  const actualCodec = adapter.resolveDeckPrintingFinishes.bind(adapter);
  const codec = fault || mode === "invalid-fill" ? vi.spyOn(adapter, "resolveDeckPrintingFinishes").mockImplementation(async (inputs) => {
    const resolved = await actualCodec(inputs);
    observedCodec = resolved;
    if (mode === "deadline") await holdCodec;
    return resolved;
  }) : undefined;
  try {
    if (mode === "deadline") vi.useFakeTimers();
    const submission = submitParsedDeck(parsed, plain);
    if (mode === "deadline") {
      await vi.advanceTimersByTimeAsync(0);
      expect(observedCodec).toEqual(["etched"]);
      await vi.advanceTimersByTimeAsync(5000);
    }
    const player = await submission;
    if (fault) {
      expect(fault).toHaveBeenCalledWith(rograkhName);
      expect(observedCodec).toEqual(["etched"]);
      expect(await getCardPrintings(rograkhOracle)).toContainEqual(rograkhEtched);
    }
    if (mode === "invalid-fill") {
      expect(canonicalFault).toHaveBeenCalledWith(rograkhOracle, expect.arrayContaining([rograkhEtched]));
      expect(codec).toHaveBeenCalledWith([expect.objectContaining({ intent: "etched", finishes: ["etched"] })]);
    }
    if (mode === "deadline") {
      const returnedBytes = JSON.stringify(player);
      releaseCodec();
      await vi.advanceTimersByTimeAsync(0);
      expect(JSON.stringify(player)).toBe(returnedBytes);
      vi.useRealTimers();
    }
    fault?.mockRestore();
    canonicalFault?.mockRestore();
    expect(player.commander).toEqual([first, rograkhName]);
    const rows = mode === "etched"
      ? [{ section: "commander", count: 2, name: rograkhName, printing: rograkhExpected }]
      : expected.map((printing) => ({ section: "commander", count: 1, name: rograkhName, printing }));
    expect(parsed.commander?.[1]).toMatchObject({ name: rograkhName, finishIntent: "etched" });
    await adapter.initializeGame({ player, opponent: player, ai_decks: [player] }, FORMAT_DEFAULTS.CommanderDraft, 3, undefined, 0);
    const placed = designatedObjects(commanderState(), "command_zone");
    expect(placed.map(({ name }) => name)).toEqual([rograkhName, rograkhName]);
    expect(placed[0].id).not.toBe(placed[1].id);
    for (const [index, object] of placed.entries()) {
      const printing = expected[index];
      const image = printing?.collector_number === "575" ? rograkhEtched.id : rograkhCanonical.id;
      await expectCommanderArt(object, printing, image, printing?.finish === "etched" ? "etched" :
        printing?.finish ? "standard" : undefined);
    }
    expect(player.printings ?? []).toEqual(rows);
  } finally {
    releaseCodec();
    vi.useRealTimers();
    fault?.mockRestore();
    codec?.mockRestore();
    canonicalFault?.mockRestore();
    load_card_database(JSON.stringify({ forest }));
  }
}, 60_000);

function savePairFromEditor(first: string, second: string, main: string) {
  const title = "Editor pairing";
  const key = STORAGE_KEY_PREFIX + title;
  localStorage.setItem(key, JSON.stringify({
    ...parseMtgaDeck(`Deck\n${first}\n${second}\n${main}`), format: "Commander",
  }));
  const renderEditor = () => render(
    <MemoryRouter>
      <DeckBuilder
        format="Commander" onFormatChange={() => {}} initialDeckName={title}
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={() => {}} onResetSearch={() => {}}
      />
    </MemoryRouter>,
  );
  const editor = renderEditor();
  return { title, key, editor, renderEditor };
}

it.each([
  {
    labels: [ardennName, rograkhName], main: "49 Plains\n49 Mountain", lines: [
      `1 ${ardennName} (CMR) 549 *E*`, `1 ${rograkhName} (CMR) 197`,
    ],
    printings: [{ set_code: "cmr", collector_number: "549", finish: "etched" }, rograkhFoil],
    art: [ardennEtchedPrinting.id, rograkhCanonical.id],
    view: "Stack" as const,
  },
  {
    labels: [wilsonName, giantsName], main: "98 Forest", lines: [
      `1 ${wilsonName} (CLB) 411 *F*`, `1 ${giantsName} (CLB) 250`,
    ],
    printings: [
      { set_code: "clb", collector_number: "411", finish: standardFoil },
      { set_code: "clb", collector_number: "250", finish: standardFoil },
    ],
    art: [wilsonFoilPrinting.id, giantsFoilPrinting.id],
    view: "List" as const,
  },
])("saves and places the printed commanders from real $view controls", async ({ labels, main, lines, printings, art, view }) => {
  const adapter = getSharedAdapter();
  await adapter.warmCardDatabase();
  load_card_database(JSON.stringify(await realFinishCards("Plains", "Mountain", ...labels)));
  installFifoWebLocks();
  try {
    await resetSavedDeckLibraryForTests();
    expect(await engineRuntime.commanderPartnerCandidates(labels[0], [labels[1]], [])).toEqual([labels[1]]);
    const { editor, title, key, renderEditor } = savePairFromEditor(lines[0], lines[1], main);
    if (view === "Stack") fireEvent.click(screen.getByRole("button", { name: "Stack view" }));
    for (const label of labels) {
      fireEvent.click(await screen.findByRole("button", { name: new RegExp(`^Make ${label}.* the commander$`) }));
      await waitFor(() => expect(document.querySelector(`[data-commander-row][data-card-name="${label.toLowerCase()}"]`)).toBeVisible());
    }
    const rows = Array.from(document.querySelectorAll<HTMLElement>("[data-commander-row]"));
    expect(rows.map((row) => row.dataset.cardName)).toEqual(
      (view === "Stack" ? [...labels].reverse() : labels).map((label) => label.toLowerCase()),
    );
    const second = rows.find((row) => row.dataset.cardName === labels[1].toLowerCase())!;
    fireEvent.contextMenu(second);
    const menu = screen.getByRole("menu", { name: labels[1] });
    expect(await within(menu).findByRole("menuitemradio", { name: "Normal" })).toHaveAttribute("aria-checked", "true");
    fireEvent.click(within(menu).getByRole("menuitemradio", { name: "Foil" }));
    expect(menu).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await screen.findByRole("button", { name: /^Saved/ }, { timeout: 5000 });
    editor.unmount();
    const reopened = renderEditor();
    const reopenLabel = `${printings[0].set_code.toUpperCase()} ${printings[0].collector_number} · ${view === "Stack" ? "Etched" : "Foil"}`;
    await screen.findByText(reopenLabel);
    const deck = loadSavedDeck(title)!;
    reopened.unmount();

    const player = await submitParsedDeck(deck, plain);
    expect(player.commander).toEqual(labels);
    await adapter.initializeGame({ player, opponent: player }, FORMAT_DEFAULTS.Commander, 2, undefined, 0);
    const placed = designatedObjects(commanderState(), "command_zone");
    expect(placed.map(({ name }) => name)).toEqual(labels);
    for (const [index, object] of placed.entries()) {
      const printing = printings[index] as CardPrinting;
      await expectCommanderArt(object, printing, art[index], printing.finish === "etched" ? "etched" : "standard");
    }
    expect(player.printings).toEqual(labels.map((name, index) => ({
      name, section: "commander", count: 1, printing: printings[index],
    })));
    expect(deck.commander).toEqual(labels.map((name, index) => ({
      name,
      sourcePrinting: { setCode: printings[index].set_code, collectorNumber: printings[index].collector_number },
      finishIntent: index === 0 && view === "Stack" ? "etched" : "foil",
    })));
    localStorage.removeItem(key);
  } finally {
    uninstallWebLocks();
    load_card_database(JSON.stringify({ forest }));
  }
}, 60_000);

it("places an imported CLB 520 etched Background", async () => {
  const adapter = getSharedAdapter();
  await adapter.warmCardDatabase();
  load_card_database(JSON.stringify(await realFinishCards(wilsonName, giantsName)));
  try {
    const deck = parseMtgaDeck(`Commander\n1 ${wilsonName} (CLB) 411 *F*\n1 ${giantsName} (CLB) 520 *E*\nDeck\n98 Forest`);
    const player = await submitParsedDeck(deck, plain);
    await adapter.initializeGame({ player, opponent: player }, FORMAT_DEFAULTS.Commander, 2, undefined, 0);
    const placed = designatedObjects(commanderState(), "command_zone");
    expect(placed.map(({ name }) => name)).toEqual([wilsonName, giantsName]);
    await expectCommanderArt(placed[0], { set_code: "clb", collector_number: "411", finish: standardFoil }, wilsonFoilPrinting.id, "standard");
    await expectCommanderArt(placed[1], { set_code: "clb", collector_number: "520", finish: "etched" }, giantsEtchedPrinting.id, "etched");
  } finally {
    load_card_database(JSON.stringify({ forest }));
  }
}, 60_000);


it("drops a real affirmative pairing answer after the editor removes the first designation", async () => {
  const adapter = getSharedAdapter();
  await adapter.warmCardDatabase();
  load_card_database(JSON.stringify(await realFinishCards(ardennName, rograkhName)));
  const realPairing = engineRuntime.commanderPartnerCandidates;
  let release!: () => void;
  const blocked = new Promise<void>((resolve) => { release = resolve; });
  const answered = vi.fn();
  const delivered = vi.fn();
  const pairing = vi.spyOn(engineRuntime, "commanderPartnerCandidates").mockImplementation(async (...args) => {
    const names = await realPairing(...args);
    answered(names);
    await blocked;
    delivered(names);
    return names;
  });
  try {
    const { result } = renderHook(() => useDeckBuilder({
      format: "Commander", onFormatChange: vi.fn(), searchFilters: {} as never,
    }));
    const listed = parseMtgaDeck(`Commander\n1 ${ardennName} (CMR) 549 *E*\nDeck\n1 ${rograkhName} (CMR) 197\n49 Mountain\n49 Plains`);
    act(() => result.current.handleImport(listed));
    await waitFor(() => expect(result.current.isCommanderEligible(rograkhName)).toBe(true));
    act(() => result.current.handleSetCommander(listed.main[0]));
    await waitFor(() => expect(answered).toHaveBeenCalledWith([rograkhName]));
    act(() => result.current.handleRemoveCommander(result.current.commanderTargets[0]));
    const before = { deck: result.current.currentDeck, targets: result.current.commanderTargets, dirty: result.current.dirty };
    await act(async () => release());
    expect(delivered).toHaveBeenCalledWith([rograkhName]);
    expect({ deck: result.current.currentDeck, targets: result.current.commanderTargets, dirty: result.current.dirty }).toEqual(before);
  } finally {
    release();
    pairing.mockRestore();
    load_card_database(JSON.stringify({ forest }));
  }
}, 60_000);

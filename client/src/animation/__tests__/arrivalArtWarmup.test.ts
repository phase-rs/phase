import { setImmediate } from "node:timers/promises";
import { afterEach, expect, it, vi } from "vitest";
import { localeArtFixtureResponse } from "../../services/__tests__/localeArtFixture.ts";
import { printingsFixtureResponse } from "../../services/__tests__/printingsFixture.ts";
import { placeholderWarRoom, WAR_ROOM_ORACLE, WAR_ROOM_ROWS } from "../../services/__tests__/realPrintingsFixtures.ts";
import { printingsShardKey } from "../../services/printingsShard.ts";
import { createOwnerArtCatalogReader, loadScryfallData, printingsShardUrl } from "../../services/scryfall.ts";
import { useConnectivityStore } from "../../stores/connectivityStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { arrivalArtAim, startArrivalArtWarmup } from "../arrivalArt.ts";

const preferences = usePreferencesStore.getState();
const connectivity = useConnectivityStore.getState();

afterEach(() => {
  useGameStore.getState().reset();
  usePreferencesStore.setState(preferences);
  useConnectivityStore.setState(connectivity);
  vi.unstubAllGlobals();
});

it("skips the German owner front but warms an English owner front in the same language", async () => {
  const [soc, cmm] = WAR_ROOM_ROWS;
  const entry = { ...placeholderWarRoom().entry, faces: soc.faces };
  const id = "ee1e3211-aaf3-4f53-a0b1-2e46e8f320ce";
  const url = (size: string) => `https://cards.scryfall.io/${size}/front/e/e/${id}.jpg`;
  const german = { id, faces: [{ normal: url("normal"), small: url("small"), art_crop: url("art_crop") }] };
  const fetch = vi.fn(async (request: string) => request === __SCRYFALL_DATA_URL__
    ? Response.json({ [WAR_ROOM_ORACLE]: entry })
    : printingsFixtureResponse({ [WAR_ROOM_ORACLE]: WAR_ROOM_ROWS }, request)
      ?? localeArtFixtureResponse({ [WAR_ROOM_ORACLE]: { [cmm.id]: german } }, request)
      ?? new Response(null, { status: 404 }));
  vi.stubGlobal("fetch", fetch);
  usePreferencesStore.setState({
    battlefieldCardDisplay: "art_crop", animationSpeedMultiplier: 1, vfxQuality: "full",
    showOwnerPrintings: true, language: "de",
  });
  useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  const reader = createOwnerArtCatalogReader();
  const input = { cardName: entry.name, oracleId: WAR_ROOM_ORACLE, faceIndex: 0, language: "de", offline: false };
  const surface = document.createElement("div");
  document.body.append(surface);
  const show = (row: typeof cmm) => {
    const card = gameObjectFactory.land().inHand().named(entry.name).params({
      display_visible_to_viewer: true, printed_ref: { oracle_id: WAR_ROOM_ORACLE, face_name: entry.name },
      printing: { set_code: row.set, collector_number: row.collector_number },
    }).build();
    useGameStore.setState({ gameState: gameStateFactory.withPlayers({ id: 0, hand: [card.id] }, 1).withObjects(card).build() });
    return card;
  };
  try {
    await loadScryfallData();
    await reader.prepare(input);
    await reader.prepareLocale("de", WAR_ROOM_ORACLE, false);
    expect(reader.read(input).printings).toEqual(WAR_ROOM_ROWS);
    expect(reader.imageUrl(cmm, 0, "normal", "de", WAR_ROOM_ORACLE)).toBe(url("normal"));
    expect(reader.imageUrl(soc, 0, "normal", "de", WAR_ROOM_ORACLE)).toBe(soc.faces[0].normal);
    fetch.mockClear();

    const localized = show(cmm);
    const stop = startArrivalArtWarmup();
    try {
      arrivalArtAim(surface, localized);
      await setImmediate();
      expect(fetch).not.toHaveBeenCalled();
      show(soc);
      await setImmediate();
      expect(fetch).toHaveBeenCalledExactlyOnceWith(printingsShardUrl(printingsShardKey(WAR_ROOM_ORACLE)!));
    } finally {
      stop();
    }
  } finally {
    surface.remove();
    reader.release();
  }
});

it.each([404, 503])("retries an offline skip but not a %i on objects updates", async (status) => {
  const oracle = "bc71ebf6-2056-41f7-be35-b2e5c34afa99";
  const shard = printingsShardUrl(printingsShardKey(oracle)!);
  const fetch = vi.fn(async () => new Response(null, { status }));
  vi.stubGlobal("fetch", fetch);
  usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", animationSpeedMultiplier: 1, vfxQuality: "full" });
  useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  const card = gameObjectFactory.land().inHand().named("Plains").params({
    display_visible_to_viewer: true, printed_ref: { oracle_id: oracle, face_name: "Plains" },
  }).build();
  const game = gameStateFactory.withPlayers({ id: 0, hand: [card.id] }, 1).withObjects(card).build();
  useGameStore.setState({ gameState: game });
  const stop = startArrivalArtWarmup();
  try {
    // The slot checks permission asynchronously, after warmup has queued the card.
    useConnectivityStore.setState({ forcedOffline: true });
    await setImmediate();
    expect(fetch).not.toHaveBeenCalled();
    useConnectivityStore.setState({ forcedOffline: false });
    for (let update = 0; update < 4; update++) {
      useGameStore.setState({ gameState: { ...game, objects: { ...game.objects } } });
      // Drain the reader's microtasks so in-flight deduplication cannot hide a retry.
      await setImmediate();
      expect(fetch).toHaveBeenCalledExactlyOnceWith(shard);
    }
  } finally {
    stop();
  }
});

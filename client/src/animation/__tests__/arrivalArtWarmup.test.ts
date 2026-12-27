import { setImmediate } from "node:timers/promises";
import { afterEach, expect, it, vi } from "vitest";
import { printingsShardKey } from "../../services/printingsShard.ts";
import { printingsShardUrl } from "../../services/scryfall.ts";
import { useConnectivityStore } from "../../stores/connectivityStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { startArrivalArtWarmup } from "../arrivalArt.ts";

const preferences = usePreferencesStore.getState();
const connectivity = useConnectivityStore.getState();

afterEach(() => {
  useGameStore.getState().reset();
  usePreferencesStore.setState(preferences);
  useConnectivityStore.setState(connectivity);
  vi.unstubAllGlobals();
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

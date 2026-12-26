import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { useEffect } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { growVerdict } from "../../animation/growEligibility.ts";
import { getCardPrintings, printingsShardKey, printingsShardUrl, residentOraclePrintings } from "../../services/scryfall.ts";
import type { PrintingEntry } from "../../services/scryfall.ts";
import { useConnectivityStore } from "../../stores/connectivityStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { buildGameObject, buildGameObjectWithCoreTypes, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../test/factories/gameStateFactory.ts";
import { useWarmGrowPrintings } from "../useWarmGrowPrintings.ts";

const { warm, readPrintings } = vi.hoisted(() => ({
  warm: vi.fn<typeof import("../../animation/growEligibility.ts").warmGrowPrintings>(),
  readPrintings: vi.fn<typeof getCardPrintings>(),
}));

vi.mock("../../animation/growEligibility.ts", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../animation/growEligibility.ts")>();
  return { ...actual, warmGrowPrintings: warm.mockImplementation(actual.warmGrowPrintings) };
});

vi.mock("../../services/scryfall.ts", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../services/scryfall.ts")>()),
  getCardPrintings: readPrintings,
  residentCardLayoutSync: (id: string) => id === "prototype" ? "prototype" : "normal",
  resolveOracleIdSync: (name: string) => name.toLowerCase(),
}));

const motion = vi.hoisted(() => ({ reduced: false }));
vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof import("framer-motion")>()),
  useReducedMotion: () => motion.reduced,
}));

function setReducedMotion(matches: boolean): void {
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: (query: string) => ({
      matches,
      media: query,
      onchange: null,
      addListener: () => {},
      removeListener: () => {},
      addEventListener: () => {},
      removeEventListener: () => {},
      dispatchEvent: () => false,
    }),
  });
}

beforeEach(() => {
  warm.mockClear();
  readPrintings.mockReset().mockResolvedValue([]);
  motion.reduced = false;
  setReducedMotion(false);
  useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  usePreferencesStore.setState({
    battlefieldCardDisplay: "art_crop",
    animationSpeedMultiplier: 1,
    cardAnimationStyle: "webgl",
    vfxQuality: "full",
  });
});

afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
  useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  vi.unstubAllGlobals();
});

describe("useWarmGrowPrintings", () => {
  it.each([
    ["Instant", "Instant", [], false],
    ["Sorcery", "Sorcery", [], false],
    ["Planeswalker", "Planeswalker", [], false],
    ["Saga", "Enchantment", ["Saga"], false],
    ["Prototype", "Artifact", [], false],
    ["Creature", "Creature", [], true],
    ["Land", "Land", [], true],
  ] as const)("warms only growable printings in hand (%s)", (name, type, subtypes, expected) => {
    const hand = buildGameObject({
      id: 1, name, zone: "Hand", display_visible_to_viewer: true,
      card_types: { core_types: [type], supertypes: [], subtypes: [...subtypes] },
    });
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hand) }) });

    renderHook(() => useWarmGrowPrintings());

    expect(readPrintings.mock.calls.map(([oracleId]) => oracleId)).toEqual(expected ? [name.toLowerCase()] : []);
  });

  it("skips a shard read in Work Offline and warms the same card after reconnecting", async () => {
    const actual = await vi.importActual<typeof import("../../services/scryfall.ts")>("../../services/scryfall.ts");
    readPrintings.mockImplementation(actual.getCardPrintings);
    const coldOracle = "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c";
    const residentOracle = "68954295-54e3-4303-a6bc-fc4547a4e3a3";
    const coldUrl = printingsShardUrl(printingsShardKey(coldOracle)!);
    const residentUrl = printingsShardUrl(printingsShardKey(residentOracle)!);
    const face = "https://cards.scryfall.io/normal/front/1/2/12345678-1234-4321-8765-123456789abc.jpg";
    const row: PrintingEntry = {
      id: "12345678-1234-4321-8765-123456789abc", collector_number: "1",
      set: "tst", set_name: "Test", released_at: "2024-01-01",
      border_color: "black", frame: "2015", frame_effects: [], full_art: false,
      faces: [{ normal: face }],
    };
    const fetchShard = vi.fn(async (url: RequestInfo | URL) => {
      if (url === coldUrl) return new Response(JSON.stringify({ [coldOracle]: [row] }));
      if (url === residentUrl) return new Response(JSON.stringify({ [residentOracle]: [row] }));
      return new Response(null, { status: 404 });
    });
    vi.stubGlobal("fetch", fetchShard);
    await actual.getCardPrintings(residentOracle);
    expect(fetchShard).toHaveBeenCalledWith(residentUrl);
    expect(residentOraclePrintings(coldOracle)).toBeUndefined();
    fetchShard.mockClear();

    const hand = buildGameObjectWithCoreTypes(["Creature"], {
      id: 1, name: "Eternal Witness", zone: "Hand", display_visible_to_viewer: true,
      printed_ref: { oracle_id: coldOracle, face_name: "Eternal Witness" },
    });
    const battlefield = buildGameObjectWithCoreTypes(["Creature"], {
      id: 2, name: "Llanowar Elves", zone: "Battlefield",
      printed_ref: { oracle_id: residentOracle, face_name: "Llanowar Elves" },
    });
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hand, battlefield) }) });

    renderHook(() => {
      // Go offline after rendering captured the enabled gate, before its scan.
      useEffect(() => { useConnectivityStore.setState({ forcedOffline: true }); }, []);
      useWarmGrowPrintings();
    });
    expect(warm).toHaveBeenCalledWith(hand.id);
    await act(async () => {});
    expect(fetchShard).not.toHaveBeenCalled();
    expect(residentOraclePrintings(coldOracle)).toBeUndefined();
    expect(growVerdict(battlefield.id, face)).toBe("grow");

    act(() => useConnectivityStore.setState({ forcedOffline: false }));
    await waitFor(() => expect(residentOraclePrintings(coldOracle)).toEqual([row]));
    expect(fetchShard.mock.calls).toEqual([[coldUrl]]);
  });

  it("warms the printings of cards in the hand and on the stack only", () => {
    const hand = buildGameObject({ id: 1, zone: "Hand", display_visible_to_viewer: true });
    const stack = buildGameObject({ id: 2, zone: "Stack", display_visible_to_viewer: true });
    const battlefield = buildGameObject({ id: 3, zone: "Battlefield" });
    const graveyard = buildGameObject({ id: 4, zone: "Graveyard" });
    const library = buildGameObject({ id: 5, zone: "Library" });
    const exile = buildGameObject({ id: 6, zone: "Exile" });
    const command = buildGameObject({ id: 7, zone: "Command" });
    useGameStore.setState({
      gameState: buildGameState({
        objects: buildObjectMap(hand, stack, battlefield, graveyard, library, exile, command),
      }),
    });

    renderHook(() => useWarmGrowPrintings());

    expect(warm.mock.calls.map(([id]) => id)).toEqual([1, 2]);
  });

  it("skips a Grow-only queued shard offline and retries the same card online", async () => {
    const actual = await vi.importActual<typeof import("../../services/scryfall.ts")>("../../services/scryfall.ts");
    readPrintings.mockImplementation(actual.getCardPrintings);
    const ids = ["a", "b", "c", "d"].map((prefix) => `${prefix}7100000-0000-4000-8000-000000000001`);
    const [first, second, growOnly, shared] = ids;
    const [firstUrl, secondUrl, growUrl, sharedUrl] = ids.map((id) => printingsShardUrl(printingsShardKey(id)!));
    let release!: () => void;
    const holdingSlots = new Promise<void>((resolve) => { release = resolve; });
    const fetchShard = vi.fn(async (url: RequestInfo | URL) => {
      if (url === firstUrl || url === secondUrl) await holdingSlots;
      return new Response("{}");
    });
    vi.stubGlobal("fetch", fetchShard);
    const blockers = [actual.getCardPrintings(first), actual.getCardPrintings(second)];
    await waitFor(() => expect(fetchShard).toHaveBeenCalledTimes(2));
    const inHand = (id: number, oracleId: string) => buildGameObjectWithCoreTypes(["Creature"], {
      id, zone: "Hand", display_visible_to_viewer: true,
      printed_ref: { oracle_id: oracleId, face_name: "Test" },
    });
    useGameStore.setState({
      gameState: buildGameState({ objects: buildObjectMap(inHand(11, growOnly), inHand(12, shared)) }),
    });
    renderHook(() => useWarmGrowPrintings());
    expect(readPrintings).toHaveBeenCalledTimes(2);
    const ordinary = actual.getCardPrintings(shared);
    act(() => useConnectivityStore.setState({ forcedOffline: true }));
    await act(async () => {
      release();
      await Promise.all([...blockers, ordinary]);
    });
    expect(fetchShard).toHaveBeenCalledWith(sharedUrl);
    expect(fetchShard).not.toHaveBeenCalledWith(growUrl);
    expect(residentOraclePrintings(growOnly)).toBeUndefined();

    act(() => useConnectivityStore.setState({ forcedOffline: false }));
    await waitFor(() => expect(residentOraclePrintings(growOnly)).toEqual([]));
    expect(fetchShard.mock.calls.filter(([url]) => url === growUrl)).toHaveLength(1);
    expect(fetchShard.mock.calls.filter(([url]) => url === sharedUrl)).toHaveLength(1);
  });

  it("warms nothing when the battlefield shows full cards", () => {
    usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" });
    const hand = buildGameObject({ id: 1, zone: "Hand", display_visible_to_viewer: true });
    const stack = buildGameObject({ id: 2, zone: "Stack", display_visible_to_viewer: true });
    useGameStore.setState({
      gameState: buildGameState({ objects: buildObjectMap(hand, stack) }),
    });

    renderHook(() => useWarmGrowPrintings());

    expect(warm).not.toHaveBeenCalled();
  });

  it("warms only the newly arrived cards when the objects change", () => {
    const hand = buildGameObject({ id: 1, zone: "Hand", display_visible_to_viewer: true });
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hand) }) });
    renderHook(() => useWarmGrowPrintings());
    expect(warm.mock.calls.map(([id]) => id)).toEqual([1]);

    warm.mockClear();
    const handAgain = buildGameObject({ id: 1, zone: "Hand", display_visible_to_viewer: true });
    const stack = buildGameObject({ id: 2, zone: "Stack", display_visible_to_viewer: true });
    const battlefield = buildGameObject({ id: 3, zone: "Battlefield" });
    act(() => {
      useGameStore.setState({
        gameState: buildGameState({ objects: buildObjectMap(handAgain, stack, battlefield) }),
      });
    });

    expect(warm.mock.calls.map(([id]) => id)).toEqual([2]);
  });

  it("does not warm a named hand card that is not visible, and warms it once it is", () => {
    const hidden = buildGameObject({
      id: 1, name: "Hidden Creature", zone: "Hand", display_visible_to_viewer: false,
    });
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hidden) }) });
    renderHook(() => useWarmGrowPrintings());
    expect(warm).not.toHaveBeenCalled();

    const shown = buildGameObject({
      id: 1, name: "Hidden Creature", zone: "Hand", display_visible_to_viewer: true,
    });
    act(() => {
      useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(shown) }) });
    });
    expect(warm.mock.calls.map(([id]) => id)).toEqual([1]);
  });

  it.each(["OS reduced motion", "app reduced motion", "zero animation speed"] as const)(
    "warms nothing under %s",
    (mode) => {
      if (mode === "OS reduced motion") setReducedMotion(true);
      if (mode === "app reduced motion") motion.reduced = true;
      if (mode === "zero animation speed") usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
      const hand = buildGameObject({ id: 1, zone: "Hand", display_visible_to_viewer: true });
      useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hand) }) });

      renderHook(() => useWarmGrowPrintings());

      expect(warm).not.toHaveBeenCalled();
    },
  );

  it("still warms with the Classic card animation style", () => {
    usePreferencesStore.setState({ cardAnimationStyle: "classic" });
    const hand = buildGameObject({ id: 1, zone: "Hand", display_visible_to_viewer: true });
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hand) }) });

    renderHook(() => useWarmGrowPrintings());

    expect(warm.mock.calls.map(([id]) => id)).toEqual([1]);
  });
});

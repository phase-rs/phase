import { cleanup, render } from "@testing-library/react";
import { useEffect } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { PrintingEntry } from "../../../services/scryfall.ts";
import { useConnectivityStore } from "../../../stores/connectivityStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { GrowArtWarmers } from "../GrowArtWarmers.tsx";

function image(name: string, size: "normal" | "art_crop"): string {
  return `https://cards.scryfall.io/${size}/front/0/1/${name.toLowerCase().replaceAll(" ", "-")}.jpg`;
}

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: (name: string) => ({ src: image(name, "art_crop") }),
}));

const catalog = vi.hoisted(() => ({ fullArt: false }));

vi.mock("../../../services/scryfall.ts", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../../services/scryfall.ts")>()),
  residentCardLayoutSync: (id: string) => id === "prototype" ? "prototype" : "normal",
  resolveOracleIdSync: (name: string) => name.toLowerCase(),
  residentOraclePrintings: (id: string): PrintingEntry[] => [{
    id, set: "m19", set_name: "Core Set 2019", collector_number: "314", released_at: "2018-07-13",
    border_color: "black", frame: "2015", frame_effects: [], full_art: catalog.fullArt,
    faces: [{ normal: image(id, "normal"), art_crop: image(id, "art_crop") }],
  }],
  buildLocalSearchCard: ({ name }: { name: string }) => ({
    image_uris: { normal: image(name, "normal"), art_crop: image(name, "art_crop") },
  }),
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

interface LoadedImage {
  src: string;
}

let images: LoadedImage[] = [];

class FakeImage {
  src = "";

  constructor() {
    images.push(this);
  }
}

beforeEach(() => {
  images = [];
  vi.stubGlobal("Image", FakeImage);
  catalog.fullArt = false;
  useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  motion.reduced = false;
  setReducedMotion(false);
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

function visibleObject(id: number, name: string, zone: "Hand" | "Stack" | "Battlefield") {
  return buildGameObject({ id, name, zone, display_visible_to_viewer: true });
}

describe("GrowArtWarmers", () => {
  it.each([
    ["Instant", "Instant", [], false],
    ["Sorcery", "Sorcery", [], false],
    ["Planeswalker", "Planeswalker", [], false],
    ["Saga", "Enchantment", ["Saga"], false],
    ["Prototype", "Artifact", [], false],
    ["Creature", "Creature", [], true],
    ["Land", "Land", [], true],
  ] as const)("loads art only for growable cards in hand (%s)", (name, type, subtypes, expected) => {
    const hand = buildGameObject({
      id: 1, name, zone: "Hand", display_visible_to_viewer: true,
      card_types: { core_types: [type], supertypes: [], subtypes: [...subtypes] },
    });
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hand) }) });

    render(<GrowArtWarmers />);

    expect(images.map(({ src }) => src)).toEqual(expected ? [image(name, "art_crop")] : []);
  });

  it("loads art crops for visible non-token cards in the hand and on the stack", () => {
    const hand = visibleObject(10, "Hand Creature", "Hand");
    const stack = visibleObject(11, "Stack Spell", "Stack");
    const hidden = buildGameObject({ id: 12, name: "Hidden Card", zone: "Hand", display_visible_to_viewer: false });
    const token = buildGameObject({
      id: 13,
      name: "Soldier Token",
      zone: "Stack",
      display_visible_to_viewer: true,
      is_token: true,
      display_source: "Token",
    });
    const battlefield = visibleObject(14, "Battlefield Creature", "Battlefield");
    useGameStore.setState({
      gameState: buildGameState({ objects: buildObjectMap(hand, stack, hidden, token, battlefield) }),
    });

    render(<GrowArtWarmers />);

    expect(images.map(({ src }) => src)).toEqual([image("Hand Creature", "art_crop"), image("Stack Spell", "art_crop")]);
  });

  it("skips art for a printing whose resident frame makes it ineligible", () => {
    catalog.fullArt = true;
    const hand = visibleObject(10, "Hand Creature", "Hand");
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hand) }) });

    render(<GrowArtWarmers />);

    expect(images).toHaveLength(0);
  });

  it("starts no image if Work Offline turns on before the art effect", () => {
    const hand = visibleObject(10, "Hand Creature", "Hand");
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hand) }) });
    function GoOffline() {
      useEffect(() => { useConnectivityStore.setState({ forcedOffline: true }); }, []);
      return null;
    }

    render(<><GoOffline /><GrowArtWarmers /></>);

    expect(images).toHaveLength(0);
  });

  it("loads nothing when the battlefield shows full cards", () => {
    usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" });
    const hand = visibleObject(10, "Hand Creature", "Hand");
    const stack = visibleObject(11, "Stack Spell", "Stack");
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hand, stack) }) });

    render(<GrowArtWarmers />);

    expect(images).toHaveLength(0);
  });

  it.each(["OS reduced motion", "app reduced motion", "zero animation speed", "minimal VFX quality"] as const)(
    "loads nothing under %s",
    (mode) => {
      if (mode === "OS reduced motion") setReducedMotion(true);
      if (mode === "app reduced motion") motion.reduced = true;
      if (mode === "zero animation speed") usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
      if (mode === "minimal VFX quality") usePreferencesStore.setState({ vfxQuality: "minimal" });
      const hand = visibleObject(10, "Hand Creature", "Hand");
      useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hand) }) });

      render(<GrowArtWarmers />);

      expect(images).toHaveLength(0);
    },
  );

  it("still warms with the Classic card animation style", () => {
    usePreferencesStore.setState({ cardAnimationStyle: "classic" });
    const hand = visibleObject(10, "Hand Creature", "Hand");
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hand) }) });

    render(<GrowArtWarmers />);

    expect(images.map(({ src }) => src)).toEqual([image("Hand Creature", "art_crop")]);
  });
});

import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useCardImage } from "../../../hooks/useCardImage.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { GrowArtWarmers } from "../GrowArtWarmers.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: vi.fn((name: string) => ({ src: `test-art:${name}` })),
}));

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
  vi.mocked(useCardImage).mockClear();
  usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop" });
});

afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
  vi.unstubAllGlobals();
});

function visibleObject(id: number, name: string, zone: "Hand" | "Stack" | "Battlefield") {
  return buildGameObject({ id, name, zone, display_visible_to_viewer: true });
}

describe("GrowArtWarmers", () => {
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

    const calls = vi.mocked(useCardImage).mock.calls;
    expect(calls.map(([name]) => name)).toEqual(["Hand Creature", "Stack Spell"]);
    for (const [, options] of calls) expect(options?.size).toBe("art_crop");
    expect(images.map((image) => image.src)).toEqual(["test-art:Hand Creature", "test-art:Stack Spell"]);
  });

  it("loads nothing when the battlefield shows full cards", () => {
    usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" });
    const hand = visibleObject(10, "Hand Creature", "Hand");
    const stack = visibleObject(11, "Stack Spell", "Stack");
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hand, stack) }) });

    render(<GrowArtWarmers />);

    expect(vi.mocked(useCardImage)).not.toHaveBeenCalled();
    expect(images).toHaveLength(0);
  });
});

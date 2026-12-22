import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useCardImage } from "../../../hooks/useCardImage.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { holdPilePicture, recordPileLoss } from "../../../stores/pileLossStore.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { ArtCropCard } from "../ArtCropCard.tsx";
import { CardImage } from "../CardImage.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: vi.fn(() => ({ src: "card-back.png", isLoading: false })),
  useCardImage: vi.fn(),
}));

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useLocalizedCardName: (name: string | null) => name,
}));

const BEAR = 5;
const held = () => document.querySelector("[data-held-picture]");
const shows = (src: string | null, isLoading: boolean, advanceFailedSource?: (src: string) => void) =>
  vi.mocked(useCardImage).mockReturnValue({ src, isLoading, isRotated: false, isFlip: false, advanceFailedSource });

const TILE_FACE = { occurrence: `${BEAR}:0`, face: "Runeclaw Bear", session: 0 };
const TILES = [
  ["art crop", () => <ArtCropCard objectId={BEAR} keepsFace />],
  ["full card", () => <CardImage battlefieldTile cardName="Runeclaw Bear" heldPictureOf={BEAR} tileFace={TILE_FACE} />],
] as const;

/** Leaves `BEAR`'s pile a picture, as a loss that is about to commit does. */
function holdPicture() {
  recordPileLoss(1, [1], true);
  holdPilePicture(1, [BEAR], document.createElement("canvas"));
}

beforeEach(() => {
  const bear = gameObjectFactory.withId(BEAR).named("Runeclaw Bear").creature(2, 2).onBattlefield().build();
  useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(bear) }), lastCommittedSeq: 0 });
  useAnimationStore.setState({ abandonedSnapshotSeq: 0 });
});

afterEach(() => {
  cleanup();
  useGameStore.setState((state) => ({ gameSessionGeneration: state.gameSessionGeneration + 1 }));
  useGameStore.getState().reset();
  vi.restoreAllMocks();
});

describe.each(TILES)("a %s tile that takes over a pile", (_name, tile) => {
  it("shows the pile's picture until its own has decoded", async () => {
    let decoded = () => {};
    vi.spyOn(HTMLImageElement.prototype, "decode").mockImplementation(() => new Promise((resolve) => { decoded = resolve; }));
    holdPicture();
    shows("bear.png", false);
    render(tile());
    expect(held()).not.toBeNull();
    fireEvent.load(screen.getByAltText("Runeclaw Bear"));
    expect(held()).not.toBeNull();
    await act(async () => decoded());
    expect(held()).toBeNull();
  });

  it("shows it while the art is still being looked up", () => {
    holdPicture();
    shows(null, true);
    render(tile());
    expect(held()).not.toBeNull();
  });

  it.each([
    ["does not load", async () => { fireEvent.error(screen.getByAltText("Runeclaw Bear")); }],
    ["does not decode", async () => {
      vi.spyOn(HTMLImageElement.prototype, "decode").mockRejectedValue(new Error("broken"));
      await act(async () => { fireEvent.load(screen.getByAltText("Runeclaw Bear")); });
    }],
  ])("drops it and asks for the next source when its own picture %s", async (_case, fail) => {
    const advanceFailedSource = vi.fn();
    holdPicture();
    shows("bear.png", false, advanceFailedSource);
    render(tile());
    await fail();
    expect(held()).toBeNull();
    expect(advanceFailedSource).toHaveBeenCalledExactlyOnceWith("bear.png");
  });

  it.each([
    ["an undo", () => useGameStore.setState((state) => ({ rewindCount: state.rewindCount + 1 }))],
    ["a new game", () => useGameStore.setState((state) => ({ gameSessionGeneration: state.gameSessionGeneration + 1 }))],
    ["an abandoned game", () => useAnimationStore.setState({ abandonedSnapshotSeq: 1 })],
  ])("drops it at once on %s", (_case, happen) => {
    holdPicture();
    shows("bear.png", false);
    render(tile());
    expect(held()).not.toBeNull();
    act(happen);
    expect(held()).toBeNull();
  });

  it("does not put it under the look of a card without art", () => {
    holdPicture();
    shows(null, false);
    render(tile());
    expect(held()).toBeNull();
  });

  it("has nothing to hold when it was already on screen", () => {
    shows("bear.png", false);
    render(tile());
    act(holdPicture);
    expect(held()).toBeNull();
  });
});

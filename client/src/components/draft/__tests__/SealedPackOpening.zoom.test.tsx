import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MotionGlobalConfig } from "framer-motion";

import { SealedPackOpening } from "../SealedPackOpening";
import type { DraftCardInstance, DraftPlayerView } from "../../../adapter/draft-adapter";
import { usePreferencesStore } from "../../../stores/preferencesStore";

// The real hover preview and card preview run here: only the image lookup is
// faked, and its URL names the face and printing that were asked for.
vi.mock("../../../hooks/useCardImage", () => ({
  useCardImage: (
    name: string,
    options?: { faceIndex?: number; sourcePrinting?: { setCode: string; collectorNumber: string } },
  ) => ({
    src: name
      ? `/art/${name}/${options?.faceIndex ?? 0}/${options?.sourcePrinting?.setCode}-${options?.sourcePrinting?.collectorNumber}`
      : null,
    isLoading: false,
  }),
}));

vi.mock("../../../services/scryfall", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../services/scryfall")>(),
  resolveAlternateCardFaceSync: (name: string) => name === "Delver of Secrets"
    ? { name: "Insectile Aberration", faceIndex: 1 }
    : null,
}));

const pull = (name: string, collectorNumber: string): DraftCardInstance => ({
  instance_id: name,
  name,
  set_code: "isd",
  collector_number: collectorNumber,
  rarity: "common",
  colors: ["U"],
  cmc: 1,
  type_line: "Creature — Human Wizard",
});

const VIEW = {
  pack_count: 1,
  sealed_packs: [[pull("Delver of Secrets", "51"), pull("Think Twice", "83")]],
  pool: [],
  pool_groups: { type_groups: [] },
} as unknown as DraftPlayerView;

const zoomSrc = () => document.querySelector("[data-card-preview] img")?.getAttribute("src") ?? null;
const zoom = () => document.querySelector("[data-card-preview]");

async function openPack() {
  render(<SealedPackOpening view={VIEW} onComplete={vi.fn()} />);
  fireEvent.click(screen.getByRole("button", { name: "Open pack" }));
  const art = await screen.findByAltText("Delver of Secrets");
  return art.closest("[data-deck-card-hover]") as HTMLElement;
}

const flip = () => fireEvent.click(screen.getByRole("button", { name: "Show other face of Delver of Secrets" }));
const mouse = { pointerType: "mouse" };

describe("SealedPackOpening zoom", () => {
  beforeEach(() => {
    usePreferencesStore.setState({ draftCardPreviewMode: "follow" });
    MotionGlobalConfig.skipAnimations = true;
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.unstubAllGlobals();
    MotionGlobalConfig.skipAnimations = false;
  });

  it("zooms the flipped side of a pull, in the pull's printing", async () => {
    const tile = await openPack();
    flip();
    fireEvent.pointerEnter(tile, mouse);

    await waitFor(() => expect(zoomSrc()).toBe("/art/Delver of Secrets/1/isd-51"));
  });

  it("zooms the flipped side on a long press", async () => {
    const tile = await openPack();
    flip();
    vi.useFakeTimers();
    fireEvent.pointerDown(tile, { pointerType: "touch", isPrimary: true, button: 0, pointerId: 1 });
    act(() => { vi.advanceTimersByTime(600); });
    vi.useRealTimers();

    await waitFor(() => expect(zoomSrc()).toBe("/art/Delver of Secrets/1/isd-51"));
  });

  it("updates an open zoom when the card is flipped, both ways", async () => {
    const tile = await openPack();
    fireEvent.pointerEnter(tile, mouse);
    await waitFor(() => expect(zoomSrc()).toBe("/art/Delver of Secrets/0/isd-51"));

    flip();
    await waitFor(() => expect(zoomSrc()).toBe("/art/Delver of Secrets/1/isd-51"));
    flip();
    await waitFor(() => expect(zoomSrc()).toBe("/art/Delver of Secrets/0/isd-51"));
  });

  it("does not open a zoom by flipping", async () => {
    await openPack();
    flip();

    expect(zoom()).toBeNull();
  });

  it("keeps the zoom when the pointer moves onto it, and closes it when the pointer leaves both", async () => {
    // A narrow window, where the zoom's picture lies over the pulls and takes the pointer.
    vi.stubGlobal("innerWidth", 800);
    const tile = await openPack();
    fireEvent.pointerEnter(tile, mouse);
    await waitFor(() => expect(zoomSrc()).not.toBeNull());
    const picture = document.querySelector("[data-card-preview] img")!;

    fireEvent.pointerLeave(tile, { ...mouse, relatedTarget: picture });
    fireEvent.pointerMove(picture, mouse);
    // A closing zoom stays in the DOM until its exit ends, so wait that out.
    await act(() => new Promise((resolve) => setTimeout(resolve, 200)));
    expect(zoom()).not.toBeNull();

    fireEvent.pointerMove(document.body, mouse);
    await waitFor(() => expect(zoom()).toBeNull());
  });
});

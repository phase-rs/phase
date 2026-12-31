import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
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
  resolveAlternateCardFaceSync: (name: string) => ({
    "Delver of Secrets": { name: "Insectile Aberration", faceIndex: 1 },
    "Bloodline Keeper": { name: "Lord of Lineage", faceIndex: 1 },
  })[name] ?? null,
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
  sealed_packs: [[pull("Delver of Secrets", "51"), pull("Bloodline Keeper", "90"), pull("Think Twice", "83")]],
  pool: [],
  pool_groups: { type_groups: [] },
} as unknown as DraftPlayerView;

const zoomSrc = () => document.querySelector("[data-card-preview] img")?.getAttribute("src") ?? null;
const zoom = () => document.querySelector<HTMLElement>("[data-card-preview]");

async function openPack() {
  render(<SealedPackOpening view={VIEW} onComplete={vi.fn()} />);
  fireEvent.click(screen.getByRole("button", { name: "Open pack" }));
  const art = await screen.findByAltText("Delver of Secrets");
  // The cards mount in an animation callback; let their mount effects run first.
  await act(async () => {});
  return art.closest("[data-deck-card-hover]") as HTMLElement;
}

/** A whole press, as a pointer makes it: the page sees the press before the click. */
function press(target: Element, pointer: { pointerType: string }) {
  fireEvent.pointerDown(target, pointer);
  if (pointer.pointerType === "touch") {
    fireEvent.touchStart(target);
    // A finger rarely lifts without moving a little.
    fireEvent.touchMove(target);
    fireEvent.touchEnd(target);
  }
  fireEvent.pointerUp(target, pointer);
  fireEvent.click(target, { detail: 1 });
}
const mouse = { pointerType: "mouse" };
const touch = { pointerType: "touch" };
const flipButton = (name = "Delver of Secrets") => screen.getByRole("button", { name: `Show other face of ${name}` });
const flip = (pointer = mouse) => press(flipButton(), pointer);
/** A closing zoom stays in the DOM until its exit ends, so wait that out. */
const settle = () => act(() => new Promise((resolve) => setTimeout(resolve, 200)));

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
    await settle();
    expect(zoom()).not.toBeNull();

    fireEvent.pointerMove(document.body, mouse);
    await waitFor(() => expect(zoom()).toBeNull());
  });

  describe("in a narrow window, where any press closes the zoom", () => {
    beforeEach(() => vi.stubGlobal("innerWidth", 800));

    async function zoomDelver(pointer: { pointerType: string }) {
      const tile = await openPack();
      if (pointer.pointerType === "mouse") {
        fireEvent.pointerEnter(tile, mouse);
      } else {
        vi.useFakeTimers();
        fireEvent.pointerDown(tile, { ...touch, isPrimary: true, button: 0, pointerId: 1 });
        act(() => { vi.advanceTimersByTime(600); });
        fireEvent.pointerUp(tile, { ...touch, pointerId: 1 });
        act(() => { vi.advanceTimersByTime(100); });
        vi.useRealTimers();
      }
      await waitFor(() => expect(zoomSrc()).toBe("/art/Delver of Secrets/0/isd-51"));
      // The zoom starts listening for a press just after the one that opened it.
      await settle();
    }

    it.each([["mouse", mouse], ["finger", touch]])("keeps the zoom through a %s press on its card's flip button, both ways", async (_name, pointer) => {
      await zoomDelver(pointer);

      for (const side of [1, 0]) {
        flip(pointer);
        await settle();
        expect(zoomSrc()).toBe(`/art/Delver of Secrets/${side}/isd-51`);
      }

      press(document.body, pointer);
      await waitFor(() => expect(zoom()).toBeNull());
    });

    it.each([["mouse", mouse], ["finger", touch]])("turns the card and its pull over by the zoom's own button with a %s, both ways", async (_name, pointer) => {
      await zoomDelver(pointer);

      for (const [side, shown] of [[1, "Insectile Aberration"], [0, "Delver of Secrets"]] as const) {
        press(within(zoom()!).getByRole("button", { name: /Flip/ }), pointer);
        await settle();
        expect(zoomSrc()).toBe(`/art/Delver of Secrets/${side}/isd-51`);
        expect(within(flipButton().parentElement!).getByAltText(shown)).toBeInTheDocument();
      }

      press(document.querySelector("[data-card-preview] img")!, pointer);
      await waitFor(() => expect(zoom()).toBeNull());
    });

    it("does not turn the card when the finger that opened the zoom lifts over the zoom's button", async () => {
      await zoomDelver(touch);
      const button = within(zoom()!).getByRole("button", { name: /Flip/ });

      // The click of a press that began on the pull, before the button was there.
      fireEvent.click(button, { detail: 1 });
      await settle();
      expect(zoomSrc()).toBe("/art/Delver of Secrets/0/isd-51");

      // The keyboard presses no pointer.
      fireEvent.click(button, { detail: 0 });
      await waitFor(() => expect(zoomSrc()).toBe("/art/Delver of Secrets/1/isd-51"));
    });

    it("offers no flip in the zoom of a card with one face", async () => {
      await openPack();
      fireEvent.pointerEnter(screen.getByAltText("Think Twice").closest("[data-deck-card-hover]")!, mouse);
      await waitFor(() => expect(zoomSrc()).toBe("/art/Think Twice/0/isd-83"));

      expect(within(zoom()!).queryByRole("button")).toBeNull();
    });

    it.each([
      ["the page", () => document.body],
      ["the card itself", () => flipButton().parentElement!],
      ["another card's flip button", () => flipButton("Bloodline Keeper")],
    ])("closes the zoom on a press on %s", async (_name, target) => {
      await zoomDelver(touch);

      press(target(), touch);
      await waitFor(() => expect(zoom()).toBeNull());
    });
  });
});

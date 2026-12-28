import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { CardPrinting } from "../../../adapter/types.ts";
import { useCardImage } from "../../../hooks/useCardImage.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useGameStore } from "../../../stores/gameStore";
import { useGameSleeveImage } from "../../../services/gameSleeves";
import { sleeveAsset, type BackPresentation } from "../../../services/sleeves.ts";
import { CardImage } from "../CardImage.tsx";

const mockUseEngineCardData = vi.hoisted(() => vi.fn<() => { name: string; oracle_text?: string } | null>(() => null));

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: vi.fn(() => ({ src: "card-back.png", isLoading: false })),
  useCardImage: vi.fn(() => ({
    src: null,
    isLoading: true,
    isRotated: false,
    isFlip: false,
  })),
}));

// The engine card DB has no entry for a token like `Banana` (issue #6156), so
// the component's own Oracle-text lookup returns nothing; tests pass Oracle text
// explicitly via the prop when they want to exercise that branch.
vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: mockUseEngineCardData,
}));

const mockUseCardImage = vi.mocked(useCardImage);

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe("CardImage art fallback (issue #6156)", () => {
  it("shows the loading pulse (not the text tile) while art is resolving", () => {
    mockUseCardImage.mockReturnValue({
      src: null,
      isLoading: true,
      isRotated: false,
      isFlip: false,
    });

    render(<CardImage cardName="Banana" isToken />);

    expect(mockUseEngineCardData).toHaveBeenCalledWith(null);
    // Positive guard first: the pulse element must actually be in the document.
    // Without this the two negative assertions below would also pass if the
    // loading branch rendered nothing at all, or threw.
    expect(screen.getByLabelText("Loading Banana")).toBeInTheDocument();
    // The deliberate text tile carries role="img"; the loading pulse does not.
    expect(screen.queryByRole("img")).toBeNull();
    // No visible name text while loading — the pulse is featureless by design.
    expect(screen.queryByText("Banana")).toBeNull();
  });

  it("renders the name text tile for an artless token once resolution finishes with no src", () => {
    // Kibo, Uktabi Prince's Banana: no official paper printing → null token src.
    mockUseCardImage.mockReturnValue({
      src: null,
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });

    render(<CardImage cardName="Banana" isToken />);

    expect(mockUseEngineCardData).toHaveBeenCalledWith("Banana");
    const tile = screen.getByRole("img", { name: "Banana" });
    expect(tile).toBeInTheDocument();
    expect(screen.getByText("Banana")).toBeInTheDocument();
    // No <img> element is emitted for the artless case, so nothing can render as
    // a broken/black square.
    expect(document.querySelector("img")).toBeNull();
  });

  it("uses the localized name alongside localized text when art is unavailable", () => {
    mockUseCardImage.mockReturnValue({ src: null, isLoading: false, isRotated: false, isFlip: false });
    mockUseEngineCardData.mockReturnValueOnce({ name: "機能不全ダニ", oracle_text: "日本語の印刷本文" });

    render(<CardImage cardName="Haywire Mite" />);

    expect(screen.getByRole("img", { name: "機能不全ダニ" })).toBeInTheDocument();
    expect(screen.getByText("日本語の印刷本文")).toBeInTheDocument();
    expect(mockUseEngineCardData).toHaveBeenCalledWith("Haywire Mite");
  });

  it("includes the Oracle text in the fallback tile when it is known", () => {
    mockUseCardImage.mockReturnValue({
      src: null,
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });

    render(
      <CardImage
        cardName="Banana"
        isToken
        oracleText="{T}, Sacrifice this artifact: Add one mana of any color. You gain 1 life."
      />,
    );

    // The rules text sits beside the tile's image role, readable as text.
    // Use textContent so the assertion is robust to how RichLabel segments the
    // text around mana symbols (the "{T}" renders as a symbol, not text).
    const rules = screen.getByRole("img", { name: "Banana" }).nextElementSibling;
    expect(rules?.textContent).toContain("You gain 1 life.");
  });

  it("falls back to the name text tile when a resolved image fails to load", () => {
    const advanceFailedSource = vi.fn();
    mockUseCardImage.mockReturnValue({
      src: "https://example.invalid/banana.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
      advanceFailedSource,
    });

    const { rerender } = render(<CardImage cardName="Reveillark" />);

    // The <img> renders first...
    const img = document.querySelector("img");
    expect(img).not.toBeNull();

    // ...then the hook advances the exact failed source. Its settled result
    // drives the component to the same text tile.
    fireEvent.error(img!);
    expect(advanceFailedSource).toHaveBeenCalledWith("https://example.invalid/banana.png");
    mockUseCardImage.mockReturnValue({
      src: null,
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    rerender(<CardImage cardName="Reveillark" />);

    expect(screen.getByRole("img", { name: "Reveillark" })).toBeInTheDocument();
    expect(screen.getByText("Reveillark")).toBeInTheDocument();
  });

  it("never shows the artless tile while a lookup is still in flight", () => {
    // Guards a regression this PR briefly shipped on the mobile preview: the
    // fallback was derived from `!src` alone, but useCardImage assigns `src` in
    // a post-render effect, so `src` is null on EVERY first paint. Deriving the
    // tile from `!src` without consulting `isLoading` flashes "no art" before
    // every normal card's art. Only a SETTLED lookup may show the tile.
    mockUseCardImage.mockReturnValue({
      src: null,
      isLoading: true,
      isRotated: false,
      isFlip: false,
    });

    render(<CardImage cardName="Lightning Bolt" />);

    expect(screen.queryByRole("img", { name: "Lightning Bolt" })).toBeNull();
    expect(screen.getByLabelText("Loading Lightning Bolt")).toBeInTheDocument();
  });

  // #11008: a reload of the same card elsewhere re-resolves this surface too.
  // The hook hands back the card's last good image while it does, and the
  // surface keeps showing it instead of flashing the pulse.
  it("keeps showing the card's art while it re-resolves", () => {
    mockUseCardImage.mockReturnValue({
      src: "https://example.invalid/reveillark.png",
      isLoading: true,
      isRotated: false,
      isFlip: false,
    });

    render(<CardImage cardName="Reveillark" />);

    expect(document.querySelector("img")).toHaveAttribute("src", "https://example.invalid/reveillark.png");
    expect(screen.queryByLabelText("Loading Reveillark")).toBeNull();
  });

  it("keeps the unimplemented-mechanics badge visible on the fallback tile", () => {
    // The fallback is swapped in place of the <img> rather than early-returned,
    // so the overlay badges survive. An artless card losing its "!" warning
    // would trade one information loss for another.
    mockUseCardImage.mockReturnValue({
      src: null,
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });

    render(<CardImage cardName="Banana" isToken unimplementedMechanics={["Food"]} />);

    expect(screen.getByRole("img", { name: "Banana" })).toBeInTheDocument();
    expect(screen.getByText("!")).toBeInTheDocument();
  });

  it("keeps face-down cards on the card back instead of revealing a name tile", () => {
    // Face-down cards call `useCardImage("")`, which resolves to a null src with
    // no in-flight lookup — the same shape as an artless token. Only the
    // `!faceDown` guards keep them on the card-back path, so this pins the one
    // case where `src === null` must NOT produce a name tile: a regression here
    // would leak hidden card names to opponents.
    mockUseCardImage.mockReturnValue({
      src: null,
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });

    render(<CardImage cardName="Grizzly Bears" faceDown />);

    const img = document.querySelector("img");
    expect(img).not.toBeNull();
    expect(img).toHaveAttribute("src", "card-back.png");
    // The card back has no size variants, so it must never carry a ladder that
    // could resolve to a nonexistent asset.
    expect(img!.getAttribute("srcset")).toBeNull();
    expect(screen.queryByRole("img", { name: "Grizzly Bears" })).toBeNull();
    expect(screen.queryByText("Grizzly Bears")).toBeNull();
  });

  it("serves a Scryfall card image at both widths, lazily", () => {
    // `srcSet`, `sizes` and `loading` must arrive together: `sizes="auto"` is
    // valid only with `loading="lazy"`, and without it the browser silently
    // falls back to selecting the 488px asset for every card.
    mockUseCardImage.mockReturnValue({
      src: "https://cards.scryfall.io/normal/front/w/r/war-room.jpg?1783905318",
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });

    render(<CardImage cardName="War Room" />);

    const img = document.querySelector("img");
    expect(img!.getAttribute("srcset")).toBe(
      "https://cards.scryfall.io/small/front/w/r/war-room.jpg?1783905318 146w, "
      + "https://cards.scryfall.io/normal/front/w/r/war-room.jpg?1783905318 488w",
    );
    expect(img!.getAttribute("sizes")).toBe("auto, 200px");
    expect(img!.getAttribute("loading")).toBe("lazy");
  });

  it("re-tries the image when the art source changes after a load failure", () => {
    // A single component instance survives a permanent turning face up or a DFC
    // transforming. The failed source must be delegated to the hook without
    // preventing a later generation from rendering its new active source.
    const advanceFailedSource = vi.fn();
    mockUseCardImage.mockReturnValue({
      src: "https://example.invalid/front.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
      advanceFailedSource,
    });

    const { rerender } = render(<CardImage cardName="Delver of Secrets" />);
    fireEvent.error(document.querySelector("img")!);
    expect(advanceFailedSource).toHaveBeenCalledWith("https://example.invalid/front.png");

    // The transformed face resolves to a different, loadable src.
    mockUseCardImage.mockReturnValue({
      src: "https://example.invalid/back.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    rerender(<CardImage cardName="Insectile Aberration" />);

    const img = document.querySelector("img");
    expect(img).not.toBeNull();
    expect(img!.getAttribute("src")).toBe("https://example.invalid/back.png");
  });
});

describe("pattern sleeves", () => {
  const sleeve: BackPresentation = { seat: 1, sleeve: { type: "Pattern", pattern: "Panel", color: "#171e2a" } };

  it("uses the same sleeve for distinct backs and suppresses the opponent asset", () => {
    const prefs = usePreferencesStore.getState();
    prefs.setShowOpponentsSleeves(true);
    mockUseCardImage.mockReturnValue({ src: null, isLoading: false, isRotated: false, isFlip: false });
    try {
      const { rerender } = render(
        <>
          <CardImage cardName="Grizzly Bears" faceDown sleeve={sleeve} />
          <CardImage cardName="Walking Corpse" faceDown sleeve={sleeve} />
        </>,
      );
      expect(screen.getAllByRole("img").map((img) => img.getAttribute("src")))
        .toEqual([sleeveAsset("Panel", "#171e2a"), sleeveAsset("Panel", "#171e2a")]);
      expect(mockUseCardImage.mock.calls.map(([name]) => name)).toEqual(["", ""]);

      act(() => prefs.setShowOpponentsSleeves(false));
      rerender(<CardImage cardName="Grizzly Bears" faceDown sleeve={sleeve} />);
      expect(screen.getByRole("img")).toHaveAttribute("src", "card-back.png");
      rerender(<CardImage cardName="Grizzly Bears" faceDown sleeve={{ ...sleeve, seat: 0 }} />);
      expect(screen.getByRole("img")).toHaveAttribute("src", sleeveAsset("Panel", "#171e2a"));
    } finally {
      act(() => prefs.setShowOpponentsSleeves(true));
    }
  });
});

describe("CardImage face-down marker (#7532)", () => {
  it("renders the marker token art for a face-down permanent", () => {
    mockUseCardImage.mockReturnValue({
      src: "https://cards.scryfall.io/normal/front/m/a/manifest.jpg",
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });

    render(<CardImage cardName="Hidden" faceDown faceDownCause="Manifest" />);

    const img = screen.getByRole("img");
    expect(img).toHaveAttribute(
      "src",
      "https://cards.scryfall.io/normal/front/m/a/manifest.jpg",
    );
  });

  it("falls back to the sleeve when the marker image fails to load", () => {
    const sleeve: BackPresentation = { seat: 0, sleeve: { type: "Pattern", pattern: "Panel", color: "#213626" } };
    const advanceFailedSource = vi.fn();
    mockUseCardImage.mockReturnValue({
      src: "https://cards.scryfall.io/normal/front/m/a/manifest.jpg",
      isLoading: false,
      isRotated: false,
      isFlip: false,
      advanceFailedSource,
    });

    const { rerender } = render(
      <CardImage cardName="Grizzly Bears" faceDown faceDownCause="Manifest" sleeve={sleeve} />,
    );
    const img = screen.getByRole("img");
    // A resolved marker URL can still 404 (CDN gap, stale printing). A face-down
    // permanent must never show a broken image, and must not fall through to the
    // artless text tile either — the card back is its only fallback.
    fireEvent.error(img);
    expect(advanceFailedSource).toHaveBeenCalledWith(
      "https://cards.scryfall.io/normal/front/m/a/manifest.jpg",
    );
    mockUseCardImage.mockReturnValue({
      src: null,
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    rerender(<CardImage cardName="Grizzly Bears" faceDown faceDownCause="Manifest" sleeve={sleeve} />);

    expect(screen.getByRole("img")).toHaveAttribute("src", sleeveAsset("Panel", "#213626"));
  });

  it("keeps the card back when no marker applies", () => {
    mockUseCardImage.mockReturnValue({
      src: null,
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });

    // `TurnedFaceDown` (Ixidron) has no printed marker token.
    render(<CardImage cardName="Hidden" faceDown faceDownCause="TurnedFaceDown" />);

    expect(screen.getByRole("img")).toHaveAttribute("src", "card-back.png");
  });
});

it("qualifies the selected exact rung, clears at the same URL for nonfoil, and retires ordinary art", () => {
  const printingId = "39704000-65d3-4d39-849e-a3b617376bbc";
  const oracleId = "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c";
  const src = `https://cards.scryfall.io/normal/front/3/9/${printingId}.jpg?1783915632`;
  const small = src.replace("/normal/", "/small/");
  const standard: CardPrinting = { set_code: "cmm", collector_number: "286", resolved_finish: { foil: "standard" } };
  const image = { src, isLoading: false, isRotated: false, isFlip: false };
  const setPrinting = (printing: CardPrinting) => mockUseCardImage.mockReturnValue({
    ...image,
    ownerFace: { printing, oracleId, printingId, faceIndex: 0, generation: "witness", source: { kind: "remote", src } },
  });
  const card = (ownerPrinting: CardPrinting) => <CardImage cardName="Eternal Witness" oracleId={oracleId} ownerPrinting={ownerPrinting} />;
  setPrinting(standard);
  const { container, rerender } = render(card(standard));
  const foil = () => container.querySelector("[data-card-foil]")?.getAttribute("data-card-foil");
  const node = screen.getByRole("img", { name: "Eternal Witness" });
  expect(node).toHaveAttribute("src", src);
  expect(node).toHaveAttribute("srcset", `${small} 146w, ${src} 488w`);
  expect(foil()).toBeUndefined();
  Object.defineProperties(node, {
    decode: { value: undefined },
      currentSrc: { value: small },
    complete: { value: true },
    naturalWidth: { value: 146 },
    naturalHeight: { value: 204 },
  });
  fireEvent.load(node);
  expect(foil()).toBe("standard");

  const nonfoil = { ...standard, resolved_finish: "nonfoil" } as const;
  setPrinting(nonfoil);
  rerender(card(nonfoil));
  expect(screen.getByRole("img", { name: "Eternal Witness" })).toBe(node);
  expect(foil()).toBeUndefined();
  setPrinting(standard);
  rerender(card(standard));
  expect(foil()).toBe("standard");

  const etched = { ...standard, resolved_finish: "etched" } as const;
  setPrinting(etched);
  rerender(card(etched));
  expect(screen.getByRole("img", { name: "Eternal Witness" })).toBe(node);
  expect(foil()).toBe("etched");

  mockUseCardImage.mockReturnValue(image);
  rerender(card(standard));
  expect(screen.getByRole("img", { name: "Eternal Witness" })).not.toBe(node);
  fireEvent.load(node);
  fireEvent.error(node);
  expect(foil()).toBeUndefined();
});

it("uses per-seat private images while respecting the opponent sleeve preference", () => {
  const gallery = { type: "Pattern", pattern: "Panel", color: "#171e2a" } as const;
  const oldGameId = useGameStore.getState().gameId;
  const oldShowOpponents = usePreferencesStore.getState().showOpponentsSleeves;
  useGameStore.setState({ gameId: "custom-test" });
  useGameSleeveImage.setState({ gameId: "custom-test", urls: { 0: "blob:local-sleeve", 1: "blob:ai-sleeve" } });
  usePreferencesStore.setState({ showOpponentsSleeves: true });
  try {
    render(<>
      <CardImage cardName="Grizzly Bears" faceDown sleeve={{ seat: 0, sleeve: gallery }} />
      <CardImage cardName="Walking Corpse" faceDown sleeve={{ seat: 0, sleeve: gallery }} />
      <CardImage cardName="Llanowar Elves" faceDown sleeve={{ seat: 1, sleeve: gallery }} />
      <CardImage cardName="Forest" faceDown />
    </>);
    expect(screen.getAllByRole("img").map((img) => img.getAttribute("src")))
      .toEqual(["blob:local-sleeve", "blob:local-sleeve", "blob:ai-sleeve", "card-back.png"]);
    act(() => usePreferencesStore.setState({ showOpponentsSleeves: false }));
    expect(screen.getAllByRole("img")[0]).toHaveAttribute("src", "blob:local-sleeve");
    expect(screen.getAllByRole("img")[2]).toHaveAttribute("src", "card-back.png");
    act(() => useGameSleeveImage.setState({ urls: {} }));
    expect(screen.getAllByRole("img")[0]).toHaveAttribute("src", sleeveAsset("Panel", "#171e2a"));
  } finally {
    act(() => {
      useGameStore.setState({ gameId: oldGameId });
      useGameSleeveImage.setState({ gameId: null, urls: {} });
      usePreferencesStore.setState({ showOpponentsSleeves: oldShowOpponents });
    });
  }
});

describe("CardImage on a board tile", () => {
  const loading = { src: null, isLoading: true, isRotated: false, isFlip: false };
  const ready = (src: string) => ({ src, isLoading: false, isRotated: false, isFlip: false });
  const face = (key: string) => ({ occurrence: "900:1", face: key, session: 1 });
  const decode = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, "decode");

  afterEach(() => {
    if (decode) Object.defineProperty(HTMLImageElement.prototype, "decode", decode);
    else Reflect.deleteProperty(HTMLImageElement.prototype, "decode");
  });

  it("marks a decoded face, and hides a later one over the name tile until it has decoded", async () => {
    Object.defineProperty(HTMLImageElement.prototype, "decode", { configurable: true, value: () => Promise.resolve() });
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    mockUseCardImage.mockReturnValue(ready("front.png"));
    const { container, rerender } = render(<CardImage battlefieldTile cardName="Front" tileFace={face("front")} />);
    const marked = () => container.querySelector("[data-painted-face]")?.getAttribute("data-painted-face") ?? null;
    expect(marked()).toBeNull();
    await act(async () => { fireEvent.load(screen.getByRole("img", { name: "Front" })); });
    expect(marked()).toBe("front");

    mockUseCardImage.mockReturnValue(loading);
    rerender(<CardImage battlefieldTile cardName="Back" tileFace={face("back")} />);
    expect(marked()).toBeNull();

    mockUseCardImage.mockReturnValue(ready("back.png"));
    rerender(<CardImage battlefieldTile cardName="Back" tileFace={face("back")} />);
    expect(container.querySelector('img[src="back.png"]')).toHaveStyle({ opacity: "0" });
    expect(screen.getByTestId("card-art-fallback")).toHaveTextContent("Back");
    await act(async () => { fireEvent.load(container.querySelector('img[src="back.png"]')!); });
    expect(container.querySelector<HTMLElement>('img[src="back.png"]')!.style.opacity).toBe("");
    expect(marked()).toBe("back");
  });

  it("never hides a new picture of the same face", async () => {
    Object.defineProperty(HTMLImageElement.prototype, "decode", { configurable: true, value: () => Promise.resolve() });
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    const tileFace = { occurrence: "901:1", face: "same", session: 1 };
    mockUseCardImage.mockReturnValue(ready("a.png"));
    const { container, rerender } = render(<CardImage cardName="Front" tileFace={tileFace} />);
    await act(async () => { fireEvent.load(container.querySelector('img[src="a.png"]')!); });
    mockUseCardImage.mockReturnValue(ready("b.png"));
    rerender(<CardImage cardName="Front" tileFace={tileFace} />);

    expect(container.querySelector<HTMLElement>('img[src="b.png"]')!.style.opacity).toBe("");
  });

  const decodes = (result: () => Promise<void>) => {
    Object.defineProperty(HTMLImageElement.prototype, "decode", { configurable: true, value: result });
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  };
  const marker = (container: HTMLElement) =>
    container.querySelector("[data-painted-face]")?.getAttribute("data-painted-face") ?? null;
  const load = (container: HTMLElement) =>
    act(async () => { fireEvent.load(container.querySelector("img")!); });
  const tileFace = (occurrence: string, key: string) => ({ occurrence, face: key, session: 1 });

  it("marks a new face at once when it shares the decoded picture's URL", async () => {
    decodes(() => Promise.resolve());
    mockUseCardImage.mockReturnValue(ready("flip.png"));
    const { container, rerender } = render(<CardImage cardName="Flip" tileFace={tileFace("902:1", "upright")} />);
    await load(container);
    rerender(<CardImage cardName="Flip" tileFace={tileFace("902:1", "flipped")} />);

    expect(marker(container)).toBe("flipped");
  });

  it("marks a new face whose lookup passes through no URL back to the same one", async () => {
    decodes(() => Promise.resolve());
    mockUseCardImage.mockReturnValue(ready("flip.png"));
    const { container, rerender } = render(<CardImage cardName="Flip" tileFace={tileFace("905:1", "upright")} />);
    await load(container);
    const painted = container.querySelector("img");

    // As the real lookup does: no URL for one render of a changed request.
    mockUseCardImage.mockReturnValueOnce(loading);
    rerender(<CardImage cardName="Flip" tileFace={tileFace("905:1", "flipped")} />);
    // Only a new element loads again.
    if (container.querySelector("img") !== painted) await load(container);

    expect(marker(container)).toBe("flipped");
  });

  it("decodes again when a rejected picture is retried at the same URL", async () => {
    decodes(() => Promise.reject(new Error("broken")));
    mockUseCardImage.mockReturnValue(ready("retry.png"));
    const { container } = render(<CardImage cardName="Retry" tileFace={tileFace("903:1", "retry")} />);
    await load(container);
    const image = container.querySelector<HTMLElement>("img")!;
    expect(image.style.opacity).toBe("0");

    decodes(() => Promise.resolve());
    await load(container);

    expect(image.style.opacity).toBe("");
    expect(marker(container)).toBe("retry");
  });

  it("drops the mark when the offered widths change under one URL", async () => {
    decodes(() => Promise.resolve());
    const offered = (small: string) => ({ ...ready("wide.png"), rungs: { small, normal: "wide.png" } });
    mockUseCardImage.mockReturnValue(offered("one.png"));
    const { container, rerender } = render(<CardImage cardName="Wide" tileFace={tileFace("904:1", "wide")} />);
    await load(container);
    expect(marker(container)).toBe("wide");

    mockUseCardImage.mockReturnValue(offered("two.png"));
    rerender(<CardImage cardName="Wide" tileFace={tileFace("904:1", "wide")} />);

    expect(marker(container)).toBeNull();
  });

  it("does nothing away from a board tile, also when the URL changes", async () => {
    mockUseCardImage.mockReturnValue(ready("front.png"));
    const { container, rerender } = render(<CardImage cardName="Front" />);
    await load(container);
    expect(marker(container)).toBeNull();

    mockUseCardImage.mockReturnValue(ready("back.png"));
    mockUseCardImage.mockClear();
    rerender(<CardImage cardName="Front" />);

    // A state update while rendering would run the card a second time.
    expect(mockUseCardImage).toHaveBeenCalledTimes(1);
  });
});

describe("CardImage as a battlefield tile", () => {
  it("shows the card's name instead of the pulse while art is resolving", () => {
    mockUseCardImage.mockReturnValue({ src: null, isLoading: true, isRotated: false, isFlip: false });

    render(<CardImage battlefieldTile cardName="Grizzly Bears" />);

    expect(screen.getByRole("img", { name: "Grizzly Bears" })).toHaveTextContent("Grizzly Bears");
  });

  it("keeps the name tile under the art; other surfaces have none", () => {
    mockUseCardImage.mockReturnValue({ src: "bears.png", isLoading: false, isRotated: false, isFlip: false });

    const { rerender } = render(<CardImage battlefieldTile cardName="Grizzly Bears" />);

    const tile = screen.getByTestId("card-art-fallback");
    expect(tile.closest("[aria-hidden=true]")).not.toBeNull();
    expect(tile.compareDocumentPosition(screen.getByAltText("Grizzly Bears")) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // jsdom does not paint: only a positioned image draws over the absolutely positioned tile.
    expect(screen.getByAltText("Grizzly Bears")).toHaveClass("relative");

    rerender(<CardImage cardName="Grizzly Bears" />);
    expect(screen.getByAltText("Grizzly Bears")).toBeInTheDocument();
    expect(screen.queryByTestId("card-art-fallback")).toBeNull();
  });

  it("keeps the card back, never the card's name, under a face-down marker", () => {
    mockUseCardImage.mockReturnValue({ src: "marker.png", isLoading: false, isRotated: false, isFlip: false });

    render(<CardImage battlefieldTile cardName="Grizzly Bears" faceDown faceDownCause="Morph" />);

    const back = screen.getByAltText("Card back");
    expect(back.closest("[aria-hidden=true]")).not.toBeNull();
    expect(back.compareDocumentPosition(screen.getByAltText("Morph")) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(screen.queryByText("Grizzly Bears")).toBeNull();
  });
});

describe("CardImage name labels", () => {
  const labels = (container: HTMLElement) => Array.from(container.querySelectorAll("[data-card-label='name']"));
  const shows = (image: { isRotated?: boolean; isFlip?: boolean; src?: string | null }) => mockUseCardImage.mockReturnValue({
    src: "/card.jpg", isLoading: false, isRotated: false, isFlip: false, ...image,
  });

  it("marks one name on an ordinary card, another place on one printed on its side, and both of a flip card", () => {
    const placesOf = (image: Parameters<typeof shows>[0]) => {
      shows(image);
      const { container, unmount } = render(<CardImage cardName="Grizzly Bears" labelsName />);
      const places = labels(container).map(({ className }) => className);
      unmount();
      return places;
    };
    const upright = placesOf({});
    const sideways = placesOf({ isRotated: true });
    const flip = placesOf({ isFlip: true });
    expect([upright.length, sideways.length, flip.length]).toEqual([1, 1, 2]);
    expect(sideways[0]).not.toBe(upright[0]);
    expect(flip[0]).toBe(upright[0]);
  });

  it("leaves the text tile to its own heading, and marks nothing on a face-down card or where nobody asks", () => {
    shows({ src: null });
    const tile = render(<CardImage cardName="Grizzly Bears" labelsName />);
    expect(labels(tile.container).map(({ textContent }) => textContent)).toEqual(["Grizzly Bears"]);
    shows({});
    expect(labels(render(<CardImage cardName="Grizzly Bears" labelsName faceDown />).container)).toEqual([]);
    expect(labels(render(<CardImage cardName="Grizzly Bears" />).container)).toEqual([]);
  });

  it("marks no name on the tile the art covers", () => {
    shows({});
    const { container } = render(<CardImage battlefieldTile cardName="Grizzly Bears" labelsName />);
    expect(screen.getByTestId("card-art-fallback")).toBeInTheDocument();
    expect(labels(container)).toHaveLength(1);
    expect(screen.getByTestId("card-art-fallback").querySelector("[data-card-label]")).toBeNull();
  });
});

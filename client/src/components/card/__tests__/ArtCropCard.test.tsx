import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameObject } from "../../../adapter/types.ts";
import { useCardImage } from "../../../hooks/useCardImage.ts";
import { tilePictureRequest } from "../../../animation/cardTurn.ts";
import { cardImageLookup } from "../../../services/cardImageLookup.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { ArtCropCard } from "../ArtCropCard.tsx";
import { CardImage } from "../CardImage.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: vi.fn(() => ({ src: "card-back.png", isLoading: false })),
  useCardImage: vi.fn(() => ({ src: null, isLoading: true })),
}));

const localizedNames = vi.hoisted(() => new Map<string, string>());

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useLocalizedCardName: (name: string | null) => localizedNames.get(name ?? "") ?? name,
}));

const mockUseCardImage = vi.mocked(useCardImage);

function transformedPermanent(): GameObject {
  return {
    id: 101,
    card_id: 201,
    owner: 0,
    controller: 0,
    zone: "Battlefield",
    tapped: false,
    face_down: false,
    flipped: false,
    transformed: true,
    damage_marked: 0,
    dealt_deathtouch_damage: false,
    attached_to: null,
    attachments: [],
    counters: {},
    name: "Kuruk, the Mastodon",
    power: 7,
    toughness: 7,
    loyalty: null,
    card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Elephant"] },
    mana_cost: { type: "Cost", shards: [], generic: 0 },
    keywords: [],
    abilities: [],
    trigger_definitions: [],
    replacement_definitions: [],
    static_definitions: [],
    color: ["Green"],
    available_mana_pips: [],
    base_power: 7,
    base_toughness: 7,
    base_keywords: [],
    base_color: ["Green"],
    timestamp: 1,
    entered_battlefield_turn: 1,
    is_commander: false,
    commander_tax: 0,
    unimplemented_mechanics: [],
    back_face: {
      name: "The Legend of Kuruk",
      power: null,
      toughness: null,
      card_types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Saga"] },
      mana_cost: { type: "Cost", shards: [], generic: 4 },
      keywords: [],
      abilities: [],
      color: ["Green"],
    },
  };
}

describe("ArtCropCard", () => {
  beforeEach(() => {
    const permanent = transformedPermanent();
    localizedNames.clear();
    mockUseCardImage.mockClear();
    useGameStore.setState({
      gameState: {
        objects: { [permanent.id]: permanent },
      } as never,
    });
  });

  afterEach(() => {
    cleanup();
  });

  it("uses the front-face lookup key and back face index for transformed permanents", () => {
    render(<ArtCropCard objectId={101} />);

    expect(mockUseCardImage).toHaveBeenCalledWith(
      "The Legend of Kuruk",
      expect.objectContaining({
        size: "art_crop",
        faceIndex: 1,
      }),
    );
  });

  it("renders a name tile for an artless token instead of a blank square (issue #6156)", () => {
    // `art_crop` is the DEFAULT battlefield display, so this is the render path
    // most players actually see. A token with no official paper printing (Kibo,
    // Uktabi Prince's Banana) resolves to a null src with no in-flight lookup;
    // collapsing that into the loading branch is what produced the reported
    // featureless dark square.
    mockUseCardImage.mockReturnValue({
      src: null,
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    const token = {
      ...transformedPermanent(),
      name: "Banana",
      display_source: "Token",
      transformed: false,
      back_face: null,
      power: 2,
      toughness: 3,
      base_power: 2,
      base_toughness: 3,
      counters: { p1p1: 1 },
      card_types: { supertypes: [], core_types: ["Artifact", "Creature"], subtypes: ["Food"] },
    };
    useGameStore.setState({
      gameState: {
        objects: { [token.id]: token },
        // The counter badge is engine-projected, so the frame must carry the projection to have
        // a badge at all — this site renders `counter_display`, never `obj.counters`.
        derived: { counter_display: { [token.id]: { pills: [{ counter: "p1p1", count: 1 }] } } },
      } as never,
    });

    render(<ArtCropCard objectId={101} />);

    // The art slot carries the fallback tile instead of a blank/black box...
    expect(screen.getByRole("img", { name: "Banana" })).toBeInTheDocument();
    // ...and no <img> is emitted, so nothing can paint as a broken square.
    expect(document.querySelector("img")).toBeNull();

    // Critically, the CARD FRAME survives: swapping only the art (rather than
    // returning a bare tile before the frame) is what keeps game state on
    // screen. An artless creature token must still show its P/T and counters —
    // hiding those would trade one information loss for another, and the same
    // path is taken by EVERY permanent when an art fetch is rejected.
    expect(screen.getByText("2")).toBeInTheDocument();
    expect(screen.getByText("3")).toBeInTheDocument();
    expect(screen.getByText("/")).toBeInTheDocument();
    // The +1/+1 counter badge lives in the art area, as a sibling of the very
    // element the fix swaps — so it is the piece most at risk from a future
    // refactor of that slot.
    expect(screen.getByText("1")).toBeInTheDocument();
    // Name appears in both the frame header and the fallback tile's label.
    expect(screen.getAllByText("Banana").length).toBeGreaterThan(0);
  });

  it("localizes the visible battlefield name without changing the art lookup key", () => {
    localizedNames.set("Kuruk, the Mastodon", "クルーク・巨象");
    mockUseCardImage.mockReturnValue({
      src: null,
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });

    render(<ArtCropCard objectId={101} />);

    expect(screen.getAllByText("クルーク・巨象").length).toBeGreaterThan(0);
    expect(screen.queryByText("Kuruk, the Mastodon")).toBeNull();
    expect(mockUseCardImage).toHaveBeenCalledWith(
      "The Legend of Kuruk",
      expect.objectContaining({ faceIndex: 1 }),
    );
  });

  it("falls back to the tile when resolved art fails to load", () => {
    // A URL that resolves but 404s (future-dated set, stale token image ref).
    // Without an onError handler the default renderer would show the browser's
    // broken-image glyph — the same defect issue #6156 reports.
    const advanceFailedSource = vi.fn();
    mockUseCardImage.mockReturnValue({
      src: "https://example.invalid/kuruk.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
      advanceFailedSource,
    });

    render(<ArtCropCard objectId={101} />);

    const img = document.querySelector("img");
    expect(img).not.toBeNull();
    fireEvent.error(img!);
    expect(advanceFailedSource).toHaveBeenCalledWith("https://example.invalid/kuruk.png");

    mockUseCardImage.mockReturnValue({
      src: null,
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    act(() => {
      useGameStore.setState({
        gameState: {
          objects: { 101: { ...transformedPermanent(), timestamp: 2 } },
        } as never,
      });
    });

    expect(screen.getByRole("img", { name: "Kuruk, the Mastodon" })).toBeInTheDocument();
    expect(document.querySelector("img")).toBeNull();
    // Frame survives here too.
    expect(screen.getByText("/")).toBeInTheDocument();
  });

  it("re-tries the art when the source changes after a load failure", () => {
    // Mirrors CardImage's equivalent. A permanent whose front-face source
    // fails must still render the new source supplied after a DFC transform.
    const advanceFailedSource = vi.fn();
    mockUseCardImage.mockReturnValue({
      src: "https://example.invalid/front.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
      advanceFailedSource,
    });

    render(<ArtCropCard objectId={101} />);
    fireEvent.error(document.querySelector("img")!);
    expect(advanceFailedSource).toHaveBeenCalledWith("https://example.invalid/front.png");

    // ArtCropCard is memo()'d on `objectId`, so re-rendering with identical
    // props bails out before the hook is re-read. Push a fresh object identity
    // through the store instead — the same thing a real transform does.
    mockUseCardImage.mockReturnValue({
      src: "https://example.invalid/back.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    act(() => {
      useGameStore.setState({
        gameState: {
          objects: { 101: { ...transformedPermanent(), timestamp: 2 } },
        } as never,
      });
    });

    const img = document.querySelector("img");
    expect(img).not.toBeNull();
    expect(img!.getAttribute("src")).toBe("https://example.invalid/back.png");
  });

  it("shows the frame, power and toughness, and the card's name while art is resolving", () => {
    mockUseCardImage.mockReturnValue({ src: null, isLoading: true, isRotated: false, isFlip: false });

    render(<ArtCropCard objectId={101} />);

    expect(screen.getByText("/")).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Kuruk, the Mastodon" })).toHaveTextContent("Kuruk, the Mastodon");
  });

  it("keeps the name tile under the art until the art paints, hidden from assistive tech", () => {
    mockUseCardImage.mockReturnValue({ src: "art.png", isLoading: false, isRotated: false, isFlip: false });

    render(<ArtCropCard objectId={101} />);

    const tile = screen.getByTestId("card-art-fallback");
    const image = screen.getByAltText("Kuruk, the Mastodon");
    expect(tile.closest("[aria-hidden=true]")).not.toBeNull();
    expect(tile.compareDocumentPosition(image) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(screen.getAllByRole("img", { name: "Kuruk, the Mastodon" })).toEqual([image]);
  });

  it("keeps the card back, never the card's name, under a face-down marker", () => {
    useGameStore.setState({
      gameState: {
        objects: { 101: { ...transformedPermanent(), face_down: true, face_down_cause: "Morph" } },
      } as never,
    });
    mockUseCardImage.mockReturnValue({ src: "marker.png", isLoading: false, isRotated: false, isFlip: false });

    render(<ArtCropCard objectId={101} />);

    const back = screen.getByAltText("Card back");
    expect(back.closest("[aria-hidden=true]")).not.toBeNull();
    expect(back.compareDocumentPosition(screen.getByAltText("Morph")) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(screen.queryByText("Kuruk, the Mastodon")).toBeNull();
  });

  // #11008: a reload of the same card elsewhere re-resolves this tile too. The
  // hook hands back the card's last good image while it does, and the tile
  // keeps showing it instead of flashing the pulse.
  it("keeps showing the card's art while it re-resolves", () => {
    mockUseCardImage.mockReturnValue({
      src: "https://example.invalid/kuruk.png",
      isLoading: true,
      isRotated: false,
      isFlip: false,
    });

    const { container } = render(<ArtCropCard objectId={101} />);

    expect(document.querySelector("img")).toHaveAttribute("src", "https://example.invalid/kuruk.png");
    expect(container.querySelector(".animate-pulse")).toBeNull();
  });

  it("renders the card back for face-down permanents", () => {
    const permanent = {
      ...transformedPermanent(),
      face_down: true,
      name: "Hidden Sorcery",
      transformed: false,
      back_face: null,
      color: [],
      base_color: [],
    };

    useGameStore.setState({
      gameState: {
        objects: { [permanent.id]: permanent },
      } as never,
    });

    render(<ArtCropCard objectId={101} />);

    expect(screen.getByAltText("Card back")).toBeInTheDocument();
    expect(mockUseCardImage).toHaveBeenCalledWith(
      "",
      expect.objectContaining({
        size: "art_crop",
        oracleId: undefined,
        faceName: undefined,
      }),
    );
  });

  it("backs the tile of the viewer's OWN face-down permanent with its marker (#7547)", () => {
    // The engine blanks a face-down permanent's live face (CR 708.2a), so the
    // TILE always shows the cause marker — the controller's peek lives in the
    // hover preview, not here. The stored real face must not raise the DFC
    // badge either: a face-down permanent cannot be a DFC (CR 712.16).
    mockUseCardImage.mockReturnValue({
      src: "morph-marker.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    const permanent = {
      ...transformedPermanent(),
      face_down: true,
      face_down_cause: "Morph" as const,
      display_visible_to_viewer: true,
      name: "",
      transformed: false,
      back_face: { name: "Hooded Hydra", layout_kind: null } as never,
    };

    useGameStore.setState({
      gameState: { objects: { [permanent.id]: permanent } } as never,
    });

    render(<ArtCropCard objectId={101} />);

    expect(screen.getByAltText("Morph")).toHaveAttribute("src", "morph-marker.png");
    expect(screen.queryByText("DFC")).toBeNull();
  });

  it("falls back to the card back when face-down marker art fails to load", () => {
    // ArtCropCard is the default battlefield renderer. Keep its marker failure
    // path covered separately from CardImage: it must advance the hook-owned
    // source chain and never leave a face-down permanent as a broken image.
    const advanceFailedSource = vi.fn();
    mockUseCardImage.mockReturnValue({
      src: "https://cards.scryfall.io/normal/front/m/a/manifest.jpg",
      isLoading: false,
      isRotated: false,
      isFlip: false,
      advanceFailedSource,
    });
    const permanent = {
      ...transformedPermanent(),
      face_down: true,
      face_down_cause: "Manifest" as const,
      transformed: false,
      back_face: null,
      color: [],
      base_color: [],
    };
    useGameStore.setState({
      gameState: { objects: { [permanent.id]: permanent } } as never,
    });

    render(<ArtCropCard objectId={101} />);

    const marker = screen.getByAltText("Manifest");
    expect(marker).toHaveAttribute(
      "src",
      "https://cards.scryfall.io/normal/front/m/a/manifest.jpg",
    );

    fireEvent.error(marker);

    expect(advanceFailedSource).toHaveBeenCalledWith(
      "https://cards.scryfall.io/normal/front/m/a/manifest.jpg",
    );
    mockUseCardImage.mockReturnValue({
      src: null,
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    act(() => {
      useGameStore.setState({
        gameState: {
          objects: { 101: { ...permanent, timestamp: 2 } },
        } as never,
      });
    });

    expect(screen.getByAltText("Card back")).toHaveAttribute("src", "card-back.png");
  });

  it("keeps loyalty and P/T readable for planeswalkers and creature planeswalkers", () => {
    mockUseCardImage.mockReturnValue({
      src: "card.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    const planeswalker = {
      ...transformedPermanent(),
      name: "Jace, Test Walker",
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
      loyalty: 4,
      card_types: { supertypes: [], core_types: ["Planeswalker"], subtypes: [] },
    };
    useGameStore.setState({
      gameState: { objects: { [planeswalker.id]: planeswalker } } as never,
    });

    const { unmount } = render(<ArtCropCard objectId={101} />);
    const loyaltyBadge = screen.getByRole("img", { name: "4" });
    expect(loyaltyBadge).toHaveStyle({ position: "absolute", bottom: "-5px", right: "-5px" });
    expect(screen.queryByText("/")).not.toBeInTheDocument();
    unmount();

    const creaturePlaneswalker = {
      ...planeswalker,
      power: 4,
      toughness: 4,
      base_power: 4,
      base_toughness: 4,
      card_types: { supertypes: [], core_types: ["Creature", "Planeswalker"], subtypes: [] },
    };
    useGameStore.setState({
      gameState: { objects: { [creaturePlaneswalker.id]: creaturePlaneswalker } } as never,
    });

    render(<ArtCropCard objectId={101} />);
    expect(screen.getByRole("img", { name: "4" })).toHaveStyle({ position: "absolute", bottom: "-5px", left: "-5px" });
    expect(screen.getByText("/")).toBeInTheDocument();
  });

  // CR 732.2a / CR 701.34a: art-crop is a SECOND battlefield display mode; the ∞-counter
  // render must live here too or an accepted counter-growth loop silently shows its finite
  // count in this mode (the exact missed-render-site bug this pair guards). Matched pair:
  // marked ⇒ ∞ (not the count); unmarked ⇒ the count (not ∞) — reverting the render flip fails (1).
  function pentadWithCharge(): GameObject {
    return {
      ...transformedPermanent(),
      id: 101,
      name: "Pentad Prism",
      transformed: false,
      back_face: null,
      counters: { charge: 2 },
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
      card_types: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    };
  }

  it("renders ∞ for a counter the engine marks unbounded (CR 732.2a art-crop mode)", () => {
    mockUseCardImage.mockReturnValue({ src: "card.png", isLoading: false, isRotated: false, isFlip: false });
    const permanent = pentadWithCharge();
    useGameStore.setState({
      gameState: {
        objects: { [permanent.id]: permanent },
        derived: {
          counter_display: {
            [permanent.id]: { pills: [{ counter: "charge", count: 2, magnitude: "Unbounded" }] },
          },
        },
      } as never,
    });

    render(<ArtCropCard objectId={101} />);

    expect(screen.getByText("∞")).toBeInTheDocument();
    // display-only: the real finite count is NOT shown when the loop is accepted.
    expect(screen.queryByText("2")).not.toBeInTheDocument();
  });

  // CR 122.1: a ZERO-count unbounded row is a shape the engine really emits — the unbounded pass
  // of `counter_display_views` publishes its live count with no zero filter (only the finite pass
  // runs `positive_counter_entries`). That is the `0 → 1` case, so it must still render as ∞; a
  // `count > 0` filter over the projected rows here would silently delete real ∞ badges.
  it("renders ∞ for a zero-count unbounded counter (CR 122.1 art-crop mode)", () => {
    mockUseCardImage.mockReturnValue({ src: "card.png", isLoading: false, isRotated: false, isFlip: false });
    const permanent = pentadWithCharge();
    useGameStore.setState({
      gameState: {
        objects: { [permanent.id]: permanent },
        derived: {
          counter_display: {
            [permanent.id]: { pills: [{ counter: "charge", count: 0, magnitude: "Unbounded" }] },
          },
        },
      } as never,
    });

    render(<ArtCropCard objectId={101} />);

    expect(screen.getByText("∞")).toBeInTheDocument();
  });

  it("renders the finite count when the counter is NOT marked unbounded (discriminator)", () => {
    mockUseCardImage.mockReturnValue({ src: "card.png", isLoading: false, isRotated: false, isFlip: false });
    const permanent = pentadWithCharge();
    useGameStore.setState({
      gameState: {
        objects: { [permanent.id]: permanent },
        // `magnitude` omitted exactly as the engine omits the serde default.
        derived: {
          counter_display: { [permanent.id]: { pills: [{ counter: "charge", count: 2 }] } },
        },
      } as never,
    });

    render(<ArtCropCard objectId={101} />);

    expect(screen.getByText("2")).toBeInTheDocument();
    expect(screen.queryByText("∞")).not.toBeInTheDocument();
  });

  // LOW-4 (CR 732.2a / CR 701.34a): the ∞ pill and its TOOLTIP must agree. Before the fix the
  // badge showed ∞ while the tooltip interpolated the raw finite count ("… : 2"), contradicting
  // the pill. The tooltip summary must say ∞, not leak the count.
  it("tooltip renders ∞ and hides the finite count when the counter is unbounded", () => {
    mockUseCardImage.mockReturnValue({ src: "card.png", isLoading: false, isRotated: false, isFlip: false });
    const permanent = pentadWithCharge();
    useGameStore.setState({
      gameState: {
        objects: { [permanent.id]: permanent },
        derived: {
          counter_display: {
            [permanent.id]: { pills: [{ counter: "charge", count: 2, magnitude: "Unbounded" }] },
          },
        },
      } as never,
    });

    render(<ArtCropCard objectId={101} />);

    // The tooltip summary line reads "∞ <label> counters", never the finite "2 <label> counters".
    expect(screen.getByText(/∞ \S+ counters/i)).toBeInTheDocument();
    expect(screen.queryByText(/2 \S+ counters/i)).not.toBeInTheDocument();
  });

  it("tooltip shows the finite count when the counter is NOT unbounded (matched pair)", () => {
    mockUseCardImage.mockReturnValue({ src: "card.png", isLoading: false, isRotated: false, isFlip: false });
    const permanent = pentadWithCharge();
    useGameStore.setState({
      gameState: {
        objects: { [permanent.id]: permanent },
        // `magnitude` omitted exactly as the engine omits the serde default.
        derived: {
          counter_display: { [permanent.id]: { pills: [{ counter: "charge", count: 2 }] } },
        },
      } as never,
    });

    render(<ArtCropCard objectId={101} />);

    expect(screen.getByText(/2 \S+ counters/i)).toBeInTheDocument();
    expect(screen.queryByText(/∞ \S+ counters/i)).not.toBeInTheDocument();
  });

  // THE NO-FALLBACK MATCHED PAIR. `counter_display` is the SINGLE authority: an object carrying
  // real counters with no projection entry renders NO badge. This is what catches this render
  // site re-introducing `Object.entries(obj.counters)`, and it is worthless without its positive
  // twin — alone it would also pass on a component that rendered nothing at all.
  it("renders no counter badge for an object with counters but no projection entry", () => {
    mockUseCardImage.mockReturnValue({ src: "card.png", isLoading: false, isRotated: false, isFlip: false });
    const permanent = pentadWithCharge();
    useGameStore.setState({
      gameState: {
        objects: { [permanent.id]: permanent },
        derived: {}, // a frame that arrived without `derived.counter_display`
      } as never,
    });

    render(<ArtCropCard objectId={101} />);

    expect(screen.queryByText("2")).not.toBeInTheDocument();
    expect(screen.queryByText("∞")).not.toBeInTheDocument();
  });

  it("renders the badge for that SAME object once the projection carries it", () => {
    mockUseCardImage.mockReturnValue({ src: "card.png", isLoading: false, isRotated: false, isFlip: false });
    const permanent = pentadWithCharge();
    useGameStore.setState({
      gameState: {
        objects: { [permanent.id]: permanent },
        derived: {
          counter_display: { [permanent.id]: { pills: [{ counter: "charge", count: 2 }] } },
        },
      } as never,
    });

    render(<ArtCropCard objectId={101} />);

    expect(screen.getByText("2")).toBeInTheDocument();
  });
});

it("applies the foil only to the completed owner crop and clears when the back conceals it", () => {
  const oracleId = "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c";
  const printingId = "39704000-65d3-4d39-849e-a3b617376bbc";
  const src = `https://cards.scryfall.io/art_crop/front/3/9/${printingId}.jpg?1783915632`;
  const printing = { set_code: "cmm", collector_number: "286", resolved_finish: { foil: "standard" } } as const;
  const object: GameObject = {
    ...transformedPermanent(), transformed: false, back_face: null, name: "Eternal Witness",
    printed_ref: { oracle_id: oracleId, face_name: "Eternal Witness" }, printing,
  };
  const project = (card: GameObject) => useGameStore.setState({ gameState: { objects: { [card.id]: card } } as never });
  project(object);
  mockUseCardImage.mockImplementation((name, options) => name && options?.ownerPrinting ? {
    src, isLoading: false, isRotated: false, isFlip: false,
    ownerFace: { printing, oracleId, printingId, faceIndex: 0, generation: "crop", source: { kind: "remote", src } },
  } : { src: null, isLoading: false, isRotated: false, isFlip: false });
  try {
    const { container } = render(<ArtCropCard objectId={object.id} />);
    const node = screen.getByAltText("Eternal Witness");
    expect(node).toHaveAttribute("src", src);
    expect(node).not.toHaveAttribute("srcset");
    expect(container.querySelector("[data-card-foil]")).toBeNull();
    Object.defineProperties(node, {
      decode: { value: undefined },
      currentSrc: { value: src }, complete: { value: true },
      naturalWidth: { value: 488 }, naturalHeight: { value: 360 },
    });
    fireEvent.load(node);
    expect(node.nextElementSibling).toHaveAttribute("data-card-foil", "standard");
    act(() => project({ ...object, face_down: true, printing: null, printed_ref: null }));
    expect(node).not.toBeInTheDocument();
    expect(container.querySelector("[data-card-foil]")).toBeNull();
  } finally {
    cleanup();
    mockUseCardImage.mockReset();
  }
});

describe("ArtCropCard on a board tile", () => {
  const loading = { src: null, isLoading: true, isRotated: false, isFlip: false };
  const ready = (src: string) => ({ src, isLoading: false, isRotated: false, isFlip: false });
  /** Each case is a new permanent: a tile remembers the faces it has shown. */
  let incarnation = 0;

  const decode = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, "decode");

  beforeEach(() => {
    Object.defineProperty(HTMLImageElement.prototype, "decode", { configurable: true, value: () => Promise.resolve() });
    incarnation += 1;
    const permanent = { ...transformedPermanent(), incarnation };
    useGameStore.setState({ gameState: { objects: { [permanent.id]: permanent } } as never });
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  });

  afterEach(() => {
    cleanup();
    if (decode) Object.defineProperty(HTMLImageElement.prototype, "decode", decode);
    else Reflect.deleteProperty(HTMLImageElement.prototype, "decode");
    mockUseCardImage.mockReturnValue(loading);
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  });

  /** A picture loading, then decoding. */
  async function arrive(image: Element) {
    await act(async () => { fireEvent.load(image); });
  }

  /** Village Ironsmith // Ironfang, a real double-faced card that transforms both ways. */
  function ironsmith(transformed: boolean): GameObject {
    const base = transformedPermanent();
    return transformed ? {
      ...base,
      name: "Ironfang", transformed: true, power: 3, toughness: 1, base_power: 3, base_toughness: 1,
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Werewolf"] },
      mana_cost: { type: "NoCost" }, keywords: ["FirstStrike"], base_keywords: ["FirstStrike"],
      color: ["Red"], base_color: ["Red"],
      back_face: {
        name: "Village Ironsmith", power: 1, toughness: 1,
        card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Human", "Werewolf"] },
        mana_cost: { type: "Cost", shards: ["Red"], generic: 1 },
        keywords: ["FirstStrike"], abilities: [], color: ["Red"], layout_kind: "Transform",
      },
    } : {
      ...base,
      name: "Village Ironsmith", transformed: false, power: 1, toughness: 1, base_power: 1, base_toughness: 1,
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Human", "Werewolf"] },
      mana_cost: { type: "Cost", shards: ["Red"], generic: 1 },
      keywords: ["FirstStrike"], base_keywords: ["FirstStrike"],
      color: ["Red"], base_color: ["Red"],
      back_face: {
        name: "Ironfang", power: 3, toughness: 1,
        card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Werewolf"] },
        mana_cost: { type: "NoCost" },
        keywords: ["FirstStrike"], abilities: [], color: ["Red"], layout_kind: "Transform",
      },
    };
  }

  /** The tile showed one face; now it is asked for another, whose picture has a source but has not loaded. */
  async function showThenTurn() {
    useGameStore.setState({ gameState: { objects: { 101: { ...ironsmith(true), incarnation } } } as never });
    mockUseCardImage.mockReturnValue(ready("old.png"));
    const view = render(<ArtCropCard objectId={101} keepsFace />);
    await arrive(view.container.querySelector('img[src="old.png"]')!);
    mockUseCardImage.mockReturnValue(ready("new.png"));
    act(() => {
      useGameStore.setState({ gameState: { objects: { 101: { ...ironsmith(false), incarnation } } } as never });
    });
    return { ...view, picture: () => view.container.querySelector<HTMLElement>('img[src="new.png"]')! };
  }

  it("hides another face's picture until it has decoded, also after the tile is rebuilt", async () => {
    const { picture, rerender } = await showThenTurn();
    expect(picture().style.opacity).toBe("0");
    rerender(<ArtCropCard objectId={101} keepsFace key="rebuilt" />);
    expect(picture().style.opacity).toBe("0");
    expect(screen.getByTestId("card-art-fallback")).toHaveTextContent("Village Ironsmith");

    await arrive(picture());
    expect(picture().style.opacity).toBe("");
  });

  it("does not call a picture painted again until it has decoded again", async () => {
    mockUseCardImage.mockReturnValue(ready("old.png"));
    const { container } = render(<ArtCropCard objectId={101} keepsFace />);
    const painted = () => container.querySelector("[data-painted-face]");
    // The card is memoized: an update of its object is what repaints it.
    const show = (src: string) => {
      mockUseCardImage.mockReturnValue(ready(src));
      act(() => {
        useGameStore.setState(({ gameState }) => ({
          gameState: { objects: { 101: { ...gameState!.objects[101] } } } as never,
        }));
      });
    };
    await arrive(container.querySelector('img[src="old.png"]')!);
    expect(painted()).not.toBeNull();

    show("new.png");
    expect(painted()).toBeNull();
    show("old.png");
    expect(painted()).toBeNull();
    await arrive(container.querySelector('img[src="old.png"]')!);
    expect(painted()).not.toBeNull();
  });

  it("never hides a new picture of the same face", async () => {
    mockUseCardImage.mockReturnValue(ready("a.png"));
    const { container, rerender } = render(<ArtCropCard objectId={101} keepsFace />);
    await arrive(container.querySelector('img[src="a.png"]')!);
    mockUseCardImage.mockReturnValue(ready("b.png"));
    rerender(<ArtCropCard objectId={101} keepsFace key="swapped" />);

    expect(container.querySelector<HTMLElement>('img[src="b.png"]')!.style.opacity).toBe("");
  });

  it("forgets the faces of the last game", async () => {
    const { picture, rerender } = await showThenTurn();
    act(() => {
      useGameStore.setState({ gameSessionGeneration: useGameStore.getState().gameSessionGeneration + 1 });
    });
    rerender(<ArtCropCard objectId={101} keepsFace key="next game" />);

    expect(picture().style.opacity).toBe("");
  });

  it("forgets a permanent that left once another tile paints", async () => {
    mockUseCardImage.mockReturnValue(ready("old.png"));
    const before = { ...ironsmith(true), incarnation };
    useGameStore.setState({ gameState: { objects: { 101: before } } as never });
    const token = { ...before, id: 102, name: "Elephant" };
    const show = (...objects: GameObject[]) => useGameStore.setState({
      gameState: { objects: Object.fromEntries(objects.map((object) => [object.id, object])) } as never,
    });
    const first = render(<ArtCropCard objectId={101} keepsFace />);
    await arrive(first.container.querySelector('img[src="old.png"]')!);
    first.unmount();

    show(token);
    const second = render(<ArtCropCard objectId={102} keepsFace />);
    await arrive(second.container.querySelector('img[src="old.png"]')!);
    second.unmount();

    // Only a remembered face would hold this one's picture back.
    show({ ...ironsmith(false), incarnation });
    mockUseCardImage.mockReturnValue(ready("new.png"));
    const { container } = render(<ArtCropCard objectId={101} keepsFace />);
    expect(container.querySelector<HTMLElement>('img[src="new.png"]')!.style.opacity).toBe("");
  });

  it("checks who left once for a board, however many of its tiles paint", async () => {
    mockUseCardImage.mockReturnValue(ready("old.png"));
    const before = useGameStore.getState().gameState!.objects[101];
    const ids = Array.from({ length: 12 }, (_, index) => 102 + index);
    let checks = 0;
    const remembered = { ...before };
    // Tiles read their own card only, so each read of this one after its tile is gone is a check.
    Object.defineProperty(remembered, "zone", { get: () => { checks += 1; return "Battlefield"; } });
    const seat = () => useGameStore.setState({
      gameState: {
        objects: { 101: remembered, ...Object.fromEntries(ids.map((id) => [id, { ...before, id, name: "Elephant" }])) },
      } as never,
    });
    const paintAll = async () => {
      const { container, unmount } = render(<>{ids.map((id) => <ArtCropCard key={id} objectId={id} keepsFace />)}</>);
      for (const image of container.querySelectorAll('img[src="old.png"]')) await arrive(image);
      expect(container.querySelectorAll("[data-painted-face]")).toHaveLength(ids.length);
      unmount();
    };
    seat();
    const first = render(<ArtCropCard objectId={101} keepsFace />);
    await arrive(first.container.querySelector('img[src="old.png"]')!);
    first.unmount();

    checks = 0;
    await paintAll();
    expect(checks).toBe(0);
    // The next update brings another board.
    seat();
    await paintAll();
    expect(checks).toBe(1);
  });

  it("hides no picture at speed zero", async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const { picture } = await showThenTurn();

    expect(picture().style.opacity).toBe("");
  });

  it.each(["art_crop", "full_card"] as const)("is preloaded with the lookup the %s tile makes", (display) => {
    const permanent = { ...transformedPermanent(), incarnation };
    const request = tilePictureRequest(permanent, display);

    mockUseCardImage.mockReturnValue(loading);
    mockUseCardImage.mockClear();
    if (display === "art_crop") {
      render(<ArtCropCard objectId={101} />);
    } else {
      // The props `PermanentCard` hands the full card.
      const { name, faceIndex, oracleId, faceName, ownerPrinting } = cardImageLookup(permanent);
      render(
        <CardImage cardName={name} faceIndex={faceIndex} oracleId={oracleId} faceName={faceName}
          ownerPrinting={ownerPrinting} size="small" isToken={false} tokenImageRef={permanent.token_image_ref} />,
      );
    }
    expect(mockUseCardImage).toHaveBeenLastCalledWith(request.cardName, request.options);
  });
});

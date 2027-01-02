import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { getCardPrintings } from "../../../services/scryfall";
import { PrintingPickerModal } from "../PrintingPickerModal";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";

// `vi.mock` is hoisted above the imports, so the fixture its factory closes over
// has to be hoisted too — a plain `const` would be in the temporal dead zone.
const { CATHAR, EN_ID, DE_ID, cardUrl } = vi.hoisted(() => {
  const CATHAR = "1ed2d8e0-462b-468e-8fd3-1f3c6d99fb8a";
  const EN_ID = "0dbac7ce-a6fa-466e-b6ba-173cf2dec98e";
  const DE_ID = "345a1cf0-e4de-42a9-9c72-ed16826b9067";
  // Real five-segment `cards.scryfall.io` shape: a shorter URL is not
  // localizable at all, so every assertion below would pass vacuously.
  const cardUrl = (id: string) =>
    `https://cards.scryfall.io/normal/front/${id[0]}/${id[1]}/${id}.jpg`;
  return { CATHAR, EN_ID, DE_ID, cardUrl };
});

// Only the printings lookup is stubbed (both the modal's `getCardPrintings` and
// the image hook's definitive `getCardPrintingsIfKnown`). The localization path
// under test — `resolvePrintingImageUrl`, `loadLocaleArt`, `isLocaleArtReady` —
// stays real and shares one module closure, so the art a load makes resident is
// the art a tile reads.
vi.mock("../../../services/scryfall.ts", async (importOriginal) => {
  const actual =
    await importOriginal<typeof import("../../../services/scryfall.ts")>();
  const getCardPrintings = vi.fn().mockResolvedValue([
    {
      id: EN_ID,
      set: "mid",
      set_name: "Innistrad: Midnight Hunt",
      collector_number: "7",
      released_at: "2021-09-24",
      border_color: "black",
      frame_effects: [],
      full_art: false,
      faces: [{ small: cardUrl(EN_ID), normal: cardUrl(EN_ID), art_crop: cardUrl(EN_ID) }],
    },
  ]);
  return {
    ...actual,
    getCardPrintings,
    getCardPrintingsIfKnown: getCardPrintings,
  };
});

describe("PrintingPickerModal localized art", () => {
  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
    usePreferencesStore.getState().setLanguage("en");
  });

  it("swaps tile art when the oracle's locale shard arrives after the modal mounts", async () => {
    usePreferencesStore.getState().setLanguage("de");

    // Hold the oracle's locale shard in flight so the modal is forced through the
    // state this test exists for: mounted, localized language, no shard yet. Only
    // the first request is held; every other request, including the warm's later
    // `shard-1` request, answers 404.
    let settle: ((r: Response) => void) | undefined;
    let held = false;
    vi.stubGlobal(
      "fetch",
      vi.fn(
        (url: string) => {
          if (url !== "/scryfall-images.v2.de.shard-1.json" || held) {
            return Promise.resolve(new Response(null, { status: 404 }));
          }
          held = true;
          return new Promise<Response>((resolve) => {
            settle = resolve;
          });
        },
      ),
    );

    render(
      <PrintingPickerModal cardName="Card" oracleId={CATHAR} onClose={() => {}} />,
    );

    // Pending shard: the tile renders English art rather than blocking on a
    // fetch that may 404. This is also the reach guard for the swap below —
    // without it, a tile that never rendered at all would satisfy the final
    // assertion by never having been English in the first place.
    const img = await screen.findByRole("img");
    expect(img).toHaveAttribute("src", cardUrl(EN_ID));

    settle!(
      new Response(JSON.stringify({ [CATHAR]: {
        [EN_ID]: {
          id: DE_ID,
          faces: [{ small: cardUrl(DE_ID), normal: cardUrl(DE_ID), art_crop: cardUrl(DE_ID) }],
        },
      } }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      }),
    );

    // The picker resolves tile URLs during render, so the shard's arrival is
    // only visible through the per-oracle art event the hook's background load
    // dispatches; without it this assertion fails on stale English art.
    await waitFor(() => {
      expect(screen.getByRole("img")).toHaveAttribute("src", cardUrl(DE_ID));
    });
  });
});

const SHELOB = "Shelob, Child of Ungoliant";
const SHELOB_ORACLE = "8372115d-c963-4a41-8759-72f7f6a8935a";
const SHELOB_SURGE = {
  id: "8d2138bd-da85-46af-8f22-fe8b737f6080", set: "ltr", set_name: "The Lord of the Rings: Tales of Middle-earth",
  collector_number: "785", finishes: ["foil"], promo_types: ["surgefoil"], games: ["paper", "mtgo"],
  released_at: "2023-11-03", border_color: "black", frame_effects: [], full_art: false, faces: [],
};
const SHELOB_DUAL = {
  id: "43d427a8-a237-4053-b90d-0f1dd249e9c1", set: "ltr", set_name: "The Lord of the Rings: Tales of Middle-earth",
  collector_number: "374", finishes: ["nonfoil", "foil"], promo_types: ["universesbeyond", "boosterfun"],
  games: ["paper", "mtgo"], released_at: "2023-06-23", border_color: "black", frame_effects: [], full_art: false, faces: [],
};

describe("Choose Art finish choices", () => {
  afterEach(() => {
    cleanup();
    usePreferencesStore.getState().clearArtOverride(SHELOB_ORACLE);
  });

  it("sets and clears the card-wide pin in the card-wide picker", async () => {
    vi.mocked(getCardPrintings)
      .mockResolvedValueOnce([SHELOB_DUAL, SHELOB_SURGE])
      .mockResolvedValueOnce([SHELOB_DUAL, SHELOB_SURGE]);
    const onClose = vi.fn();
    const picker = () => <PrintingPickerModal cardName={SHELOB} oracleId={SHELOB_ORACLE} onClose={onClose} />;
    const first = render(picker());
    fireEvent.click(await screen.findByRole("button", { name: /#785/ }));
    expect(usePreferencesStore.getState().artOverrides[SHELOB_ORACLE]).toEqual({
      scryfallId: SHELOB_SURGE.id, setCode: "ltr", collectorNumber: "785",
    });
    first.unmount();

    render(picker());
    fireEvent.click(await screen.findByRole("button", { name: "Use Default" }));
    expect(usePreferencesStore.getState().artOverrides[SHELOB_ORACLE]).toBeUndefined();
    expect(onClose).toHaveBeenCalledTimes(2);
  });

  it("labels Shelob LTR 785 as Surge foil without offering it as a choice", async () => {
    vi.mocked(getCardPrintings).mockResolvedValueOnce([SHELOB_SURGE]);
    render(<PrintingPickerModal cardName={SHELOB} oracleId={SHELOB_ORACLE}
      entry={{ name: SHELOB, count: 1, sourcePrinting: { setCode: "ltr", collectorNumber: "785" } }}
      onApplyPrinting={vi.fn()} onClose={vi.fn()}
    />);
    expect(await screen.findByText("Surge foil")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Surge foil" })).toBeNull();
  });

  it("applies a single-finish Surge print as soon as its art is picked", async () => {
    vi.mocked(getCardPrintings).mockResolvedValueOnce([SHELOB_DUAL, SHELOB_SURGE]);
    const onApplyPrinting = vi.fn();
    const onClose = vi.fn();
    render(<PrintingPickerModal cardName={SHELOB} oracleId={SHELOB_ORACLE}
      entry={{ name: SHELOB, count: 1 }} onApplyPrinting={onApplyPrinting} onClose={onClose}
    />);
    fireEvent.click(await screen.findByRole("button", { name: /#785/ }));
    expect(onApplyPrinting).toHaveBeenCalledWith("foil", { setCode: "ltr", collectorNumber: "785" });
    expect(onClose).toHaveBeenCalled();
    // An edit to one deck copy never sets the card-wide art pin.
    expect(usePreferencesStore.getState().artOverrides[SHELOB_ORACLE]).toBeUndefined();
  });

  it("still asks for a finish when the picked print has more than one", async () => {
    vi.mocked(getCardPrintings).mockResolvedValueOnce([SHELOB_DUAL, SHELOB_SURGE]);
    const onApplyPrinting = vi.fn();
    const onClose = vi.fn();
    render(<PrintingPickerModal cardName={SHELOB} oracleId={SHELOB_ORACLE}
      entry={{ name: SHELOB, count: 1 }} onApplyPrinting={onApplyPrinting} onClose={onClose}
    />);
    fireEvent.click(await screen.findByRole("button", { name: /#374/ }));
    expect(onApplyPrinting).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.click(await screen.findByRole("button", { name: "Foil" }));
    expect(onApplyPrinting).toHaveBeenCalledWith("foil", { setCode: "ltr", collectorNumber: "374" });
  });
});

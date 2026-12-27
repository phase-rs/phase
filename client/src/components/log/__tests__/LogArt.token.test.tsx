import { act, cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useConnectivityStore } from "../../../stores/connectivityStore.ts";
import { englishDescriptors } from "../../../services/visualPacks/browser/descriptors.ts";
import type { VisualRepositoryRequest } from "../../../services/visualPacks/repository.ts";
import { packId } from "../../../services/visualPacks/types.ts";
import { LogEntry } from "../LogEntry.tsx";
import { LogArt } from "../LogArt.tsx";

const token = vi.hoisted(() => ({
  byRef: vi.fn<typeof import("../../../services/scryfall.ts").fetchTokenImageAssetByRef>(async () => null),
  nameSearch: vi.fn(async () => "https://cards.example/blue-spirit.jpg"),
  onCatalogLoaded: vi.fn<typeof import("../../../services/scryfall.ts").onTokenImageCatalogLoaded>(() => () => {}),
  installed: vi.fn<(request: VisualRepositoryRequest) => string | undefined | Promise<undefined>>(() => undefined),
}));

vi.mock("../../../services/scryfall.ts", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../services/scryfall.ts")>();
  return {
    ...actual,
    fetchTokenImageAssetByRef: token.byRef,
    fetchTokenImageUrl: token.nameSearch,
    onTokenImageCatalogLoaded: token.onCatalogLoaded,
    loadScryfallData: vi.fn(async () => null),
    loadLocaleArt: vi.fn(async () => new Map()),
    isLocaleArtReady: vi.fn(() => true),
    resolveOracleIdSync: vi.fn(() => null),
    resolveFaceIndexSync: vi.fn(() => null),
    getCardPrintings: vi.fn(async () => []),
  };
});

vi.mock("../../../services/visualPacks/repository.ts", () => ({
  VisualPackRepository: class {},
  visualPackRepository: {
    currentRevision: () => "0",
    subscribe: () => () => {},
    resolve: async (request: VisualRepositoryRequest) => {
      const installed = await token.installed(request);
      return {
        revision: "0",
        sources: [
          ...(installed ? [{ kind: "installed" as const, src: installed }] : []),
          ...(request.remote ? [{ kind: "remote" as const, src: request.remote.src }] : []),
          { kind: "fallback" as const, src: null },
        ],
      };
    },
  },
}));

describe("log token art", () => {
  beforeEach(() => {
    vi.stubGlobal("IntersectionObserver", undefined);
    token.byRef.mockReset().mockResolvedValue(null);
    token.nameSearch.mockClear();
    token.onCatalogLoaded.mockReset().mockImplementation(() => () => {});
    token.installed.mockReset().mockReturnValue(undefined);
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });
  afterEach(() => {
    cleanup();
    useConnectivityStore.setState({ forcedOffline: false });
    vi.unstubAllGlobals();
  });

  it("leaves a grey tile when the engine's token reference is not in the loaded token data", async () => {
    const { container } = render(
      <LogArt name="Spirit" token={{ scryfall_id: "missing-spirit", preset_id: "spirit" }} />,
    );
    await waitFor(() => expect(token.byRef).toHaveBeenCalled());
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 25));
    });
    expect(token.nameSearch).not.toHaveBeenCalled();
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("[data-log-art]")).not.toBeNull();
  });

  it.each([
    { rowName: "Gingerbrute", faceName: "Gingerbrute Token", otherFace: null },
    { rowName: "Monster Role", faceName: "Monster", otherFace: "Sorcerer" },
  ])("shows the exact catalog crop for $rowName, then hides it for a renamed copy", async ({ rowName, faceName, otherFace }) => {
    vi.resetModules();
    const actual = await vi.importActual<typeof import("../../../services/scryfall.ts")>("../../../services/scryfall.ts");
    token.byRef.mockImplementation(actual.fetchTokenImageAssetByRef);
    token.onCatalogLoaded.mockImplementation(actual.onTokenImageCatalogLoaded);
    const imageRef = {
      scryfall_id: "44444444-4444-4444-8444-444444444444",
      preset_id: "fixture",
      face_name: otherFace ? faceName : undefined,
    };
    const fetchCatalog = vi.fn(async () => Response.json({
      ["scryfall:" + imageRef.scryfall_id]: {
        face_names: otherFace ? [otherFace.toLowerCase(), faceName.toLowerCase()] : [faceName.toLowerCase()],
        faces: otherFace ? [{ art_crop: "/other-crop.jpg" }, { art_crop: "/exact-crop.jpg" }] : [{ art_crop: "/exact-crop.jpg" }],
      },
    }));
    vi.stubGlobal("fetch", fetchCatalog);
    const { container, rerender } = render(<LogArt name={rowName} token={imageRef} />);
    await waitFor(() => expect(container.querySelector("img")).toHaveAttribute("src", "/exact-crop.jpg"));
    expect(fetchCatalog).toHaveBeenCalledTimes(1);

    rerender(<LogArt name={otherFace ? otherFace + " Role" : "Food"} token={imageRef} />);
    await act(async () => {});
    expect(container.querySelector("img")).toBeNull();
    expect(token.nameSearch).not.toHaveBeenCalled();
  });

  it("fills an already mounted row when a later lookup loads the token catalog", async () => {
    vi.resetModules();
    const actual = await vi.importActual<typeof import("../../../services/scryfall.ts")>("../../../services/scryfall.ts");
    token.byRef.mockImplementation(actual.fetchTokenImageAssetByRef);
    token.onCatalogLoaded.mockImplementation(actual.onTokenImageCatalogLoaded);
    const ref = { scryfall_id: "test-spirit", preset_id: "spirit" };
    const fetchCatalog = vi.fn()
      .mockResolvedValueOnce(new Response(null, { status: 503 }))
      .mockResolvedValueOnce(Response.json({
        "scryfall:test-spirit": { face_names: ["spirit"], faces: [{ art_crop: "/spirit.jpg" }] },
      }));
    vi.stubGlobal("fetch", fetchCatalog);

    const { container } = render(<LogArt name="Spirit" token={ref} />);
    await act(async () => {});
    expect(container.querySelector("img")).toBeNull();
    expect(fetchCatalog).toHaveBeenCalledTimes(1);

    await act(async () => {
      await actual.fetchTokenImageAssetByRef(ref, "art_crop", "Spirit");
    });
    await waitFor(() => expect(container.querySelector("img")).toHaveAttribute("src", "/spirit.jpg"));
    expect(fetchCatalog).toHaveBeenCalledTimes(2);
  });

  it("shows the picture only while it is of the name the row prints", async () => {
    token.byRef.mockImplementation(async (_ref, _size, name) =>
      name === "Goblin" ? { src: "https://cards.example/goblin.jpg", faceIndex: 0 } : null);
    const ref = { scryfall_id: "goblin", preset_id: "goblin" };
    const { container, rerender } = render(<LogArt name="Goblin" token={ref} />);
    await waitFor(() => expect(container.querySelector("img")).not.toBeNull());

    rerender(<LogArt name="Legitimate Businessperson" token={ref} />);
    await act(async () => {});
    expect(container.querySelector("img")).toBeNull();
    expect(token.nameSearch).not.toHaveBeenCalled();
  });

  const backRef = { scryfall_id: "44444444-4444-4444-8444-444444444444", preset_id: "goblin", face_name: "Goblin" };

  it("loads the catalog-verified installed crop without waiting for a full-card lookup", async () => {
    useConnectivityStore.setState({ forcedOffline: true });
    token.byRef.mockResolvedValue({ src: "/remote-back.jpg", faceIndex: 1 });
    const assets = englishDescriptors(packId("printing:test"), {
      id: backRef.scryfall_id,
      oracleId: "22222222-2222-4222-8222-222222222222",
      set: "tst",
      collector: "1",
      name: "Soldier // Goblin",
      faces: [
        { name: "Soldier", images: { art_crop: "/remote-front.jpg" } },
        { name: "Goblin", images: { art_crop: "/remote-back.jpg" } },
      ],
    });
    let finishFullCardLookup!: () => void;
    const fullCardLookup = new Promise<undefined>((resolve) => {
      finishFullCardLookup = () => resolve(undefined);
    });
    token.installed.mockImplementation(({ groups, rung }) => {
      if (rung === "normal") return fullCardLookup;
      return assets.find((asset) =>
        groups.some(({ requested }) => requested.some((key) => asset.candidateKeys.includes(key)))
      )?.sourceUrl.replace("remote-", "installed-");
    });

    const { container } = render(<LogArt name="Goblin" token={backRef} />);
    try {
      // Resolving the verified crop needs no preliminary full-card lookup.
      await waitFor(() => expect(container.querySelector("img")).toHaveAttribute("src", "/installed-back.jpg"));
    } finally {
      await act(async () => finishFullCardLookup());
    }
  });

  it("keeps a plain tile offline until the catalog can verify the face", async () => {
    useConnectivityStore.setState({ forcedOffline: true });
    token.byRef.mockImplementation(async (_ref, _size, _name, options) =>
      options?.cacheOnly ? null : { src: "/online-back.jpg", faceIndex: 1 });

    const { container } = render(<LogArt name="Goblin" token={backRef} />);
    await act(async () => {});
    expect(container.querySelector("[data-log-art]")).not.toBeNull();
    expect(container.querySelector("img")).toBeNull();

    act(() => useConnectivityStore.setState({ forcedOffline: false }));
    await waitFor(() => expect(container.querySelector("img")).toHaveAttribute("src", "/online-back.jpg"));
  });

  it.each([1, 0])("checks remote token face %i against the verified back index", async (faceIndex) => {
    token.byRef.mockResolvedValueOnce({ src: "/verified-back.jpg", faceIndex: 1 });
    token.byRef.mockResolvedValueOnce({ src: "/remote-crop.jpg", faceIndex });
    const { container } = render(<LogArt name="Goblin" token={backRef} />);
    await waitFor(() => expect(token.byRef).toHaveBeenCalledTimes(2));
    if (faceIndex === 1) {
      await waitFor(() => expect(container.querySelector("img")).toHaveAttribute("src", "/remote-crop.jpg"));
    } else {
      await act(async () => {});
      expect(container.querySelector("img")).toBeNull();
    }
  });

  it("shows a text row and makes no new lookup after a verified image fails", async () => {
    token.byRef.mockResolvedValue({ src: "/failed-back.jpg", faceIndex: 1 });
    const { container } = render(<LogEntry entry={{
      seq: 1, turn: 1, phase: "PreCombatMain", category: "Stack",
      presentation: { importance: "Essential", tone: "Neutral", boundary: "None", visibility: "Public" },
      segments: [{ type: "CardName", value: { object_id: 1, name: "Goblin" } }],
      token_image_ref: backRef,
    }} />);
    await waitFor(() => expect(container.querySelector("img")).toHaveAttribute("src", "/failed-back.jpg"));
    const lookups = token.byRef.mock.calls.length;

    fireEvent.error(container.querySelector("img")!);

    await waitFor(() => expect(container.querySelector("img")).toBeNull());
    expect(container.querySelector("[role=listitem]")).toHaveTextContent("Goblin");
    expect(container.querySelector("[data-log-art]")).toBeNull();
    expect(token.byRef).toHaveBeenCalledTimes(lookups);
    expect(token.nameSearch).not.toHaveBeenCalled();
  });
});

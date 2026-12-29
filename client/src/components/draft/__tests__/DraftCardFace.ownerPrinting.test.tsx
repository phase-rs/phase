import { useState, type ReactNode } from "react";
import { configure, act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import type { DraftCardInstance, DraftPlayerView } from "../../../adapter/draft-adapter";
import { useCardArtReload } from "../../../hooks/useLegacyCardImage";
import { loadScryfallData, resolveOracleIdSync } from "../../../services/scryfall";
import { printingsFixtureResponse } from "../../../services/__tests__/printingsFixture";
import { encodeCandidateKey } from "../../../services/visualPacks/candidateKeys";
import { visualPackRepository } from "../../../services/visualPacks/repository";
import { assetKey, catalogRoot, packId } from "../../../services/visualPacks/types";
import { useConnectivityStore } from "../../../stores/connectivityStore";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import type { CardHoverInfo } from "../../card/CardPreview";
import { HoverCardPreview } from "../../card/HoverCardPreview";
import { PreferencesModal } from "../../settings/PreferencesModal";
import { PackDisplay } from "../PackDisplay";
import { PoolPanel } from "../PoolPanel";
import { SealedPackOpening } from "../SealedPackOpening";
import { CardPoolBoard } from "../workspace/CardPoolBoard";
import { createDraftWorkspaceState, NO_DECK_ONLY_IDS } from "../workspace/workspacePlacement";

vi.mock("../../../services/backup", () => ({
  downloadBackup: vi.fn(),
  importBackupFromFile: vi.fn(),
}));

const cryptOracle = "1573f7f9-672c-421a-b1ac-3d0d8aea59ca";
const delverOracle = "edd531b9-f615-4399-8c8c-1c5e18c4acbf";
const agrarianOracle = "003d9c17-5d5c-469f-ad87-d78faf55e025";
const agrarianId = "2fc7946d-37b0-4dc8-9daa-8d2204d8e4d2";
const cryptId = "a23814c0-f9da-49c4-bfff-69786a5d651b";
const delverId = "11bf83bb-c95b-4b4f-9a56-ce7a1816307a";
const cardUrl = (id: string, side = "front") =>
  `https://cards.scryfall.io/normal/${side}/${id[0]}/${id[1]}/${id}.jpg`;
const cryptImage = cardUrl(cryptId);
const delverFront = cardUrl(delverId);
const delverBack = cardUrl(delverId, "back");
const midDelverId = "28059d09-2c7d-4c61-af55-8942107a7c1f";
const midDelverFront = cardUrl(midDelverId);
const midDelverBack = cardUrl(midDelverId, "back");
const delverFallbackBack = "/delver-fallback-back.jpg";
const crypt: DraftCardInstance = {
  instance_id: "dmr-388-ordinary", name: "Tormod's Crypt", set_code: "DMR",
  collector_number: "388", rarity: "uncommon", colors: [], cmc: 0, type_line: "Artifact",
  printing: { set_code: "DMR", collector_number: "388" },
};
const retro: DraftCardInstance = {
  ...crypt, instance_id: "dmr-388-retro",
  printing: { ...crypt.printing!, finish: { foil: "retro" }, resolved_finish: { foil: "retro" } },
};
const delver: DraftCardInstance = {
  instance_id: "isd-51-foil", name: "Delver of Secrets", set_code: "ISD", collector_number: "51",
  rarity: "common", colors: ["U"], cmc: 1, type_line: "Creature — Human Wizard",
  printing: { set_code: "ISD", collector_number: "51", finish: { foil: "standard" }, resolved_finish: { foil: "standard" } },
};
/** A Midnight Hunt pull, whose oldest printing is Innistrad's. */
const midDelver: DraftCardInstance = {
  ...delver, instance_id: "mid-47", set_code: "MID", collector_number: "47",
  printing: { set_code: "MID", collector_number: "47" },
};

const agrarian: DraftCardInstance = {
  instance_id: "eoe-204-ordinary", name: "Seedship Agrarian", set_code: "EOE", collector_number: "204",
  rarity: "uncommon", colors: ["G"], cmc: 4, type_line: "Creature — Insect Scientist",
  printing: { set_code: "EOE", collector_number: "204" },
};

function catalogCard(card: DraftCardInstance, oracleId: string, name: string, manaCost: string, layout: string, urls: string[]) {
  return {
    oracle_id: oracleId, name, face_names: name.toLowerCase().split(" // "), layout,
    mana_cost: manaCost, cmc: card.cmc, type_line: card.type_line, colors: card.colors,
    color_identity: card.colors, keywords: [], faces: urls.map((normal) => ({ normal })),
  };
}

function printing(card: DraftCardInstance, id: string, setName: string, releasedAt: string, urls: string[]) {
  return {
    id, set: card.set_code.toLowerCase(), collector_number: card.collector_number,
    set_name: setName, released_at: releasedAt, games: ["paper", "mtgo"],
    finishes: ["nonfoil", "foil"], border_color: "black", frame_effects: [],
    full_art: false, faces: urls.map((normal) => ({ normal })),
  };
}

function view(cards: DraftCardInstance[], kind: DraftPlayerView["kind"] = "Premier"): DraftPlayerView {
  return {
    status: kind === "Sealed" ? "Deckbuilding" : "Drafting", kind, launch_capability: "None",
    distribution: "PickAndPass", commanders_required: 0, current_pack_number: 1, pick_number: 1,
    pass_direction: "Left", current_pack: cards, required_pick_count: 1, pick_selection_mode: "Direct",
    pool: cards, draft_effects: [], sealed_packs: [cards], seats: [], cards_per_pack: cards.length,
    pack_sizes: [cards.length], pack_set_codes: [cards[0].set_code], pack_pick_steps: [1],
    pick_steps_per_pack: 1, pack_count: 1, min_deck_size: 40, addable_cards: [],
    timer_remaining_ms: null, standings: [], current_round: 0, next_pairing_round: 1,
    tournament_format: "Swiss", pod_policy: "Competitive", pairings: [], match_config: { match_type: "Bo1" },
    pool_groups: {
      color_groups: [], cmc_groups: [], rarity_groups: [],
      type_groups: [{
        kind: "artifact", total: cards.length,
        cards: cards.map((card) => ({ card, count: 1, instance_ids: [card.instance_id] })),
      }],
      type_filter_options: [], color_filter_options: [],
      color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
      workspace_capabilities: { rarity_group_order: ["common", "uncommon"] },
      workspace_row_classification: { creature_instance_ids: [], noncreature_instance_ids: cards.map((card) => card.instance_id) },
    },
  };
}

function renderPack(cards: DraftCardInstance[]) {
  const selectCard = vi.fn();
  render(
    <>
      <PackDisplay
        controller={{
          kind: "pod-single-confirm", view: view(cards), selectedCard: null, interactionLocked: false,
          selectCard, confirmPick: vi.fn(), pickCardWithDraftEffect: vi.fn(), autoPickCard: vi.fn(),
        }}
        presentation={{ packScale: 1, setPackScale: vi.fn() }}
        onCardHover={vi.fn()}
      />
      <PreferencesModal initialTab="visual" onClose={vi.fn()} />
      <ReloadDelver />
    </>,
  );
  return selectCard;
}

function ReloadDelver() {
  const { reload } = useCardArtReload(delverOracle);
  return <button onClick={reload}>Reload Delver art</button>;
}

beforeEach(() => {
  usePreferencesStore.setState({
    ...usePreferencesStore.getInitialState(), showOwnerPrintings: false,
    artChain: [{ type: "set", setCode: "lea", label: "Limited Edition Alpha" }],
  });
  vi.stubGlobal("fetch", vi.fn(async (input: string) => {
    const path = new URL(input, document.baseURI).pathname;
    if (path.endsWith("/scryfall-data.json")) {
      const cryptCard = catalogCard(crypt, cryptOracle, crypt.name, "{0}", "normal", ["/crypt-fallback.jpg"]);
      const delverCard = catalogCard(delver, delverOracle, "Delver of Secrets // Insectile Aberration", "{U}", "transform", [
        "/delver-fallback-front.jpg", delverFallbackBack,
      ]);
      const agrarianCard = catalogCard(agrarian, agrarianOracle, agrarian.name, "{3}{G}", "normal", ["/agrarian-fallback.jpg"]);
      return Response.json({
        [agrarianOracle]: agrarianCard, [agrarian.name.toLowerCase()]: agrarianCard,
        [cryptOracle]: cryptCard, [crypt.name.toLowerCase()]: cryptCard,
        [delverOracle]: delverCard, [delver.name.toLowerCase()]: delverCard,
      });
    }
    const printings = printingsFixtureResponse({
      [cryptOracle]: [printing(crypt, cryptId, "Dominaria Remastered", "2023-01-13", [cryptImage])],
      [delverOracle]: [
        printing(midDelver, midDelverId, "Innistrad: Midnight Hunt", "2021-09-24", [midDelverFront, midDelverBack]),
        printing(delver, delverId, "Innistrad", "2011-09-30", [delverFront, delverBack]),
      ],
    }, input);
    if (printings) return printings;
    if (path.endsWith("/scryfall-printings-singletons.json")) return Response.json({
      [agrarianOracle]: printing(agrarian, agrarianId, "Edge of Eternities", "2025-08-01", [cardUrl(agrarianId)]),
    });
    return new Response(null, { status: 404 });
  }));
  vi.spyOn(HTMLImageElement.prototype, "decode").mockResolvedValue(undefined);
});

afterEach(() => {
  cleanup();
  useConnectivityStore.setState(useConnectivityStore.getInitialState());
  localStorage.removeItem("phase-connectivity-v1");
  usePreferencesStore.setState(usePreferencesStore.getInitialState());
  localStorage.removeItem("phase-preferences");
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

async function paint(image: HTMLElement, url: string, loaded = true) {
  Object.defineProperties(image, {
    currentSrc: { configurable: true, value: url },
    complete: { configurable: true, value: true },
    naturalWidth: { configurable: true, value: loaded ? 488 : 0 },
    naturalHeight: { configurable: true, value: loaded ? 680 : 0 },
  });
  await act(async () => { if (loaded) fireEvent.load(image); else fireEvent.error(image); });
}

function foil(image: HTMLElement) {
  return image.nextElementSibling?.getAttribute("data-card-foil") ?? null;
}

// Images appear only after the pack's real-time exit animation and the catalog and
// printing lookups, which on a busy machine take longer than waitFor's second.
configure({ asyncUtilTimeout: 5_000 });
vi.setConfig({ testTimeout: 15_000 });

async function exactImages(name: string, src: string, count = 1) {
  return waitFor(() => {
    const images = screen.getAllByAltText(name);
    expect(images).toHaveLength(count);
    for (const image of images) expect(image).toHaveAttribute("src", src);
    return images;
  });
}

it("waits for connectivity on a cold mount, then paints the exact Retro copy and honors the viewer switch", async () => {
  expect(resolveOracleIdSync(crypt.name)).toBeNull();
  useConnectivityStore.setState({ browserOnline: true, forcedOffline: true });
  const selectCard = renderPack([retro, crypt]);
  const requestPaths = () => vi.mocked(fetch).mock.calls.map(([input]) =>
    new URL(String(input), document.baseURI).pathname);
  await act(async () => {});
  expect(requestPaths().filter((path) =>
    path === "/scryfall-data.json" || path.startsWith("/scryfall-printings"))).toEqual([]);
  act(() => useConnectivityStore.getState().setForcedOffline(false));
  const [foilImage, ordinaryImage] = await exactImages(crypt.name, cryptImage, 2);
  expect(requestPaths().filter((path) => path === "/scryfall-data.json")).toHaveLength(1);
  await paint(foilImage, cryptImage);
  await paint(ordinaryImage, cryptImage);
  expect(foil(foilImage)).toBe("retro");
  expect(foil(ordinaryImage)).toBeNull();
  fireEvent.click(foilImage);
  expect(selectCard).toHaveBeenCalledWith(retro.instance_id);

  const toggle = screen.getByRole("checkbox", { name: "Show foil effects" });
  fireEvent.click(toggle);
  expect(foil(foilImage)).toBeNull();
  expect(await exactImages(crypt.name, cryptImage, 2)).toEqual([foilImage, ordinaryImage]);
  fireEvent.click(toggle);
  await waitFor(() => expect(foil(foilImage)).toBe("retro"));
  expect(foil(ordinaryImage)).toBeNull();
  expect(usePreferencesStore.getState().showOwnerPrintings).toBe(false);
});

it("keeps exact installed art when the warm name catalog cannot admit the opened printing", async () => {
  await loadScryfallData();
  expect(resolveOracleIdSync(crypt.name)).toBe(cryptOracle);
  // The fixture's catalog has DMR 388. The deck-library entry carries DMR 235.
  useConnectivityStore.setState({ browserOnline: true, forcedOffline: true });
  const opened: DraftCardInstance = {
    ...crypt, instance_id: "dmr-235-foil", collector_number: "235",
    printing: { set_code: "DMR", collector_number: "235", finish: { foil: "standard" }, resolved_finish: { foil: "standard" } },
  };
  const source = encodeCandidateKey("source_printing", [
    "dmr", opened.collector_number, opened.name.toLowerCase(), "full_card", "normal",
  ]);
  const src = cardUrl("752bf493-5839-47e8-95f2-6d8201907428");
  const resolve = visualPackRepository.resolve.bind(visualPackRepository);
  vi.spyOn(visualPackRepository, "resolve").mockImplementation(async (request) => {
    const result = await resolve(request);
    if (!request.groups.some((group) => group.requested.includes(source))) return result;
    return {
      ...result,
      sources: [{
        kind: "installed", src, assetKey: assetKey("asset:v1:canonical_card:dmr235"),
        packId: packId("deck_library"), catalogRoot: catalogRoot("a".repeat(64)),
      }, ...result.sources],
    };
  });
  renderPack([opened]);
  const [image] = await exactImages(opened.name, src);
  await paint(image, src);
  expect(foil(image)).toBeNull();
});

it("resolves an ordinary opened copy from the singleton catalog", async () => {
  renderPack([agrarian]);
  const src = cardUrl(agrarianId);
  const [image] = await exactImages(agrarian.name, src);
  await paint(image, src);
  expect(foil(image)).toBeNull();
});

it.each([0, 1])("keeps both DMR 388 copies exact in Sealed opening and review with foil at index %i", async (foilIndex) => {
  const cards = foilIndex === 0 ? [retro, crypt] : [crypt, retro];
  render(
    <>
      <SealedPackOpening view={view(cards, "Sealed")} onComplete={vi.fn()} />
      <PreferencesModal initialTab="visual" onClose={vi.fn()} />
    </>,
  );
  fireEvent.click(screen.getByRole("button", { name: "Open pack" }));
  const opened = await exactImages(crypt.name, cryptImage, 2);
  await paint(opened[foilIndex], cryptImage);
  expect(foil(opened[foilIndex])).toBe("retro");

  fireEvent.click(screen.getByRole("button", { name: "View your pool" }));
  expect(await screen.findByRole("heading", { name: "Your sealed pool" })).toBeInTheDocument();
  const review = await exactImages(crypt.name, cryptImage, 2);
  for (const image of review) await paint(image, cryptImage);
  const shown = cards.map((card) => card === retro ? "retro" : null);
  expect(review.map(foil)).toEqual(shown);
  const toggle = screen.getByRole("checkbox", { name: "Show foil effects" });
  fireEvent.click(toggle);
  expect(review.map(foil)).toEqual([null, null]);
  expect(await exactImages(crypt.name, cryptImage, 2)).toEqual(review);
  fireEvent.click(toggle);
  await waitFor(() => expect(review.map(foil)).toEqual(shown));
});

it("paints the physical pool copy and preserves the deck-side presentation", async () => {
  const deckCopy = { ...retro, instance_id: "dmr-388-deck" };
  const pool = [retro, deckCopy];
  const workspace = {
    ...createDraftWorkspaceState(),
    placements: {
      [retro.instance_id]: { zone: "sideboard" as const, row: 0, column: 0, order: 0 },
      [deckCopy.instance_id]: { zone: "deck" as const, row: 0, column: 0, order: 0 },
    },
  };
  const { container } = render(
    <>
      {(["sideboard", "deck"] as const).map((zone) => (
        <div key={zone} data-zone={zone}>
          <CardPoolBoard deckOnlyIds={NO_DECK_ONLY_IDS} zone={zone} pool={pool} poolGroups={view(pool).pool_groups}
            workspace={workspace} preferences={{ sort: "cmc", order: "none", columnCount: 3, rows: "one", showHeaders: true }}
            cardPreviewMode="none" cardPreviewHoverDelayMs={0}
            onWorkspaceChange={vi.fn()} onPreferencesChange={vi.fn()}
          />
        </div>
      ))}
    </>,
  );
  const poolImage = await waitFor(() => {
    const image = container.querySelector('[data-zone="sideboard"] img');
    expect(image).toHaveAttribute("src", cryptImage);
    return image as HTMLImageElement;
  });
  await paint(poolImage, cryptImage);
  expect(foil(poolImage)).toBe("retro");
  const deckImage = await waitFor(() => {
    const image = container.querySelector<HTMLImageElement>('[data-zone="deck"] img');
    expect(image).toHaveAttribute("src", "/crypt-fallback.jpg");
    return image!;
  });
  await paint(deckImage, "/crypt-fallback.jpg");
  expect(foil(deckImage)).toBeNull();
});

it("requires a newly verified Delver face after a stale event, failure, and reload", async () => {
  renderPack([delver]);
  const [front] = await exactImages(delver.name, delverFront);
  await paint(front, delverFront);
  expect(foil(front)).toBe("standard");
  fireEvent.click(screen.getByRole("button", { name: "Show other face of Delver of Secrets" }));
  const backName = "Insectile Aberration";
  const [back] = await exactImages(backName, delverBack);
  // A late event from the previous node and a stale selected URL on the
  // current node must both leave the back unattested.
  await paint(front, delverFront);
  await paint(back, delverFront);
  expect(foil(back)).toBeNull();
  await paint(back, delverBack);
  expect(foil(back)).toBe("standard");

  await paint(back, delverBack, false);
  const [fallback] = await exactImages(backName, delverFallbackBack);
  await paint(fallback, delverFallbackBack);
  expect(foil(fallback)).toBeNull();

  fireEvent.click(screen.getByRole("button", { name: "Reload Delver art" }));
  const [recovered] = await exactImages(backName, delverBack);
  expect(foil(recovered)).toBeNull();
  await paint(recovered, delverBack);
  expect(foil(recovered)).toBe("standard");
});

/** The open zooms' pictures, in document order. */
const zoomSrcs = () => [...document.querySelectorAll("[data-card-preview] img")].map((image) => image.getAttribute("src"));

const ART_PREFERENCES = [
  ["the Oldest Printing rule", () => usePreferencesStore.getState().setArtChain([{ type: "oldest" }])],
  ["a chosen printing", () => usePreferencesStore.setState({
    artOverrides: { [delverOracle]: { scryfallId: delverId, setCode: "isd", collectorNumber: "51" } },
  })],
] as const;

it.each(ART_PREFERENCES)("zooms both sides of a Sealed pull in its opened printing despite %s", async (_name, prefer) => {
  prefer();
  usePreferencesStore.setState({ draftCardPreviewMode: "follow" });
  render(
    <>
      <SealedPackOpening view={view([midDelver], "Sealed")} onComplete={vi.fn()} />
      {/* The same card with no opened printing: the preference does pick Innistrad. */}
      <HoverCardPreview card={{ name: midDelver.name }} mode="follow" hoverDelayMs={0} />
    </>,
  );
  await waitFor(() => expect(zoomSrcs()).toEqual([delverFront]));

  fireEvent.click(screen.getByRole("button", { name: "Open pack" }));
  const flip = await screen.findByRole("button", { name: "Show other face of Delver of Secrets" });
  await act(async () => {});
  const tile = flip.closest<HTMLElement>("[data-deck-card-hover]")!;
  const tileSrc = () => tile.querySelector("img")?.getAttribute("src");
  fireEvent.pointerEnter(tile, { pointerType: "mouse" });
  for (const side of [midDelverFront, midDelverBack, midDelverFront]) {
    await waitFor(() => expect(tileSrc()).toBe(side));
    await waitFor(() => expect(zoomSrcs()).toEqual([side, delverFront]));
    fireEvent.click(flip);
  }
});

const DECK_PREFERENCES = { sort: "cmc", order: "none", columnCount: 3, rows: "one", showHeaders: true } as const;
const poolWorkspace = (zone: "sideboard" | "deck") => ({
  ...createDraftWorkspaceState(),
  placements: { [midDelver.instance_id]: { zone, row: 0, column: 0, order: 0 } },
});

/** Every other Limited surface that opens a zoom for a physical card. */
const ZOOM_SURFACES: [string, (onCardHover: (info: CardHoverInfo | null) => void) => ReactNode, string][] = [
  ["a draft pack", (onCardHover) => (
    <PackDisplay
      controller={{
        kind: "pod-single-confirm", view: view([midDelver]), selectedCard: null, interactionLocked: false,
        selectCard: vi.fn(), confirmPick: vi.fn(), pickCardWithDraftEffect: vi.fn(), autoPickCard: vi.fn(),
      }}
      presentation={{ packScale: 1, setPackScale: vi.fn() }}
      onCardHover={onCardHover}
    />
  ), midDelverFront],
  ["the picked cards list", (onCardHover) => {
    const base = view([midDelver]);
    const groups = base.pool_groups.type_groups;
    return (
      <PoolPanel
        view={{ ...base, pool_groups: { ...base.pool_groups, color_groups: groups, cmc_groups: groups } }}
        onCardHover={onCardHover}
      />
    );
  }, midDelverFront],
  ...(["sideboard", "deck"] as const).flatMap((zone): typeof ZOOM_SURFACES => {
    // The Deck keeps the player's own art choice, on its tiles and in its zoom.
    const expected = zone === "sideboard" ? midDelverFront : delverFront;
    return [
      [`the builder's ${zone} list`, (onCardHover) => (
        <PoolPanel
          onCardHover={onCardHover}
          controlledWorkspace={{
            pool: [midDelver], poolGroups: view([midDelver]).pool_groups, workspace: poolWorkspace(zone),
            preferences: { deck: DECK_PREFERENCES, sideboard: DECK_PREFERENCES }, filter: "combined",
            ordering: { sort: "type", order: "none" }, onFilterChange: vi.fn(), onResort: vi.fn(), onWorkspaceChange: vi.fn(),
          }}
        />
      ), expected],
      [`the builder's ${zone} board`, () => (
        <CardPoolBoard deckOnlyIds={NO_DECK_ONLY_IDS} zone={zone} pool={[midDelver]} poolGroups={view([midDelver]).pool_groups}
          workspace={poolWorkspace(zone)} preferences={DECK_PREFERENCES} cardPreviewMode="follow" cardPreviewHoverDelayMs={0}
          onWorkspaceChange={vi.fn()} onPreferencesChange={vi.fn()}
        />
      ), expected],
    ];
  }),
];

function ZoomSurface({ surface }: { surface: (typeof ZOOM_SURFACES)[number][1] }) {
  const [hovered, setHovered] = useState<CardHoverInfo | null>(null);
  return (
    <>
      <div data-testid="surface">{surface(setHovered)}</div>
      <HoverCardPreview card={hovered} mode="follow" hoverDelayMs={0} />
    </>
  );
}

it.each(ZOOM_SURFACES)("zooms the copy that %s shows", async (_name, surface, expected) => {
  usePreferencesStore.getState().setArtChain([{ type: "oldest" }]);
  render(<ZoomSurface surface={surface} />);
  const label = (await screen.findAllByText(midDelver.name)
    .catch(() => screen.findAllByAltText(midDelver.name)))[0];
  fireEvent.mouseEnter(label.closest("button") ?? label.closest("[data-instance-id]") ?? label.parentElement!);
  await waitFor(() => expect(zoomSrcs()).toEqual([expected]));
});

// The alternate-printings indicator on every deck-entry surface is answered
// from the per-oracle printings list (`getCardPrintings`), never from a
// whole-catalog gate. Real cards: Eternal Witness (7 catalog rows, shard 3) and
// Seedship Agrarian (a single printing absent from the catalog, shard 0).
import { act, cleanup, fireEvent, render, renderHook, screen, within } from "@testing-library/react";
import i18n from "i18next";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { deckEntryKey, type DeckEntry } from "../../../services/deckParser";
import { printingsFixtureFetch } from "../../../services/__tests__/printingsFixture";
import {
  SEEDSHIP_ORACLE,
  WITNESS_DATA,
  WITNESS_ORACLE,
  WITNESS_ROWS,
} from "../../../services/__tests__/realPrintingsFixtures";
import type { CommanderTarget } from "../deckGrouping";

vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ canonicalCardNames: async (names: string[]) => names.map(() => null) }),
}));
vi.mock("../../../services/engineRuntime", () => ({
  inferCommander: async () => null,
  sideboardPolicyForFormat: async () => ({ type: "Forbidden" }),
}));
vi.mock("../../../hooks/useCardImage", () => ({
  useCardImage: () => ({ src: null, isLoading: false }),
}));

class ResizeObserverStub {
  observe() {}
  disconnect() {}
  unobserve() {}
}

// Seedship Agrarian (EOE 204): a single printing, absent from the printings catalog.
// jq -c '."seedship agrarian"' client/public/scryfall-data.json
const SEEDSHIP_DATA = {"oracle_id":"003d9c17-5d5c-469f-ad87-d78faf55e025","face_names":["seedship agrarian"],"faces":[{"normal":"https://cards.scryfall.io/normal/front/2/f/2fc7946d-37b0-4dc8-9daa-8d2204d8e4d2.jpg?1783905932","art_crop":"https://cards.scryfall.io/art_crop/front/2/f/2fc7946d-37b0-4dc8-9daa-8d2204d8e4d2.jpg?1783905932"}],"layout":"normal","name":"Seedship Agrarian","mana_cost":"{3}{G}","cmc":4.0,"type_line":"Creature — Insect Scientist","colors":["G"],"color_identity":["G"],"keywords":["Landfall"]};

const WITNESS = "Eternal Witness";
const SEEDSHIP = "Seedship Agrarian";
const FULL = "/scryfall-printings.json";
const DATA = "/scryfall-data.json";
const MAIN: DeckEntry[] = [{ name: WITNESS, count: 1 }, { name: SEEDSHIP, count: 1 }];

const SCRYFALL_DATA_BODY = {
  "eternal witness": WITNESS_DATA,
  [WITNESS_ORACLE]: WITNESS_DATA,
  "seedship agrarian": SEEDSHIP_DATA,
  [SEEDSHIP_ORACLE]: SEEDSHIP_DATA,
};

function stubFetch(options: { failShard3?: boolean; holdData?: Promise<void> } = {}) {
  const helper = printingsFixtureFetch({ [WITNESS_ORACLE]: WITNESS_ROWS }, (url) => url === DATA
    ? Response.json(SCRYFALL_DATA_BODY)
    : new Response(null, { status: 404 }));
  const fetchMock = vi.fn(async (input: string | URL | Request) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    if (url === DATA) await options.holdData;
    return options.failShard3 && url.endsWith("-shard-3.json")
      ? new Response(null, { status: 503 })
      : helper(input);
  });
  vi.stubGlobal("fetch", fetchMock);
  return fetchMock;
}

const calls = (fetchMock: ReturnType<typeof stubFetch>) => fetchMock.mock.calls.map(([input]) => String(input));

/** Waits on the same accessor promises the hooks await, then flushes renders. */
async function settle() {
  const { getCardPrintings } = await import("../../../services/scryfall");
  for (let round = 0; round < 3; round += 1) {
    await act(async () => {
      await getCardPrintings(WITNESS_ORACLE);
      await getCardPrintings(SEEDSHIP_ORACLE);
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
  }
}

async function preloadScryfallData() {
  const { loadScryfallData } = await import("../../../services/scryfall");
  await loadScryfallData();
}

/**
 * The fetches the mounted hooks have issued, snapshotted after the render's
 * effects ran and before `settle()`, whose own accessor calls fetch shards 3
 * and 0 and so would mask a hook that never requested.
 */
async function mountedCalls(fetchMock: ReturnType<typeof stubFetch>) {
  await act(async () => {});
  return calls(fetchMock);
}

async function renderDeckList(fetchMock: ReturnType<typeof stubFetch>) {
  const { DeckList } = await import("../DeckList");
  const entry: DeckEntry = { name: WITNESS, count: 1 };
  const target: CommanderTarget = {
    entry, section: "commander", id: 0, index: 0, editor: 1, revision: 0, expectedKey: deckEntryKey(entry),
  };
  const view = render(
    <DeckList
      deck={{ main: MAIN, sideboard: [] }}
      commanderTargets={[target]}
      onOpenCommanderPicker={vi.fn()}
      onRemoveCommander={vi.fn()}
      onRemoveCard={vi.fn()}
      onIncrementCard={vi.fn()}
      canIncrementCard={() => true}
      onMoveCard={vi.fn()}
      onImport={vi.fn()}
      cardDataCache={new Map()}
      groupMode="type"
      onOpenArtPicker={vi.fn()}
      onChooseArt={vi.fn()}
    />,
  );
  const mounted = await mountedCalls(fetchMock);
  await settle();
  return { view, mounted };
}

async function renderDeckStack(fetchMock: ReturnType<typeof stubFetch>) {
  const { DeckStack } = await import("../DeckStack");
  render(
    <DeckStack
      deck={{ main: MAIN, sideboard: [] }}
      commanders={[]}
      cardDataCache={new Map()}
      onAddCard={vi.fn()}
      canAddCard={() => true}
      onRemoveCard={vi.fn()}
      onMoveCard={vi.fn()}
      onRemoveCommander={vi.fn()}
      groupMode="type"
    />,
  );
  const mounted = await mountedCalls(fetchMock);
  await settle();
  return { mounted };
}

const stackTile = (name: string) => screen.getByTitle(`Remove one ${name}`).parentElement!.parentElement!;
const chooseArtButtons = (name: string) => screen.queryAllByRole("button", { name: `Choose art for ${name}` });

describe("deck-entry alternate-printings indicator", () => {
  beforeEach(async () => {
    vi.resetModules();
    (await import("react-i18next")).setI18n(i18n);
    vi.stubGlobal("ResizeObserver", ResizeObserverStub);
  });
  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
  });

  async function expectListVerdicts(view: Awaited<ReturnType<typeof renderDeckList>>["view"]) {
    // A-1: the main row and the commander row each carry Witness's button.
    expect(chooseArtButtons(WITNESS)).toHaveLength(2);
    expect(chooseArtButtons(SEEDSHIP)).toHaveLength(0);
    // A-2: one of them is inside the commander row.
    const commanderRow = view.container.querySelector<HTMLElement>("[data-commander-row]")!;
    expect(within(commanderRow).queryAllByRole("button", { name: `Choose art for ${WITNESS}` })).toHaveLength(1);
  }

  it("A-1/A-2 shows the list row and commander row indicators from per-oracle shards", async () => {
    const fetchMock = stubFetch();
    await preloadScryfallData();
    const { printingsShardUrl } = await import("../../../services/scryfall");
    const { view, mounted } = await renderDeckList(fetchMock);
    // Reach: the mounted hooks themselves requested both shards, before settle().
    expect(mounted).toEqual(expect.arrayContaining([printingsShardUrl("3"), printingsShardUrl("0")]));
    await expectListVerdicts(view);
    expect(calls(fetchMock)).not.toContain(FULL);
  });

  it("A-3 shows the stack item badge from per-oracle shards", async () => {
    const fetchMock = stubFetch();
    await preloadScryfallData();
    await renderDeckStack(fetchMock);
    expect(within(stackTile(WITNESS)).queryAllByText("✦")).toHaveLength(1);
    expect(within(stackTile(SEEDSHIP)).queryAllByText("✦")).toHaveLength(0);
    expect(calls(fetchMock)).not.toContain(FULL);
  });

  it("A-4 offers Choose Art in the stack context menu only for a card with alternates", async () => {
    const fetchMock = stubFetch();
    await preloadScryfallData();
    await renderDeckStack(fetchMock);
    fireEvent.contextMenu(stackTile(WITNESS), { clientX: 10, clientY: 10 });
    await settle();
    const witnessMenu = screen.getByRole("menu", { name: WITNESS });
    expect(within(witnessMenu).queryAllByRole("menuitem", { name: "Choose Art…" })).toHaveLength(1);
    expect(within(witnessMenu).queryAllByText("No alternate printings")).toHaveLength(0);
    fireEvent.keyDown(window, { key: "Escape" });
    fireEvent.contextMenu(stackTile(SEEDSHIP), { clientX: 10, clientY: 10 });
    await settle();
    const seedshipMenu = screen.getByRole("menu", { name: SEEDSHIP });
    expect(within(seedshipMenu).queryAllByRole("menuitem", { name: "Choose Art…" })).toHaveLength(0);
    expect(within(seedshipMenu).queryAllByText("No alternate printings")).toHaveLength(1);
    expect(calls(fetchMock)).not.toContain(FULL);
  });

  it("A-5 updates an open stack context menu once scryfall-data arrives", async () => {
    let release!: () => void;
    const fetchMock = stubFetch({ holdData: new Promise<void>((resolve) => { release = resolve; }) });
    const { DeckStack } = await import("../DeckStack");
    render(
      <DeckStack
        deck={{ main: MAIN, sideboard: [] }}
        commanders={[]}
        cardDataCache={new Map()}
        onAddCard={vi.fn()}
        canAddCard={() => true}
        onRemoveCard={vi.fn()}
        onMoveCard={vi.fn()}
        onRemoveCommander={vi.fn()}
        groupMode="type"
      />,
    );
    fireEvent.contextMenu(stackTile(WITNESS), { clientX: 10, clientY: 10 });
    await act(async () => {});
    const menu = screen.getByRole("menu", { name: WITNESS });
    // Reach: the menu is open while the data request is still pending.
    expect(calls(fetchMock)).toContain(DATA);
    expect(within(menu).queryAllByRole("menuitem", { name: "Choose Art…" })).toHaveLength(0);
    await act(async () => { release(); });
    await settle();
    expect(within(menu).queryAllByRole("menuitem", { name: "Choose Art…" })).toHaveLength(1);
    expect(within(menu).queryAllByText("No alternate printings")).toHaveLength(0);
  });

  it("A-6 shows the indicator when scryfall-data is not resident at mount", async () => {
    const fetchMock = stubFetch();
    const { view } = await renderDeckList(fetchMock);
    await expectListVerdicts(view);
    expect(calls(fetchMock)).toContain(DATA);
    expect(calls(fetchMock)).not.toContain(FULL);
  });

  it("A-7 answers from a resident catalog without fetching a shard", async () => {
    const fetchMock = stubFetch();
    await preloadScryfallData();
    const { loadPrintingsData } = await import("../../../services/scryfall");
    await loadPrintingsData();
    const before = calls(fetchMock).length;
    const { view } = await renderDeckList(fetchMock);
    await expectListVerdicts(view);
    expect(calls(fetchMock).slice(before).filter((url) => url.includes("-shard-"))).toEqual([]);
  });

  it("A-8 shows no indicator, and no full-catalog fallback, when the shard fails", async () => {
    const fetchMock = stubFetch({ failShard3: true });
    await preloadScryfallData();
    const { printingsShardUrl } = await import("../../../services/scryfall");
    const list = await renderDeckList(fetchMock);
    // Reach: the mounted hooks themselves requested both shards, before settle().
    expect(list.mounted).toEqual(expect.arrayContaining([printingsShardUrl("3"), printingsShardUrl("0")]));
    expect(chooseArtButtons(WITNESS)).toHaveLength(0);
    cleanup();
    const beforeStack = calls(fetchMock).length;
    const stack = await renderDeckStack(fetchMock);
    // The failed shard 3 is not retained, so the stack's own hooks request it again.
    expect(stack.mounted.slice(beforeStack)).toContain(printingsShardUrl("3"));
    expect(within(stackTile(WITNESS)).queryAllByText("✦")).toHaveLength(0);
    expect(calls(fetchMock)).not.toContain(FULL);
  });

  it("A-9 shows the non-button badge on the between-games sideboarding rows", async () => {
    const fetchMock = stubFetch();
    await preloadScryfallData();
    const { printingsShardUrl } = await import("../../../services/scryfall");
    const { MoveList } = await import("../MoveList");
    render(
      <MoveList
        section="main"
        title="Main"
        entries={MAIN}
        onMove={vi.fn()}
        alwaysShow
        density="comfortable"
        emptyHint="Move cards from the sideboard"
      />,
    );
    const mounted = await mountedCalls(fetchMock);
    await settle();
    const row = (name: string) => document.querySelector<HTMLElement>(`[data-card-name="${name.toLowerCase()}"]`)!;
    expect(within(row(WITNESS)).queryAllByText("✦")).toHaveLength(1);
    expect(within(row(SEEDSHIP)).queryAllByText("✦")).toHaveLength(0);
    expect(screen.queryAllByRole("button", { name: /Choose art for/ })).toHaveLength(0);
    // Reach: the mounted hooks themselves requested both shards, before settle().
    expect(mounted).toEqual(expect.arrayContaining([printingsShardUrl("3"), printingsShardUrl("0")]));
    expect(calls(fetchMock)).not.toContain(FULL);
  });
});

describe("useCardOracleId identity", () => {
  beforeEach(async () => {
    vi.resetModules();
    (await import("react-i18next")).setI18n(i18n);
  });
  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
  });

  /** A fetch whose scryfall-data response the test releases. */
  function deferredScryfallData() {
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    vi.stubGlobal("fetch", vi.fn(async (input: string | URL | Request) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      if (url !== DATA) return new Response(null, { status: 404 });
      await gate;
      return Response.json(SCRYFALL_DATA_BODY);
    }));
    return release;
  }

  async function renderIdentity() {
    const { useCardOracleId } = await import("../deckGrouping");
    return renderHook(
      ({ name }: { name: string | null }) => useCardOracleId(name),
      { initialProps: { name: WITNESS as string | null } },
    );
  }

  it("ignores a late scryfall-data answer after the same hook instance's name becomes null", async () => {
    const release = deferredScryfallData();
    const { result, rerender } = await renderIdentity();
    expect(result.current).toBeNull();
    rerender({ name: null });
    await act(async () => {
      release();
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    expect(result.current).toBeNull();
  });

  it("applies the late scryfall-data answer when the name is unchanged (reach guard)", async () => {
    const release = deferredScryfallData();
    const { result } = await renderIdentity();
    expect(result.current).toBeNull();
    await act(async () => {
      release();
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    expect(result.current).toBe(WITNESS_ORACLE);
  });
});

describe("useHasAlternatePrintings settle", () => {
  beforeEach(async () => {
    vi.resetModules();
    (await import("react-i18next")).setI18n(i18n);
  });
  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
  });

  it("re-renders on the retry's settle when the id returns to the one whose first request failed", async () => {
    // Shard 3 (Eternal Witness) fails on its first request only.
    const helper = printingsFixtureFetch({ [WITNESS_ORACLE]: WITNESS_ROWS }, () => new Response(null, { status: 404 }));
    let shard3Requests = 0;
    const fetchMock = vi.fn(async (input: string | URL | Request) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      if (url.endsWith("-shard-3.json") && (shard3Requests += 1) === 1) return new Response(null, { status: 503 });
      return helper(input);
    });
    vi.stubGlobal("fetch", fetchMock);
    const { useHasAlternatePrintings } = await import("../deckGrouping");
    const flush = () => act(async () => { await new Promise((resolve) => setTimeout(resolve, 20)); });
    const { result, rerender } = renderHook(
      ({ id }: { id: string | null }) => useHasAlternatePrintings(id),
      { initialProps: { id: WITNESS_ORACLE as string | null } },
    );
    await flush();
    expect(shard3Requests).toBe(1);
    expect(result.current).toBe(false);
    rerender({ id: null });
    await flush();
    rerender({ id: WITNESS_ORACLE });
    await flush();
    // Reach: the retry requested the shard again, and its list is now resident.
    expect(shard3Requests).toBe(2);
    expect(result.current).toBe(true);
  });
});

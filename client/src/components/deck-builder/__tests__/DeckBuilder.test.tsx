import { deckEntryKey, type ParsedDeck } from "../../../services/deckParser";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useEffect, useState } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

import { DeckBuilder } from "../DeckBuilder";
import type { CardHoverInfo } from "../../card/CardPreview";
import type { GameFormat } from "../../../adapter/types";
import { getSharedAdapter } from "../../../adapter/wasm-adapter";
import { loadPreconDeckMap } from "../../../hooks/useDecks";
import { canonicalizeSavedDeckNames } from "../../../services/deckMigrations";
import * as engineRuntime from "../../../services/engineRuntime";
import { buildLocalSearchCard } from "../../../services/scryfall";
import { resolveCommander } from "../../../services/commanderResolution";
import { LONG_PRESS_DELAY_MS } from "../../../hooks/useLongPress";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import type { PrintingEntry, ScryfallCard } from "../../../services/scryfall";
import { useIsMobile } from "../../../hooks/useIsMobile";
import {
  ACTIVE_DECK_KEY,
  STORAGE_KEY_PREFIX,
  createFolder,
  deleteFolder,
  getDeckMeta,
  listFolders,
  notifySavedDeckRewritten,
  removeDeckMeta,
  removeSavedDeckData,
  setDeckFolder,
  stampDeckMeta,
  toggleDeckStar,
  writeDraftAutosaveDeck,
  writeSavedDeckData,
} from "../../../constants/storage";
import * as deckStorage from "../../../constants/storage";
import { sleeveAsset } from "../../../services/sleeves";
import { printingsFixtureFetch } from "../../../services/__tests__/printingsFixture";
import {
  SEEDSHIP_ORACLE,
  WITNESS_DATA,
  WITNESS_ORACLE,
  WITNESS_ROWS,
} from "../../../services/__tests__/realPrintingsFixtures";
import { useAppNotificationStore } from "../../../stores/appToastStore";
import {
  setSavedDeckTxnGateForTests,
  setSavedDeckTxnLockWaitForTests,
  withSavedDeckLibrary,
} from "../../../services/savedDeckTransaction";
import {
  installFifoWebLocks,
  resetSavedDeckLibraryForTests,
  testSavedDeckTxn,
  uninstallWebLocks,
} from "../../../test/helpers/webLocks";

const cacheCardsMock = vi.fn();
const commanderCardData = new Map<string, ScryfallCard>();
const commanderCatalog = new Map<string, PrintingEntry[]>();
const commanderOracleIds = new Map<string, string>();

vi.mock("../../../services/scryfall", async (original) => {
  const actual = await original<typeof import("../../../services/scryfall")>();
  return {
    ...actual,
    resolveOracleIdSync: (name: string) => commanderOracleIds.get(name) ?? actual.resolveOracleIdSync(name),
    hasAlternatePrintingsSync: (id: string) => (commanderCatalog.get(id)?.length ?? 0) > 1
      || actual.hasAlternatePrintingsSync(id),
    getCardPrintings: (id: string) => commanderCatalog.has(id)
      ? Promise.resolve(commanderCatalog.get(id)!) : actual.getCardPrintings(id),
  };
});

const { navigateMock } = vi.hoisted(() => ({ navigateMock: vi.fn() }));
vi.mock("react-router", () => ({
  useNavigate: () => navigateMock,
}));

// Default to desktop (matches jsdom's 1024px innerWidth); individual tests opt
// into the mobile overlay path where the filter sheet becomes a focus-trapped
// dialog.
vi.mock("../../../hooks/useIsMobile", () => ({
  useIsMobile: vi.fn(() => false),
}));

vi.mock("../../../hooks/useDeckCardData", () => ({
  useDeckCardData: () => ({ cardDataCache: commanderCardData, cacheCards: cacheCardsMock }),
}));

vi.mock("../../../hooks/useDecks", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../hooks/useDecks")>(),
  loadPreconDeckMap: vi.fn(),
}));

vi.mock("../../../services/commanderResolution", () => ({
  resolveCommander: vi.fn(async (deck) => deck),
}));

vi.mock("../CardSearch", () => ({
  CardSearch: ({ onResults }: { onResults: (cards: unknown[], total: number) => void }) => {
    useEffect(() => {
      onResults([], 0);
    }, [onResults]);
    return <div>Card Search</div>;
  },
}));

let useRealDeckStack = false;
let useRealDeckList = false;
const stackCommanders = vi.fn<(entries: string[]) => void>();
const listCommanders = vi.fn<(entries: string[]) => void>();
vi.mock("../DeckStack", async (importOriginal) => {
  const { DeckStack } = await importOriginal<typeof import("../DeckStack")>();
  return {
    DeckStack: (props: React.ComponentProps<typeof DeckStack>) => {
      if (useRealDeckStack) return <DeckStack {...props} />;
      stackCommanders(props.commanders);
      return (
        <div aria-label="Stack surface">
          <div>Deck Stack</div>
          {props.commanders.map((name, index) => typeof name === "string" && <div key={index}>{name}</div>)}
          {props.deck.main.map((entry) => <div key={deckEntryKey(entry)}>{entry.count} {entry.name}</div>)}
        </div>
      );
    },
  };
});

vi.mock("../DeckList", async (importOriginal) => {
  const { DeckList } = await importOriginal<typeof import("../DeckList")>();
  return { DeckList: (props: React.ComponentProps<typeof DeckList>) => {
    if (useRealDeckList) return <DeckList {...props} />;
    const { deck, commanders = [], onRemoveCard } = props;
    listCommanders(commanders);
    return (
      <div aria-label="List surface">
        <div>Deck List</div>
        {commanders.map((name, index) => typeof name === "string" && <div key={index}>{name}</div>)}
        {deck.main.map((entry) => (
          <div key={deckEntryKey(entry)}>
            <span>{entry.count} {entry.name}</span>
            <button type="button" onClick={() => onRemoveCard(entry, "main")}>
              remove-{entry.name}
            </button>
          </div>
        ))}
      </div>
    );
  } };
});

let captureCommanderFinish: ((action: () => void) => void) | undefined;
vi.mock("../DeckCardContextMenu", async (original) => {
  const { DeckCardContextMenu } = await original<typeof import("../DeckCardContextMenu")>();
  return { DeckCardContextMenu: (props: React.ComponentProps<typeof DeckCardContextMenu>) => {
    const { onFinish } = props;
    useEffect(() => {
      if (onFinish) captureCommanderFinish?.(() => onFinish("foil"));
    }, [onFinish]);
    return <DeckCardContextMenu {...props} />;
  } };
});

vi.mock("../ManaCurve", () => ({
  ManaCurve: () => <div>Mana Curve</div>,
}));

vi.mock("../FormatFilter", () => ({
  FormatFilter: () => <div>Format Filter</div>,
}));

vi.mock("../CommanderPanel", () => ({
  CommanderPanel: () => <div>Commander Panel</div>,
}));

describe("DeckBuilder", () => {
  beforeEach(async () => {
    useAppNotificationStore.setState({ notification: null, expiresAt: 0 });
    installFifoWebLocks();
    await resetSavedDeckLibraryForTests();
  });

  afterEach(() => {
    cleanup();
    useRealDeckStack = false;
    useRealDeckList = false;
    captureCommanderFinish = undefined;
    commanderCardData.clear();
    commanderCatalog.clear();
    commanderOracleIds.clear();
    usePreferencesStore.setState({ artChain: [], artOverrides: {} });
    navigateMock.mockReset();
    cacheCardsMock.mockClear();
    vi.mocked(loadPreconDeckMap).mockReset();
    vi.mocked(resolveCommander).mockReset();
    vi.mocked(resolveCommander).mockImplementation(async (deck) => deck);
    vi.mocked(useIsMobile).mockReturnValue(false);
    uninstallWebLocks();
    localStorage.clear();
  });

  it("opens the sleeve popover, restores trigger focus and persists one sleeve change", async () => {
    const user = userEvent.setup();
    const name = "Sleeve Deck";
    const inherited = { pattern: "Orbit", color: "#1b183e" } as const;
    const previousProfile = usePreferencesStore.getState().defaultSleeve;
    usePreferencesStore.setState({ defaultSleeve: inherited });
    localStorage.setItem(STORAGE_KEY_PREFIX + name, JSON.stringify({
      main: [{ name: "Forest", count: 4 }], sideboard: [], format: "Standard",
    }));
    const setDeckSleeve = vi.spyOn(deckStorage, "setDeckSleeve");
    try {
      render(
        <DeckBuilder
          format="Standard"
          initialDeckName={name}
          onFormatChange={vi.fn()}
          searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
          onSearchFiltersChange={vi.fn()}
          onResetSearch={vi.fn()}
        />,
      );
      await waitFor(() => expect(screen.getByRole("textbox", { name: "Deck name" })).toHaveValue(name));
      const trigger = screen.getByRole("button", { name: "Sleeves" });
      expect(trigger.querySelector("img")).toHaveAttribute("src", sleeveAsset(inherited.pattern, inherited.color));
      expect(screen.queryByRole("dialog", { name: "Deck sleeve" })).toBeNull();

      await user.click(trigger);
      const dialog = screen.getByRole("dialog", { name: "Deck sleeve" });
      const close = within(dialog).getByRole("button", { name: /close deck sleeve/i });
      await waitFor(() => expect(close).toHaveFocus());
      await user.tab({ shift: true });
      expect(within(dialog).getByRole("radio", { name: "None" })).toHaveFocus();

      await user.click(within(dialog).getByRole("radio", { name: "Slash" }));
      await waitFor(() => expect(getDeckMeta(name)?.sleeve?.choice).toEqual({
        pattern: "Slash", color: "#171e2a",
      }));
      expect(setDeckSleeve).toHaveBeenCalledExactlyOnceWith(expect.anything(), name, {
        choice: { pattern: "Slash", color: "#171e2a" }, updatedAt: expect.any(Number),
      });
      expect(trigger.querySelector("img")).toHaveAttribute("src", sleeveAsset("Slash", "#171e2a"));

      await user.click(within(dialog).getByRole("button", { name: "Custom color" }));
      const hex = within(dialog).getByRole("textbox", { name: "Hex color" });
      await user.clear(hex);
      await user.type(hex, "abc");
      await user.keyboard("{Escape}");
      expect(setDeckSleeve).toHaveBeenCalledOnce();
      expect(dialog).not.toBeInTheDocument();
      expect(trigger).toHaveFocus();

      await user.click(trigger);
      await user.click(screen.getByRole("button", { name: /close deck sleeve/i }));
      expect(screen.queryByRole("dialog", { name: "Deck sleeve" })).toBeNull();
      expect(trigger).toHaveFocus();

      await user.click(trigger);
      const reopened = screen.getByRole("dialog", { name: "Deck sleeve" });
      await waitFor(() => expect(within(reopened).getByRole("button", { name: /close deck sleeve/i })).toHaveFocus());
      const backdrop = reopened.previousElementSibling!;
      await user.click(backdrop);
      expect(reopened).not.toBeInTheDocument();
      expect(trigger).toHaveFocus();
    } finally {
      setDeckSleeve.mockRestore();
      usePreferencesStore.setState({ defaultSleeve: previousProfile });
    }
  });

  it("passes ordered commander names to List and Stack when loading printed saved entries", async () => {
    const user = userEvent.setup();
    const names = ["Ardenn, Intrepid Archaeologist", "Rograkh, Son of Rohgahh"];
    localStorage.setItem(STORAGE_KEY_PREFIX + "Printed Partners", JSON.stringify({
      format: "Commander",
      main: [{ count: 98, name: "Mountain" }],
      sideboard: [],
      commander: [
        { name: names[0], sourcePrinting: { setCode: "cmr", collectorNumber: "549" }, finishIntent: "etched" },
        { name: names[1], sourcePrinting: { setCode: "cmr", collectorNumber: "197" }, finishIntent: "foil" },
      ],
    }));
    render(
      <DeckBuilder
        format="Commander"
        onFormatChange={vi.fn()}
        initialDeckName="Printed Partners"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    await waitFor(() => expect(screen.getByRole("textbox", { name: "Deck name" })).toHaveValue("Printed Partners"));
    const listText = screen.getByLabelText("List surface").textContent;
    await user.click(screen.getByRole("button", { name: "Stack view" }));
    const stackText = screen.getByLabelText("Stack surface").textContent;
    expect([listCommanders.mock.lastCall?.[0], stackCommanders.mock.lastCall?.[0]]).toEqual([names, names]);
    expect(listText).toContain(names.join(""));
    expect(stackText).toContain(names.join(""));
  });

  describe("list context menu alternates", () => {
    // Seedship Agrarian (EOE 204): a single printing, absent from the printings catalog.
    // jq -c '."seedship agrarian"' client/public/scryfall-data.json
    const SEEDSHIP_DATA = {"oracle_id":"003d9c17-5d5c-469f-ad87-d78faf55e025","face_names":["seedship agrarian"],"faces":[{"normal":"https://cards.scryfall.io/normal/front/2/f/2fc7946d-37b0-4dc8-9daa-8d2204d8e4d2.jpg?1783905932","art_crop":"https://cards.scryfall.io/art_crop/front/2/f/2fc7946d-37b0-4dc8-9daa-8d2204d8e4d2.jpg?1783905932"}],"layout":"normal","name":"Seedship Agrarian","mana_cost":"{3}{G}","cmc":4.0,"type_line":"Creature — Insect Scientist","colors":["G"],"color_identity":["G"],"keywords":["Landfall"]};

    afterEach(() => {
      vi.unstubAllGlobals();
    });

    it("offers Choose Art only for a card with alternate printings, without the full catalog", async () => {
      const fetchMock = vi.fn(printingsFixtureFetch({ [WITNESS_ORACLE]: WITNESS_ROWS }, (url) => url === "/scryfall-data.json"
        ? Response.json({
          "eternal witness": WITNESS_DATA,
          [WITNESS_ORACLE]: WITNESS_DATA,
          "seedship agrarian": SEEDSHIP_DATA,
          [SEEDSHIP_ORACLE]: SEEDSHIP_DATA,
        })
        : new Response(null, { status: 404 })));
      vi.stubGlobal("fetch", fetchMock);
      const { loadScryfallData } = await import("../../../services/scryfall");
      await loadScryfallData();
      useRealDeckList = true;
      const title = "Alternates menu";
      localStorage.setItem(STORAGE_KEY_PREFIX + title, JSON.stringify({
        main: [{ name: "Eternal Witness", count: 1 }, { name: "Seedship Agrarian", count: 1 }],
        sideboard: [],
        format: "Commander",
      }));
      render(<DeckBuilder
        format="Commander"
        onFormatChange={vi.fn()}
        initialDeckName={title}
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />);
      const row = async (name: string) => {
        await waitFor(() => expect(document.querySelector(`[data-card-name="${name.toLowerCase()}"]`)).not.toBeNull());
        return document.querySelector<HTMLElement>(`[data-card-name="${name.toLowerCase()}"] > div`)!;
      };
      fireEvent.contextMenu(await row("Eternal Witness"));
      const witnessMenu = await screen.findByRole("menu", { name: "Eternal Witness" });
      await within(witnessMenu).findByRole("menuitem", { name: "Choose Art…" });
      expect(within(witnessMenu).queryByText("No alternate printings")).toBeNull();
      fireEvent.keyDown(window, { key: "Escape" });
      await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
      fireEvent.contextMenu(await row("Seedship Agrarian"));
      const seedshipMenu = await screen.findByRole("menu", { name: "Seedship Agrarian" });
      await within(seedshipMenu).findByText("No alternate printings");
      expect(within(seedshipMenu).queryByRole("menuitem", { name: "Choose Art…" })).toBeNull();
      expect(fetchMock.mock.calls.map(([url]) => String(url))).not.toContain("/scryfall-printings.json");
    });
  });

  describe("Commander row controls", () => {
    const ardenn = {
      name: "Ardenn, Intrepid Archaeologist", finishIntent: "etched" as const,
      sourcePrinting: { setCode: "cmr", collectorNumber: "549" },
    };
    const rograkh = {
      name: "Rograkh, Son of Rohgahh", sourcePrinting: { setCode: "cmr", collectorNumber: "197" },
    };
    const gandalf = {
      name: "Gandalf the Grey", finishIntent: "foil" as const,
      sourcePrinting: { setCode: "ltr", collectorNumber: "207" },
    };
    const title = "Printed controls";
    const key = STORAGE_KEY_PREFIX + title;
    const lands = [{ name: "Mountain", count: 98 }];

    function catalog(
      name: string, cmc: number, oracleId: string, set: string,
      rows: [string, string, string[]][],
    ) {
      commanderOracleIds.set(name, oracleId);
      const card = name === ardenn.name
        ? { mana_cost: "{2}{W}", type_line: "Legendary Creature — Kor Scout", color_identity: ["W"] }
        : name === rograkh.name
          ? { mana_cost: "{0}", type_line: "Legendary Creature — Kobold Warrior", color_identity: ["R"] }
          : { mana_cost: "{3}{U}{R}", type_line: "Legendary Creature — Avatar Wizard", color_identity: ["U", "R"] };
      commanderCardData.set(name, { name, cmc, ...card });
      commanderCatalog.set(oracleId, rows.map(([collector_number, id, finishes]) => ({
        id, set, collector_number, finishes, games: ["paper"],
        set_name: set.toUpperCase(), released_at: "2020-11-20",
        border_color: "black", frame_effects: [], full_art: false, faces: [],
      })));
    }

    beforeEach(() => {
      useRealDeckList = true;
      useRealDeckStack = true;
      usePreferencesStore.setState({ artChain: [], artOverrides: {} });
      catalog(ardenn.name, 3, "7c521612-21c6-4c4b-b10e-66e70928609b", "cmr", [
        ["549", "6eb712a0-b648-460b-8d3d-7d920ed11a8c", ["etched"]],
      ]);
      catalog(rograkh.name, 0, "584cee10-f18c-4633-95cc-f2e7a11841ac", "cmr", [
        ["197", "a4fab67f-00c2-4125-9262-d21a29411797", ["foil", "nonfoil"]],
        ["575", "c7e7c27a-47e4-47d1-90b3-88a936839cbc", ["etched"]],
      ]);
      catalog(gandalf.name, 5, "dfd12e3c-2b2a-4461-a08d-09d4e6c4626e", "ltr", [
        ["207", "e2b975e6-e709-481f-bfbc-41a832508283", ["foil", "nonfoil"]],
        ["322", "d0ff7dea-1ed2-4987-b42a-6d1d8c493f5a", ["foil", "nonfoil"]],
      ]);
    });

    function mount(onCardHover?: (card: CardHoverInfo | null) => void) {
      return render(<DeckBuilder
        onCardHover={onCardHover}
        format="Commander"
        onFormatChange={vi.fn()}
        initialDeckName={title}
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />);
    }

    function rows() {
      return Array.from(document.querySelectorAll<HTMLElement>("[data-commander-row]"))
        .filter((row) => [ardenn.name, rograkh.name, gandalf.name]
          .some((name) => row.dataset.cardName === name.toLowerCase()));
    }

    async function open(view: string, commander: ParsedDeck["commander"]) {
      localStorage.setItem(key, JSON.stringify({ main: lands, sideboard: [], format: "Commander", commander }));
      const mounted = mount();
      await waitFor(() => expect(screen.getByRole("textbox", { name: "Deck name" })).toHaveValue(title));
      if (view === "Stack") fireEvent.click(screen.getByRole("button", { name: "Stack view" }));
      await waitFor(() => expect(rows()).toHaveLength(commander!.length));
      return mounted;
    }

    async function save() {
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
      await screen.findByRole("button", { name: /^Saved/ });
      return JSON.parse(localStorage.getItem(key)!) as ParsedDeck;
    }

    async function finish(row: HTMLElement, name: string, label: string) {
      fireEvent.contextMenu(row);
      const menu = screen.getByRole("menu", { name });
      fireEvent.click(await within(menu).findByRole("menuitemradio", { name: label }));
      expect(menu).not.toBeInTheDocument();
    }

    it.each([
      ["List", "keyboard"], ["List", "touch"], ["Stack", "keyboard"], ["Stack", "touch"],
    ])("opens the %s Commander menu from %s and applies Foil to the selected occurrence", async (view, input) => {
      const mounted = await open(view, [ardenn, rograkh]);
      expect(rows().map((row) => row.dataset.cardName)).toEqual(
        (view === "Stack" ? [rograkh, ardenn] : [ardenn, rograkh]).map(({ name }) => name.toLowerCase()),
      );
      const row = rows().find((candidate) => candidate.dataset.cardName === rograkh.name.toLowerCase())!;
      expect(within(row).getByText("CMR 197")).toBeVisible();
      if (input === "keyboard") {
        row.focus();
        expect(row).toHaveFocus();
        fireEvent.keyDown(row, { key: "F10", shiftKey: true });
      } else {
        vi.useFakeTimers();
        try {
          fireEvent.pointerDown(row, {
            isPrimary: true, pointerId: 1, pointerType: "touch", button: 0, clientX: 18, clientY: 35,
          });
          act(() => vi.advanceTimersByTime(LONG_PRESS_DELAY_MS));
          fireEvent.pointerUp(row, { pointerId: 1, pointerType: "touch" });
        } finally {
          vi.useRealTimers();
        }
      }
      const menu = screen.getByRole("menu", { name: rograkh.name });
      expect(await within(menu).findByRole("menuitemradio", { name: "Normal" })).toHaveAttribute("aria-checked", "true");
      fireEvent.click(within(menu).getByRole("menuitemradio", { name: "Foil" }));
      const saved = await save();
      expect(saved.commander).toEqual([ardenn, { ...rograkh, finishIntent: "foil" }]);
      expect(within(row).getByText("CMR 197 · Foil")).toBeVisible();
      mounted.unmount();
      mount();
      expect(await screen.findByText("CMR 197 · Foil")).toBeVisible();
      expect(screen.getByText("CMR 549 · Etched")).toBeVisible();
    });

    it.each(["List", "Stack"])("confirms a new printing from the real %s picker and reopens it", async (view) => {
      const oracleId = commanderOracleIds.get(gandalf.name)!;
      const pin = { scryfallId: commanderCatalog.get(oracleId)![0].id, setCode: "ltr", collectorNumber: "207" };
      usePreferencesStore.getState().setArtOverride(oracleId, pin);
      const mounted = await open(view, [gandalf]);
      const [row] = rows();
      const launcher = within(row).getByRole("button", { name: /choose art/i });
      if (view === "List") fireEvent.click(launcher);
      else {
        fireEvent.contextMenu(row);
        fireEvent.click(within(screen.getByRole("menu", { name: gandalf.name })).getByRole("menuitem", { name: /choose/i }));
      }
      const picker = await screen.findByRole("dialog", { name: "Choose Art" });
      fireEvent.click((await within(picker).findByText("#322")).closest("button")!);
      fireEvent.click(within(picker).getByRole("button", { name: "Foil" }));
      expect(picker).not.toBeInTheDocument();
      if (view === "List") await waitFor(() => expect(launcher).toHaveFocus());
      expect(rows()[0]).toBe(row);
      expect(within(row).getByText("LTR 322 · Foil")).toBeVisible();
      expect(usePreferencesStore.getState().artOverrides).toEqual({ [oracleId]: pin });
      await finish(row, gandalf.name, "Normal");
      const saved = await save();
      expect(saved.commander).toEqual([{ name: gandalf.name, sourcePrinting: { setCode: "ltr", collectorNumber: "322", selection: "explicit" } }]);
      mounted.unmount();
      const onCardHover = vi.fn();
      mount(onCardHover);
      const label = await screen.findByText("LTR 322");
      fireEvent.pointerEnter(label.parentElement!, { pointerType: "mouse" });
      await waitFor(() => expect(onCardHover).toHaveBeenLastCalledWith(expect.objectContaining({
        scryfallId: commanderCatalog.get(oracleId)![1].id,
      })));
    });

    it.each(["List", "Stack"])("resets only the selected commander copy from the %s picker", async (view) => {
      const oracleId = commanderOracleIds.get(rograkh.name)!;
      const pin = { scryfallId: commanderCatalog.get(oracleId)![1].id, setCode: "cmr", collectorNumber: "575" };
      usePreferencesStore.getState().setArtOverride(oracleId, pin);
      const marked = { ...rograkh, finishIntent: "foil" as const };
      await open(view, [rograkh, marked]);
      const row = rows().find((candidate) => within(candidate).queryByText("CMR 197 · Foil"))!;
      fireEvent.click(within(row).getByRole("button", { name: /choose art/i }));
      const picker = await screen.findByRole("dialog", { name: "Choose Art" });
      fireEvent.click(within(picker).getByRole("button", { name: "Use Default" }));
      expect(picker).not.toBeInTheDocument();
      expect(usePreferencesStore.getState().artOverrides).toEqual({ [oracleId]: pin });
      expect((await save()).commander).toEqual([rograkh, rograkh.name]);
    });

    it.each(["List", "Stack"])("preserves the surviving duplicate row and rejects stale actions in %s", async (view) => {
      await open(view, [rograkh, rograkh]);
      const [removed, survivor] = rows();
      let replay!: () => void;
      captureCommanderFinish = (action) => { replay = action; };
      fireEvent.contextMenu(removed);
      const menu = screen.getByRole("menu", { name: rograkh.name });
      expect(await within(menu).findByRole("menuitemradio", { name: "Foil" })).toBeEnabled();
      const stale = replay;
      fireEvent.click(within(removed).getByRole("button", { name: /remove .* as commander/i }));
      expect(menu).not.toBeInTheDocument();
      expect(rows()).toEqual([survivor]);
      act(stale);
      const saved = await save();
      expect(saved.commander).toEqual([rograkh]);
      expect(saved.main).toEqual([...lands, { name: rograkh.name, count: 1, sourcePrinting: rograkh.sourcePrinting }]);
      await finish(survivor, rograkh.name, "Foil");
      expect(within(survivor).getByText("CMR 197 · Foil")).toBeVisible();
    });

    it.each(["List", "Stack"])("demotes only the visibly marked same-name copy in %s", async (view) => {
      const foil = { ...rograkh, finishIntent: "foil" as const };
      await open(view, [rograkh, foil]);
      const [normal, marked] = rows();
      expect(within(normal).getByText("CMR 197")).toBeVisible();
      expect(within(marked).getByText("CMR 197 · Foil")).toBeVisible();
      fireEvent.click(within(marked).getByRole("button", { name: /remove .* as commander/i }));
      expect(rows()).toEqual([normal]);
      const saved = await save();
      expect(saved.commander).toEqual([rograkh]);
      expect(saved.main).toEqual([...lands, { count: 1, ...foil }]);
    });

    it("shows the current sole finish as fixed on a real Commander row", async () => {
      await open("List", [ardenn]);
      fireEvent.contextMenu(rows()[0]);
      const menu = screen.getByRole("menu", { name: ardenn.name });
      const choice = await within(menu).findByRole("menuitemradio", { name: "Etched" });
      expect(choice).toBeDisabled();
      expect(choice).toHaveAttribute("aria-checked", "true");
      expect(within(menu).getAllByRole("menuitemradio")).toEqual([choice]);
    });

    it.each(["Clone", "rename Save", "same-key Save", "same-key reopen", "first Save"])(
      "handles a captured row action across %s",
      async (transition) => {
        const firstSave = transition === "first Save";
        if (firstSave) {
          mount();
          fireEvent.click(screen.getByRole("button", { name: "Import" }));
          fireEvent.change(screen.getByPlaceholderText(/paste deck list/i), {
            target: { value: `Commander\n1 ${rograkh.name} (CMR) 197\nDeck\n99 Mountain` },
          });
          fireEvent.click(screen.getByRole("button", { name: "Parse" }));
          await screen.findByText("CMR 197");
          fireEvent.change(screen.getByRole("textbox", { name: "Deck name" }), { target: { value: title } });
        } else await open("List", [rograkh]);
        const [original] = rows();
        let replay!: () => void;
        captureCommanderFinish = (action) => { replay = action; };
        fireEvent.contextMenu(original);
        const menu = screen.getByRole("menu", { name: rograkh.name });
        await within(menu).findByRole("menuitemradio", { name: "Foil" });
        const stale = replay;
        let savedName = title;
        if (transition === "Clone") {
          fireEvent.click(screen.getByRole("button", { name: "Clone" }));
          savedName = `${title} copy`;
          await waitFor(() => expect(screen.getByRole("textbox", { name: "Deck name" })).toHaveValue(savedName));
        } else if (transition === "same-key reopen") {
          const saved = JSON.parse(localStorage.getItem(key)!);
          localStorage.setItem(key, JSON.stringify({ ...saved, main: [{ name: "Forest", count: 98 }] }));
          fireEvent.click(screen.getByRole("button", { name: "Load deck..." }));
          fireEvent.click(await screen.findByRole("option", { name: title }));
          await screen.findByText("Forest");
        } else {
          if (transition === "rename Save") {
            savedName = "Renamed controls";
            fireEvent.change(screen.getByRole("textbox", { name: "Deck name" }), { target: { value: savedName } });
          }
          fireEvent.click(screen.getByRole("button", { name: "Save" }));
          await screen.findByRole("button", { name: /^Saved/ }, { timeout: 5000 });
        }
        expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + savedName)!).commander).toEqual([rograkh]);
        if (transition === "same-key Save") {
          expect(rows()[0]).toBe(original);
          act(stale);
          expect(within(original).getByText("CMR 197 · Foil")).toBeVisible();
        } else {
          act(stale);
          expect(within(rows()[0]).getByText("CMR 197")).toBeVisible();
          await waitFor(() => expect(menu).not.toBeInTheDocument());
          const [replacement] = rows();
          expect(replacement).not.toBe(original);
          await finish(replacement, rograkh.name, "Foil");
          expect(within(replacement).getByText("CMR 197 · Foil")).toBeVisible();
        }
      },
    );

    it.each([
      { format: ".dck", heading: "[Commander]" }, { format: "MTGA", heading: "Commander" },
    ])("round-trips a reopened foil commander and supplementary registration through $format", async ({ format, heading }) => {
      const sheet = "Playable Delusionary Hydra";
      const registration = {
        attraction_deck: ["Clown Extruder"], contraption_deck: ["Arms Depot"], sticker_sheets: [sheet],
      };
      localStorage.setItem(key, JSON.stringify({
        main: lands, sideboard: [], format: "Commander", ...registration,
        commander: [{ name: gandalf.name, sourcePrinting: { setCode: "ltr", collectorNumber: "322" } }],
      }));
      const mounted = mount();
      await screen.findByText("LTR 322");
      await finish(rows()[0], gandalf.name, "Foil");
      const saved = await save();
      expect(saved.commander).toEqual([{ ...gandalf, sourcePrinting: { setCode: "ltr", collectorNumber: "322" } }]);
      expect(saved).toMatchObject(registration);
      mounted.unmount();
      mount();
      expect(await screen.findByText("LTR 322 · Foil")).toBeVisible();

      fireEvent.click(screen.getByRole("button", { name: "Export deck" }));
      const exporter = await screen.findByRole("dialog", { name: "Export Deck" });
      fireEvent.click(within(exporter).getByRole("button", { name: format }));
      const text = (within(exporter).getByRole("textbox") as HTMLTextAreaElement).value;
      fireEvent.click(within(exporter).getAllByRole("button", { name: "Close" }).at(-1)!);
      await waitFor(() => expect(exporter).not.toBeInTheDocument());
      await finish(rows()[0], gandalf.name, "Normal");
      expect(within(rows()[0]).queryByText("LTR 322 · Foil")).not.toBeInTheDocument();
      fireEvent.click(screen.getByRole("button", { name: "Supplementary decks" }));
      fireEvent.change(screen.getByRole("combobox", { name: "Section" }), { target: { value: "sticker_sheets" } });
      fireEvent.click(screen.getByRole("button", { name: `Remove one ${sheet}` }));

      fireEvent.click(screen.getByRole("button", { name: "Import" }));
      fireEvent.change(screen.getByPlaceholderText(/paste deck list/i), { target: { value: text } });
      fireEvent.click(screen.getByRole("button", { name: "Parse" }));
      // The button becomes "Parsing…" before the import applies.
      await waitFor(() => expect(screen.queryByPlaceholderText(/paste deck list/i)).not.toBeInTheDocument());
      expect(within(rows()[0]).getByText("LTR 322 · Foil")).toBeVisible();
      expect(screen.getByRole("button", { name: `Remove one ${sheet}` })).toBeEnabled();
      const reimported = await save();
      expect(reimported.commander?.map((entry) => typeof entry === "string" ? entry : entry.name)).toEqual([gandalf.name]);
      expect.soft(text, "literal Commander foil marker").toContain(`${heading}\n1 Gandalf the Grey (LTR) 322 *F*\n`);
      expect(reimported.commander, "re-imported Commander finish").toEqual(saved.commander);
      expect(reimported).toMatchObject(registration);
    });

    it.each(["Normal", "Remove", "Direct picker", "Menu picker"])("targets the saved second slot from the first Stack row for %s", async (action) => {
      const marked = { ...rograkh, finishIntent: "foil" as const };
      const mounted = await open("Stack", [ardenn, marked]);
      const [row, first] = rows();
      expect(row.dataset.cardName).toBe(rograkh.name.toLowerCase());
      expect(first.dataset.cardName).toBe(ardenn.name.toLowerCase());
      expect((JSON.parse(localStorage.getItem(key)!) as ParsedDeck).commander).toEqual([ardenn, marked]);
      let expected: ParsedDeck["commander"] = [ardenn, rograkh];
      if (action === "Normal") await finish(row, rograkh.name, "Normal");
      else if (action === "Remove") {
        fireEvent.click(within(row).getByRole("button", { name: /remove .* as commander/i }));
        expected = [ardenn];
      } else {
        if (action === "Direct picker") fireEvent.click(within(row).getByRole("button", { name: /choose art/i }));
        else {
          fireEvent.contextMenu(row);
          fireEvent.click(within(screen.getByRole("menu", { name: rograkh.name })).getByRole("menuitem", { name: /choose/i }));
        }
        const picker = await screen.findByRole("dialog", { name: "Choose Art" });
        // CMR 575 is etched-only, so picking its art applies the finish too.
        fireEvent.click((await within(picker).findByText("#575")).closest("button")!);
        expect(picker).not.toBeInTheDocument();
        expected = [ardenn, { ...rograkh, sourcePrinting: { setCode: "cmr", collectorNumber: "575", selection: "explicit" }, finishIntent: "etched" }];
      }
      const saved = await save();
      expect(saved.commander).toEqual(expected);
      expect(rows()).toContain(first);
      if (action !== "Remove") expect(rows()[0]).toBe(row);
      expect(saved.main).toEqual(action === "Remove" ? [...lands, { count: 1, ...marked }] : lands);
      mounted.unmount();
      mount();
      expect(await screen.findByText("CMR 549 · Etched")).toBeVisible();
      if (action !== "Remove") {
        expect(screen.getByText(action === "Normal" ? "CMR 197" : "CMR 575 · Etched")).toBeVisible();
      }
    });
  });

  it("increments only the second Forest printing from the stack view", async () => {
    useRealDeckStack = true;
    const user = userEvent.setup();
    const first = { name: "Forest", count: 4, sourcePrinting: { setCode: "one", collectorNumber: "276" } };
    const second = { name: "Forest", count: 3, sourcePrinting: { setCode: "dmu", collectorNumber: "277" } };
    const key = STORAGE_KEY_PREFIX + "Forest Deck";
    localStorage.setItem(key, JSON.stringify({ main: [first, second], sideboard: [], format: "Standard" }));

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Forest Deck"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    await screen.findByText("3 Forest");
    await user.click(screen.getByRole("button", { name: "Stack view" }));
    await screen.findByTitle("Add one Forest (ONE 276)");
    await user.click(screen.getByTitle("Add one Forest (DMU 277)"));
    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(JSON.parse(localStorage.getItem(key) ?? "{}").main).toEqual([first, { ...second, count: 4 }]);
    });
  });

  it("runs commander inference at save-time and persists the result", async () => {
    const user = userEvent.setup();
    // A 100-singleton Commander-shaped precon with NO explicit commander —
    // exactly the case where save-time inference must fire.
    const mainBoard = Array.from({ length: 100 }, (_, i) => ({
      name: `Card ${i + 1}`,
      count: 1,
    }));
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      orphans: {
        code: "ORF",
        name: "Orphan Precon",
        type: "Commander",
        coveragePct: 100,
        mainBoard,
        sideBoard: [],
        commander: [],
      },
    });
    vi.mocked(resolveCommander).mockImplementationOnce(async (deck) => ({
      ...deck,
      main: deck.main.filter((e) => e.name !== "Card 1"),
      commander: ["Card 1"],
    }));
    localStorage.clear();

    render(
      <DeckBuilder
        format="Commander"
        onFormatChange={vi.fn()}
        initialDeckName="[Pre-built] Orphan Precon (ORF)"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    // Wait for precon load to complete — Save becomes enabled once deckName is set.
    const saveButton = await screen.findByRole("button", { name: "Save" });
    await waitFor(() => expect(saveButton).not.toBeDisabled());

    expect(resolveCommander).not.toHaveBeenCalled();

    await user.click(saveButton);

    await waitFor(() => expect(resolveCommander).toHaveBeenCalledTimes(1));
    await waitFor(() => {
      // The precon loader sets deckName to "<name> (<code>)" without the
      // [Pre-built] prefix — saving stores under that bare key.
      const persisted = JSON.parse(
        localStorage.getItem("phase-deck:Orphan Precon (ORF)") ?? "{}",
      );
      expect(persisted.commander).toEqual(["Card 1"]);
    });
  });

  it("opens and saves an unsaved Duel Deck in its own format, under its listed name", async () => {
    const user = userEvent.setup();
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      Elves_DD1: {
        code: "DD1",
        name: "Elves",
        product: "Elves vs. Goblins",
        type: "Duel Deck",
        coveragePct: 100,
        mainBoard: [{ name: "Forest", count: 60 }],
      },
    });
    localStorage.clear();
    // The page owns the format, and My Decks opens the builder without one: Standard.
    function Page() {
      const [format, setFormat] = useState<GameFormat>("Standard");
      return (
        <DeckBuilder
          format={format}
          onFormatChange={setFormat}
          initialDeckName="[Pre-built] Elves vs. Goblins - Elves (DD1)"
          searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
          onSearchFiltersChange={vi.fn()}
          onResetSearch={vi.fn()}
        />
      );
    }
    render(<Page />);

    const saveButton = await screen.findByRole("button", { name: "Save" });
    await waitFor(() => expect(saveButton).not.toBeDisabled());
    await user.click(saveButton);

    await waitFor(() => {
      const saved = localStorage.getItem(`${STORAGE_KEY_PREFIX}Elves vs. Goblins - Elves (DD1)`);
      expect(JSON.parse(saved ?? "{}").format).toBe("Freeform");
    });
  });

  describe("a precon Load's format change", () => {
    const precon = (type: string, name: string, commander?: string) => ({
      code: "SET",
      name,
      type,
      coveragePct: 100,
      mainBoard: [{ name: "Forest", count: 60 }],
      ...(commander && { commander: [{ name: commander, count: 1 }] }),
    });
    const catalog = {
      duel: precon("Duel Deck", "Elves"),
      commander: precon("Commander Deck", "Precon", "Zimone, Mystery Unraveler"),
    };
    const builder = (format: GameFormat, name: string, onFormatChange: (format: GameFormat) => void) => (
      <DeckBuilder
        format={format}
        onFormatChange={onFormatChange}
        initialDeckName={`[Pre-built] ${name} (SET)`}
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />
    );
    function heldCatalog(): () => Promise<void> {
      let release = () => {};
      vi.mocked(loadPreconDeckMap).mockReturnValue(new Promise((resolve) => { release = () => resolve(catalog); }));
      return () => act(async () => { release(); });
    }

    it("is not made when the page already has the precon's format", async () => {
      const onFormatChange = vi.fn();
      const release = heldCatalog();
      render(builder("Commander", "Precon", onFormatChange));
      await release();

      expect(await screen.findByDisplayValue("Precon (SET)")).toBeInTheDocument();
      expect(onFormatChange).not.toHaveBeenCalled();
    });

    it.each([
      ["Elves", "Freeform"],
      ["Precon", "Commander"],
    ])("for %s goes once through the page's current callback, not the one the Load started with", async (name, format) => {
      const started = vi.fn();
      const current = vi.fn();
      const release = heldCatalog();
      const { rerender } = render(builder("Standard", name, started));
      rerender(builder("Standard", name, current));
      await release();

      expect(current).toHaveBeenCalledExactlyOnceWith(format);
      expect(started).not.toHaveBeenCalled();
    });

    it("is not made once the builder has been left", async () => {
      const onFormatChange = vi.fn();
      const release = heldCatalog();
      const { unmount } = render(builder("Standard", "Elves", onFormatChange));
      // Reach-guard: the Load is waiting on the catalog, so leaving happens mid-Load.
      expect(loadPreconDeckMap).toHaveBeenCalled();
      unmount();
      await release();

      expect(onFormatChange).not.toHaveBeenCalled();
    });
  });

  it("renames an existing saved deck instead of duplicating it", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Old Deck",
      JSON.stringify({
        main: [{ name: "Lightning Bolt", count: 4 }],
        sideboard: [],
        format: "Standard",
      }),
    );
    localStorage.setItem(ACTIVE_DECK_KEY, "Old Deck");

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Old Deck"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Old Deck"));
    await user.clear(nameInput);
    await user.type(nameInput, "Renamed Deck");
    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Old Deck")).toBeNull();
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Renamed Deck")).not.toBeNull();
    });
    expect(localStorage.getItem(ACTIVE_DECK_KEY)).toBe("Renamed Deck");
    expect(useAppNotificationStore.getState().notification).toEqual({
      title: "Deck saved",
      description: '"Renamed Deck" was saved to your decks.',
    });
  });

  describe("saved-deck name repair announces to the builder", () => {
    const mapRevival = async (names: string[]) =>
      names.map((name) => (name === "Revival/Revenge" ? "Revival // Revenge" : null));

    it("a rename after the saved-deck name repair rewrote the open deck moves it", async () => {
      const user = userEvent.setup();
      localStorage.setItem(
        STORAGE_KEY_PREFIX + "Old Deck",
        JSON.stringify({ main: [{ name: "Revival/Revenge", count: 4 }], sideboard: [], format: "Standard" }),
      );
      localStorage.setItem(ACTIVE_DECK_KEY, "Old Deck");
      const spy = vi.spyOn(getSharedAdapter(), "canonicalCardNames").mockImplementation(mapRevival);

      try {
        render(
          <DeckBuilder
            format="Standard"
            onFormatChange={vi.fn()}
            initialDeckName="Old Deck"
            searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
            onSearchFiltersChange={vi.fn()}
            onResetSearch={vi.fn()}
          />,
        );
        const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
        await waitFor(() => expect(nameInput).toHaveValue("Old Deck"));

        await act(async () => {
          await canonicalizeSavedDeckNames();
        });

        // Reach guard: the pass rewrote the open deck's stored bytes.
        const rewritten = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Old Deck") ?? "{}");
        expect(rewritten.main).toEqual([{ name: "Revival // Revenge", count: 4 }]);

        await user.clear(nameInput);
        await user.type(nameInput, "Renamed Deck");
        await user.click(screen.getByRole("button", { name: "Save" }));

        await waitFor(() => {
          expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Old Deck")).toBeNull();
          expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Renamed Deck")).not.toBeNull();
        });
      } finally {
        spy.mockRestore();
      }
    });

    it("a rename moves the deck when the repair rewrites it after Load", async () => {
      const user = userEvent.setup();
      localStorage.setItem(
        STORAGE_KEY_PREFIX + "Old Deck",
        JSON.stringify({ main: [{ name: "Revival/Revenge", count: 4 }], sideboard: [], format: "Standard" }),
      );
      localStorage.setItem(ACTIVE_DECK_KEY, "Old Deck");
      const spy = vi.spyOn(getSharedAdapter(), "canonicalCardNames").mockImplementation(mapRevival);

      try {
        render(
          <DeckBuilder
            format="Standard"
            onFormatChange={vi.fn()}
            initialDeckName="Old Deck"
            searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
            onSearchFiltersChange={vi.fn()}
            onResetSearch={vi.fn()}
          />,
        );
        const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
        await waitFor(() => expect(nameInput).toHaveValue("Old Deck"));

        await act(async () => {
          await canonicalizeSavedDeckNames();
        });
        const rewritten = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Old Deck") ?? "{}");
        expect(rewritten.main).toEqual([{ name: "Revival // Revenge", count: 4 }]);

        await user.clear(nameInput);
        await user.type(nameInput, "Renamed Deck");
        await user.click(screen.getByRole("button", { name: "Save" }));

        await waitFor(() => {
          expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Old Deck")).toBeNull();
          expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Renamed Deck")).not.toBeNull();
        });
      } finally {
        spy.mockRestore();
      }
    });

    it("a rename leaves a deck that changed elsewhere in place even after the repair rewrote it", async () => {
      const user = userEvent.setup();
      localStorage.setItem(
        STORAGE_KEY_PREFIX + "Old Deck",
        JSON.stringify({ main: [{ name: "Revival/Revenge", count: 4 }], sideboard: [], format: "Standard" }),
      );
      localStorage.setItem(ACTIVE_DECK_KEY, "Old Deck");
      const spy = vi.spyOn(getSharedAdapter(), "canonicalCardNames").mockImplementation(mapRevival);

      try {
        render(
          <DeckBuilder
            format="Standard"
            onFormatChange={vi.fn()}
            initialDeckName="Old Deck"
            searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
            onSearchFiltersChange={vi.fn()}
            onResetSearch={vi.fn()}
          />,
        );
        const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
        await waitFor(() => expect(nameInput).toHaveValue("Old Deck"));

        // Standing in for another tab or a cloud pull the builder is not told about.
        localStorage.setItem(
          STORAGE_KEY_PREFIX + "Old Deck",
          JSON.stringify({ main: [{ name: "Revival/Revenge", count: 3 }], sideboard: [], format: "Standard" }),
        );

        await act(async () => {
          await canonicalizeSavedDeckNames();
        });
        // Reach guard: the pass rewrote the externally-changed content.
        const rewritten = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Old Deck") ?? "{}");
        expect(rewritten.main).toEqual([{ name: "Revival // Revenge", count: 3 }]);

        await user.clear(nameInput);
        await user.type(nameInput, "Renamed Deck");
        await user.click(screen.getByRole("button", { name: "Save" }));

        await waitFor(() => {
          expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Renamed Deck")).not.toBeNull();
        });
        const stillThere = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Old Deck") ?? "{}");
        expect(stillThere.main).toEqual([{ name: "Revival // Revenge", count: 3 }]);
      } finally {
        spy.mockRestore();
      }
    });

    it("a same-name save after the saved-deck name repair rewrote the open deck writes the canonical names", async () => {
      const user = userEvent.setup();
      localStorage.setItem(
        STORAGE_KEY_PREFIX + "Old Deck",
        JSON.stringify({
          main: [{ name: "Revival/Revenge", count: 4 }, { name: "Lightning Bolt", count: 1 }],
          sideboard: [],
          format: "Standard",
        }),
      );
      const spy = vi.spyOn(getSharedAdapter(), "canonicalCardNames").mockImplementation(mapRevival);

      try {
        render(
          <DeckBuilder
            format="Standard"
            onFormatChange={vi.fn()}
            initialDeckName="Old Deck"
            searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
            onSearchFiltersChange={vi.fn()}
            onResetSearch={vi.fn()}
          />,
        );
        const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
        await waitFor(() => expect(nameInput).toHaveValue("Old Deck"));

        await act(async () => {
          await canonicalizeSavedDeckNames();
        });
        // Reach guard: the pass rewrote the open deck's stored bytes.
        const rewritten = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Old Deck") ?? "{}");
        expect(rewritten.main).toEqual([{ name: "Revival // Revenge", count: 4 }, { name: "Lightning Bolt", count: 1 }]);

        await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));
        await user.click(screen.getByRole("button", { name: "Save" }));
        await vi.waitFor(() => expect(useAppNotificationStore.getState().notification?.title).toBe("Deck saved"));

        const stored = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Old Deck") ?? "{}");
        expect(stored.main).toEqual([{ name: "Revival // Revenge", count: 4 }]);
      } finally {
        spy.mockRestore();
      }
    });

    it("a same-name save whose commander resolution spans the saved-deck name repair writes the canonical names", async () => {
      const user = userEvent.setup();
      localStorage.setItem(
        STORAGE_KEY_PREFIX + "Old Deck",
        JSON.stringify({
          main: [{ name: "Revival/Revenge", count: 1 }, { name: "Lightning Bolt", count: 1 }],
          sideboard: [],
          format: "Commander",
        }),
      );
      const spy = vi.spyOn(getSharedAdapter(), "canonicalCardNames").mockImplementation(mapRevival);

      try {
        render(
          <DeckBuilder
            format="Commander"
            onFormatChange={vi.fn()}
            initialDeckName="Old Deck"
            searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
            onSearchFiltersChange={vi.fn()}
            onResetSearch={vi.fn()}
          />,
        );
        const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
        await waitFor(() => expect(nameInput).toHaveValue("Old Deck"));

        await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));
        let release!: () => void;
        const held = new Promise<void>((resolve) => {
          release = resolve;
        });
        vi.mocked(resolveCommander).mockImplementationOnce(((deck: unknown) => held.then(() => deck)) as never);
        await user.click(screen.getByRole("button", { name: "Save" }));
        await vi.waitFor(() => expect(vi.mocked(resolveCommander)).toHaveBeenCalledTimes(1));

        await act(async () => {
          await canonicalizeSavedDeckNames();
        });
        // Reach guard: the pass rewrote the open deck's stored bytes while the Save's
        // resolveCommander call is still pending.
        const rewritten = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Old Deck") ?? "{}");
        expect(rewritten.main).toEqual([{ name: "Revival // Revenge", count: 1 }, { name: "Lightning Bolt", count: 1 }]);

        await act(async () => {
          release();
        });
        await vi.waitFor(() => expect(useAppNotificationStore.getState().notification?.title).toBe("Deck saved"));

        const stored = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Old Deck") ?? "{}");
        expect(stored.main).toEqual([{ name: "Revival // Revenge", count: 1 }]);
      } finally {
        spy.mockRestore();
      }
    });

    it("a clone after the saved-deck name repair rewrote the open deck writes the canonical names", async () => {
      const user = userEvent.setup();
      localStorage.setItem(
        STORAGE_KEY_PREFIX + "Old Deck",
        JSON.stringify({ main: [{ name: "Revival/Revenge", count: 4 }], sideboard: [], format: "Standard" }),
      );
      const spy = vi.spyOn(getSharedAdapter(), "canonicalCardNames").mockImplementation(mapRevival);

      try {
        render(
          <DeckBuilder
            format="Standard"
            onFormatChange={vi.fn()}
            initialDeckName="Old Deck"
            searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
            onSearchFiltersChange={vi.fn()}
            onResetSearch={vi.fn()}
          />,
        );
        const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
        await waitFor(() => expect(nameInput).toHaveValue("Old Deck"));

        await act(async () => {
          await canonicalizeSavedDeckNames();
        });
        const rewritten = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Old Deck") ?? "{}");
        expect(rewritten.main).toEqual([{ name: "Revival // Revenge", count: 4 }]);

        await user.click(screen.getByRole("button", { name: "Clone" }));
        await waitFor(() => expect(nameInput).toHaveValue("Old Deck copy"));

        const cloned = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Old Deck copy") ?? "{}");
        expect(cloned.main).toEqual([{ name: "Revival // Revenge", count: 4 }]);
      } finally {
        spy.mockRestore();
      }
    });

    it("adopts a rewrite dispatched immediately after Load commits", async () => {
      const user = userEvent.setup();
      const initialRaw = JSON.stringify({ main: [{ name: "Revival/Revenge", count: 4 }], sideboard: [], format: "Standard" });
      localStorage.setItem(STORAGE_KEY_PREFIX + "Old Deck", initialRaw);
      localStorage.setItem(ACTIVE_DECK_KEY, "Old Deck");

      render(
        <DeckBuilder
          format="Standard"
          onFormatChange={vi.fn()}
          initialDeckName="Old Deck"
          searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
          onSearchFiltersChange={vi.fn()}
          onResetSearch={vi.fn()}
        />,
      );
      expect(resolveCommander).not.toHaveBeenCalled();
      const rewrittenRaw = JSON.stringify({ main: [{ name: "Revival // Revenge", count: 4 }], sideboard: [], format: "Standard" });
      act(() => {
        localStorage.setItem(STORAGE_KEY_PREFIX + "Old Deck", rewrittenRaw);
        notifySavedDeckRewritten(testSavedDeckTxn, { name: "Old Deck", previousRaw: initialRaw, raw: rewrittenRaw });
      });

      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("Old Deck"));
      await user.clear(nameInput);
      await user.type(nameInput, "Renamed Deck");
      await user.click(screen.getByRole("button", { name: "Save" }));

      await waitFor(() => {
        expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Old Deck")).toBeNull();
        expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Renamed Deck")).not.toBeNull();
      });
    });
  });

  it.each([false, true])("a rename preserves a replacement of the old name, including a same-name Load while queued (reload=%s)", async (reload) => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "P",
      JSON.stringify({ main: [{ name: "Lightning Bolt", count: 4 }], sideboard: [], format: "Standard" }),
    );
    stampDeckMeta(testSavedDeckTxn, "P", 1000);
    localStorage.setItem(ACTIVE_DECK_KEY, "P");

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="P"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("P"));

    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    let publishReplacement!: () => void;
    const replacing = new Promise<void>((resolve) => {
      publishReplacement = resolve;
    });
    let replacementPublished!: () => void;
    const published = new Promise<void>((resolve) => {
      replacementPublished = resolve;
    });
    const holder = withSavedDeckLibrary(async (txn) => {
      await replacing;
      removeSavedDeckData(txn, "P");
      removeDeckMeta(txn, "P");
      writeSavedDeckData(txn, "P", JSON.stringify({ main: [{ name: "Mountain", count: 60 }], sideboard: [] }));
      stampDeckMeta(txn, "P", 2000);
      toggleDeckStar(txn, "P");
      localStorage.setItem(ACTIVE_DECK_KEY, "P");
      replacementPublished();
      await held;
    });
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(1);
    });

    await user.clear(nameInput);
    await user.type(nameInput, "N");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(1);
    });

    publishReplacement();
    await published;
    if (reload) {
      await user.click(screen.getByRole("button", { name: "Load deck..." }));
      await user.click(screen.getByRole("option", { name: "P" }));
      await user.click(screen.getByRole("button", { name: "Discard" }));
      await screen.findByDisplayValue("P");
    }
    release();
    await holder;
    await waitFor(() => {
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "N")).not.toBeNull();
    });

    const replacement = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "P") ?? "{}");
    expect(replacement.main).toEqual([{ name: "Mountain", count: 60 }]);
    expect(getDeckMeta("P")).toEqual({ addedAt: 2000, starred: true });
    expect(localStorage.getItem(ACTIVE_DECK_KEY)).toBe("P");

    const renamed = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "N") ?? "{}");
    expect(renamed.main).toEqual([{ name: "Lightning Bolt", count: 4 }]);
    const renamedMeta = getDeckMeta("N");
    expect(renamedMeta?.starred).toBeFalsy();
    expect(renamedMeta?.addedAt).not.toBe(2000);
    if (reload) {
      expect(nameInput).toHaveValue("P");
      expect(screen.getByRole("button", { name: "remove-Mountain" })).toBeInTheDocument();
    } else {
      expect(useAppNotificationStore.getState().notification).toEqual({
        title: "Deck saved",
        description: '"N" was saved to your decks.',
      });
    }
  });

  it("renaming after an in-place save moves the deck", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "P",
      JSON.stringify({ main: [{ name: "Lightning Bolt", count: 4 }], sideboard: [], format: "Standard" }),
    );

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="P"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("P"));

    await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => {
      expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "P") ?? "{}").main).toEqual([
        { name: "Lightning Bolt", count: 3 },
      ]);
    });

    // Discriminates the ref refresh after Save: without it, this rename's "previous" is stale
    // (captured at Load, before the in-place save above wrote count 3) and refuses to move "P".
    await user.clear(nameInput);
    await user.type(nameInput, "N");
    await user.click(screen.getByRole("button", { name: /^(Save|Saved ✓)$/ }));

    await waitFor(() => {
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P")).toBeNull();
    });
    const persisted = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "N") ?? "{}");
    expect(persisted.main).toEqual([{ name: "Lightning Bolt", count: 3 }]);
  });

  it("a second same-name save after an in-place save writes", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "P",
      JSON.stringify({ main: [{ name: "Lightning Bolt", count: 4 }], sideboard: [], format: "Standard" }),
    );

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="P"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("P"));

    await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => {
      expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "P") ?? "{}").main).toEqual([
        { name: "Lightning Bolt", count: 3 },
      ]);
    });

    await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));
    await user.click(screen.getByRole("button", { name: /^(Save|Saved ✓)$/ }));
    await waitFor(() => {
      expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "P") ?? "{}").main).toEqual([
        { name: "Lightning Bolt", count: 2 },
      ]);
    });
  });

  it("renaming a clone moves the clone", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "P",
      JSON.stringify({ main: [{ name: "Lightning Bolt", count: 4 }], sideboard: [], format: "Standard" }),
    );

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="P"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("P"));

    await user.click(screen.getByRole("button", { name: "Clone" }));
    await waitFor(() => expect(nameInput).toHaveValue("P copy"));

    // Discriminates the snapshot Clone's own transaction writes into the ref: without it, this
    // rename's "previous" is null (or still "P") and does not vacate "P copy".
    await user.clear(nameInput);
    await user.type(nameInput, "N");
    await user.click(screen.getByRole("button", { name: /^(Save|Saved ✓)$/ }));

    await waitFor(() => {
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P copy")).toBeNull();
    });
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "N")).not.toBeNull();
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P")).not.toBeNull();
  });

  it("an edit saved in place, then renamed, while both waited on the same held lock leaves one deck, not two", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "DeckA",
      JSON.stringify({ main: [{ name: "Lightning Bolt", count: 4 }], sideboard: [], format: "Standard" }),
    );

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="DeckA"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("DeckA"));
    await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));

    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    const holder = withSavedDeckLibrary(() => held);
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(1);
    });

    // S1: in-place save of the edited deck, queued behind the held lock.
    await user.click(screen.getByRole("button", { name: "Save" }));
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(1);
    });

    // S2: renamed (no further edit), queued behind S1.
    await user.clear(nameInput);
    await user.type(nameInput, "DeckN");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(2);
    });

    release();
    await holder;
    await waitFor(() => {
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "DeckA")).toBeNull();
    });
    const persisted = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "DeckN") ?? "{}");
    expect(persisted.main).toEqual([{ name: "Lightning Bolt", count: 3 }]);
  });

  it("preserves a saved planar deck through editor load and save", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Planechase Deck",
      JSON.stringify({
        main: [{ name: "Lightning Bolt", count: 4 }],
        sideboard: [],
        planar_deck: ["The Aether Flues", "Spatial Merging"],
        format: "Planechase",
      }),
    );

    render(
      <DeckBuilder
        format="Planechase"
        onFormatChange={vi.fn()}
        initialDeckName="Planechase Deck"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Planechase Deck"));
    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      const persisted = JSON.parse(
        localStorage.getItem(STORAGE_KEY_PREFIX + "Planechase Deck") ?? "{}",
      );
      expect(persisted.planar_deck).toEqual(["The Aether Flues", "Spatial Merging"]);
    });
  });

  describe("supplementary deck editor", () => {
    const ordinary = { main: [{ name: "Island", count: 1 }], sideboard: [{ name: "Forest", count: 2 }] };
    const seed = (name: string, registration: Partial<ParsedDeck> = {}) =>
      localStorage.setItem(STORAGE_KEY_PREFIX + name, JSON.stringify({ ...ordinary, ...registration }));
    const stored = (name: string): ParsedDeck => JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + name)!);
    const catalogue = (...names: string[]) => ({
      total: names.length,
      cards: names.map((name) => buildLocalSearchCard({ name, cmc: 0, colorIdentity: [], legalities: {} })),
    });
    const builder = (name: string) => <DeckBuilder
      format="Standard" onFormatChange={vi.fn()} initialDeckName={name}
      searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
      onSearchFiltersChange={vi.fn()} onResetSearch={vi.fn()}
    />;
    type User = ReturnType<typeof userEvent.setup>;
    const open = async (user: User, name: string) => {
      await waitFor(() => expect(screen.getByRole("textbox", { name: "Deck name" })).toHaveValue(name));
      await user.click(screen.getByRole("button", { name: "Supplementary decks" }));
    };
    const section = () => screen.getByRole("combobox", { name: "Section" });
    const add = () => screen.getByRole("button", { name: "Add" });
    const choose = async (user: User, name: string) => {
      const option = await screen.findByRole("option", { name });
      await user.selectOptions(screen.getByRole("combobox", { name: "Choose an entry" }), option);
      await user.click(add());
    };
    const save = async (user: User) => {
      await user.click(screen.getByRole("button", { name: /^(Save|Saved ✓)$/ }));
    };

    afterEach(() => {
      const { searchCards } = engineRuntime;
      if (vi.isMockFunction(searchCards)) searchCards.mockRestore();
    });

    it("validates a sheet-only edit, ignores a late verdict and saves the partial registration", async () => {
      const user = userEvent.setup();
      const name = "Sheet-only eligibility";
      localStorage.setItem(STORAGE_KEY_PREFIX + name, JSON.stringify({ main: [], sideboard: [] }));
      const verdict = (reason: string) => ({
        selected_format_compatible: false, selected_format_reasons: [reason],
        color_distribution: [], color_identity: [], unknown_cards: [],
        standard: { compatible: false, reasons: [] }, commander: { compatible: false, reasons: [] }, bo3_ready: false,
      });
      let finish!: (value: ReturnType<typeof verdict>) => void;
      const first = new Promise<ReturnType<typeof verdict>>((resolve) => { finish = resolve; });
      const check = vi.spyOn(getSharedAdapter(), "checkDeckCompatibility")
        .mockReturnValueOnce(first).mockResolvedValue(verdict("Latest sheet verdict"));
      try {
        render(builder(name));
        await open(user, name);
        await user.selectOptions(section(), "sticker_sheets");
        await choose(user, "Playable Delusionary Hydra");
        await waitFor(() => expect(check).toHaveBeenCalledWith(expect.objectContaining({
          main_deck: [], sticker_sheets: ["Playable Delusionary Hydra"], selected_format: "Standard",
        })));
        await choose(user, "Notorious Sliver War");
        expect(await screen.findByText("Latest sheet verdict")).toBeInTheDocument();
        await act(async () => { finish(verdict("Obsolete sheet verdict")); await first; });
        expect(screen.getByText("Latest sheet verdict")).toBeInTheDocument();
        expect(screen.queryByText("Obsolete sheet verdict")).not.toBeInTheDocument();
        await save(user);
        await waitFor(() => expect(stored(name).sticker_sheets).toEqual(["Playable Delusionary Hydra", "Notorious Sliver War"]));
      } finally {
        check.mockRestore();
      }
    });

    it("edits all three sections in Standard, guards the dirty draft, saves and reopens four sheets", async () => {
      const user = userEvent.setup();
      seed("Standard deck");
      const lookup = vi.spyOn(engineRuntime, "searchCards").mockImplementation(async ({ type }) =>
        type === "Attraction" ? catalogue("Clown Extruder") : catalogue("Arms Depot"));
      const view = render(builder("Standard deck"));
      expect(lookup).not.toHaveBeenCalled();
      await open(user, "Standard deck");
      await choose(user, "Clown Extruder");
      await user.click(screen.getByRole("button", { name: /Menu/ }));
      expect(await screen.findByRole("button", { name: "Discard" })).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "Cancel" }));
      await user.selectOptions(section(), "contraption_deck");
      expect(add()).toBeDisabled();
      await choose(user, "Arms Depot");
      await user.selectOptions(section(), "sticker_sheets");
      const sheets = ["Playable Delusionary Hydra", "Notorious Sliver War", "Demonic Tourist Laser", "Night Brushwagg Ringmaster"];
      for (const sheet of sheets) await choose(user, sheet);
      expect(lookup.mock.calls).toEqual([[{ type: "Attraction" }], [{ type: "Contraption" }]]);
      await save(user);
      await waitFor(() => expect(stored("Standard deck")).toMatchObject({
        ...ordinary, attraction_deck: ["Clown Extruder"], contraption_deck: ["Arms Depot"], sticker_sheets: sheets,
      }));
      view.unmount();
      render(builder("Standard deck"));
      await open(user, "Standard deck");
      expect(screen.getByRole("button", { name: "Remove one Clown Extruder" })).toBeEnabled();
      await user.selectOptions(section(), "contraption_deck");
      expect(screen.getByRole("button", { name: "Remove one Arms Depot" })).toBeEnabled();
      await user.selectOptions(section(), "sticker_sheets");
      expect(within(screen.getByRole("list", { name: "Sticker sheets" })).getAllByRole("listitem")).toHaveLength(4);
      expect(screen.getByRole("button", { name: "Remove one Night Brushwagg Ringmaster" })).toBeEnabled();
    });

    it("removes the selected imported occurrence even when its catalogue fails, then refills an empty section", async () => {
      const user = userEvent.setup();
      seed("Imported", {
        attraction_deck: ["Clown Extruder", "Balloon Stand", "Clown Extruder", "Unknown attraction"],
        contraption_deck: ["Arms Depot"],
      });
      const lookup = vi.spyOn(engineRuntime, "searchCards").mockRejectedValueOnce(new Error("offline"))
        .mockResolvedValueOnce(catalogue()).mockResolvedValue(catalogue("Clown Extruder"));
      render(builder("Imported"));
      await open(user, "Imported");
      await screen.findByText("Search failed");
      expect(add()).toBeDisabled();
      const duplicates = screen.getAllByRole("button", { name: "Remove one Clown Extruder" });
      expect(duplicates).toHaveLength(2);
      await user.click(duplicates[1]);
      await user.click(screen.getByRole("button", { name: "Remove one Unknown attraction" }));
      await save(user);
      await waitFor(() => expect(stored("Imported")).toMatchObject({
        attraction_deck: ["Clown Extruder", "Balloon Stand"], contraption_deck: ["Arms Depot"],
      }));
      await user.click(screen.getByRole("button", { name: "Remove one Clown Extruder" }));
      await user.click(screen.getByRole("button", { name: "Remove one Balloon Stand" }));
      expect(screen.getByText("Empty")).toBeInTheDocument();
      await user.selectOptions(section(), "contraption_deck");
      expect(lookup).toHaveBeenCalledWith({ type: "Contraption" });
      expect(add()).toBeDisabled();
      expect(screen.getByRole("button", { name: "Remove one Arms Depot" })).toBeEnabled();
      await user.selectOptions(section(), "attraction_deck");
      await choose(user, "Clown Extruder");
      await save(user);
      await waitFor(() => expect(stored("Imported").attraction_deck).toEqual(["Clown Extruder"]));
    });

    it("ignores a late subtype result and offers the entire active catalogue on the mobile stack", async () => {
      const user = userEvent.setup();
      vi.mocked(useIsMobile).mockReturnValue(true);
      seed("Mobile", { attraction_deck: ["Balloon Stand"], sticker_sheets: ["Notorious Sliver War"] });
      let release!: (result: ReturnType<typeof catalogue>) => void;
      const lookup = vi.spyOn(engineRuntime, "searchCards")
        .mockReturnValueOnce(new Promise((resolve) => { release = resolve; }))
        .mockResolvedValueOnce({ ...catalogue("Accessories to Murder"), total: 2 })
        .mockResolvedValueOnce(catalogue("Accessories to Murder", "Arms Depot"));
      render(builder("Mobile"));
      await user.click(screen.getByRole("tab", { name: /deck/i }));
      await user.click(screen.getByRole("button", { name: "Stack view" }));
      await open(user, "Mobile");
      expect(screen.getByRole("button", { name: "Remove one Balloon Stand" })).toBeEnabled();
      await user.selectOptions(section(), "contraption_deck");
      await screen.findByRole("option", { name: "Arms Depot" });
      await act(async () => release(catalogue("Clown Extruder")));
      expect(screen.queryByRole("option", { name: "Clown Extruder" })).not.toBeInTheDocument();
      await choose(user, "Arms Depot");
      expect(lookup.mock.calls).toEqual([[{ type: "Attraction" }], [{ type: "Contraption" }], [{ type: "Contraption", limit: 2 }]]);
      await save(user);
      await waitFor(() => expect(stored("Mobile")).toMatchObject({
        attraction_deck: ["Balloon Stand"], contraption_deck: ["Arms Depot"], sticker_sheets: ["Notorious Sliver War"],
      }));
    });

    it("shows the newly loaded deck during a pending lookup and edits it only on Add", async () => {
      const user = userEvent.setup();
      seed("First", { attraction_deck: ["Balloon Stand"] });
      seed("Legacy");
      let release!: (result: ReturnType<typeof catalogue>) => void;
      vi.spyOn(engineRuntime, "searchCards").mockReturnValueOnce(new Promise((resolve) => { release = resolve; }));
      const view = render(builder("First"));
      await open(user, "First");
      expect(screen.getByRole("button", { name: "Remove one Balloon Stand" })).toBeEnabled();
      view.rerender(builder("Legacy"));
      await waitFor(() => expect(screen.getByRole("textbox", { name: "Deck name" })).toHaveValue("Legacy"));
      expect(screen.getByText("Empty")).toBeInTheDocument();
      await act(async () => release(catalogue("Clown Extruder")));
      await screen.findByRole("option", { name: "Clown Extruder" });
      expect(add()).toBeDisabled();
      expect(screen.getByText("Empty")).toBeInTheDocument();
      expect(stored("Legacy")).toEqual(ordinary);
      await choose(user, "Clown Extruder");
      await save(user);
      await waitFor(() => expect(stored("Legacy").attraction_deck).toEqual(["Clown Extruder"]));
      expect(stored("First").attraction_deck).toEqual(["Balloon Stand"]);
    });
  });

  it("saves and reopens a partial supplementary registration and clears it when loading a legacy deck", async () => {
    const user = userEvent.setup();
    const registration = {
      attraction_deck: ["Clown Extruder", "Clown Extruder"], contraption_deck: ["Arms Depot"],
      sticker_sheets: ["Playable Delusionary Hydra", "Notorious Sliver War"],
    };
    localStorage.setItem(STORAGE_KEY_PREFIX + "Registered", JSON.stringify({
      main: [{ name: "Island", count: 1 }], sideboard: [], ...registration,
    }));
    localStorage.setItem(STORAGE_KEY_PREFIX + "Legacy", JSON.stringify({
      main: [{ name: "Forest", count: 1 }], sideboard: [],
    }));
    const builder = (name: string) => <DeckBuilder
      format="Standard" onFormatChange={vi.fn()} initialDeckName={name}
      searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
      onSearchFiltersChange={vi.fn()} onResetSearch={vi.fn()}
    />;
    const { rerender } = render(builder("Registered"));
    const input = await screen.findByRole("textbox", { name: "Deck name" });
    const saveAs = async (name: string) => {
      await user.clear(input);
      await user.type(input, name);
      await user.click(screen.getByRole("button", { name: /^(Save|Saved ✓)$/ }));
      await waitFor(() => expect(localStorage.getItem(STORAGE_KEY_PREFIX + name)).not.toBeNull());
      return JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + name)!);
    };
    await waitFor(() => expect(input).toHaveValue("Registered"));
    expect(await saveAs("Saved registration")).toMatchObject(registration);
    rerender(builder("Legacy"));
    await waitFor(() => expect(input).toHaveValue("Legacy"));
    rerender(builder("Saved registration"));
    await waitFor(() => expect(input).toHaveValue("Saved registration"));
    expect(await saveAs("Reopened registration")).toMatchObject(registration);
    rerender(builder("Legacy"));
    await waitFor(() => expect(input).toHaveValue("Legacy"));
    const legacy = await saveAs("Saved legacy");
    expect(legacy.main).toEqual([{ name: "Forest", count: 1 }]);
    for (const key of Object.keys(registration)) expect(legacy[key] ?? []).toEqual([]);
  });

  it("persists a signature spell only when saving as Oathbreaker", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Oath Deck",
      JSON.stringify({
        main: [{ name: "Lightning Bolt", count: 1 }],
        sideboard: [],
        commander: ["The Oathbreaker"],
        signature_spell: ["Lightning Bolt"],
        format: "Oathbreaker",
      }),
    );
    const props = {
      onFormatChange: vi.fn(),
      initialDeckName: "Oath Deck",
      searchFilters: { text: "", colors: [], type: "", sets: [], browseFormat: "all" as const },
      onSearchFiltersChange: vi.fn(),
      onResetSearch: vi.fn(),
    };

    const { rerender } = render(<DeckBuilder format="Oathbreaker" {...props} />);

    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Oath Deck"));
    await user.click(screen.getByRole("button", { name: /^(Save|Saved ✓)$/ }));
    await waitFor(() => {
      const persisted = JSON.parse(
        localStorage.getItem(STORAGE_KEY_PREFIX + "Oath Deck") ?? "{}",
      );
      expect(persisted.signature_spell).toEqual(["Lightning Bolt"]);
    });

    rerender(<DeckBuilder format="Modern" {...props} />);
    await user.click(screen.getByRole("button", { name: /^(Save|Saved ✓)$/ }));
    await waitFor(() => {
      const persisted = JSON.parse(
        localStorage.getItem(STORAGE_KEY_PREFIX + "Oath Deck") ?? "{}",
      );
      expect("signature_spell" in persisted).toBe(false);
    });
  });

  describe("deck export", () => {
    const renderCommanderDeck = async () => {
      localStorage.setItem(
        STORAGE_KEY_PREFIX + "Export Deck",
        JSON.stringify({
          main: [
            { name: "Lightning Bolt", count: 4 },
            { name: "Forest", count: 20 },
          ],
          sideboard: [],
          commander: ["Atraxa, Praetors' Voice"],
          format: "Commander",
        }),
      );
      render(
        <DeckBuilder
          format="Commander"
          onFormatChange={vi.fn()}
          initialDeckName="Export Deck"
          searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
          onSearchFiltersChange={vi.fn()}
          onResetSearch={vi.fn()}
        />,
      );
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("Export Deck"));
    };

    it("exports the deck from the stack view", async () => {
      const user = userEvent.setup();
      await renderCommanderDeck();

      await user.click(screen.getByRole("button", { name: "Stack view" }));
      expect(screen.getByText("Deck Stack")).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "Export deck" }));

      const dialog = await screen.findByRole("dialog", { name: "Export Deck" });
      const exported = (within(dialog).getByRole("textbox") as HTMLTextAreaElement).value;
      expect(exported).toContain("[Main]\n4 Lightning Bolt");
    });

    it("exports the deck with its commander from the list view", async () => {
      const user = userEvent.setup();
      await renderCommanderDeck();

      expect(screen.getByText("Deck List")).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "Export deck" }));

      const dialog = await screen.findByRole("dialog", { name: "Export Deck" });
      expect(within(dialog).getByRole("textbox")).toHaveValue(
        "[Commander]\n1 Atraxa, Praetors' Voice\n[Main]\n4 Lightning Bolt\n20 Forest\n",
      );
    });
  });

  it("does not restore Two-Headed Giant as a persisted deck-builder format", async () => {
    const onFormatChange = vi.fn();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Team Deck",
      JSON.stringify({
        main: [{ name: "Lightning Bolt", count: 4 }],
        sideboard: [],
        format: "TwoHeadedGiant",
      }),
    );

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={onFormatChange}
        initialDeckName="Team Deck"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    await waitFor(() =>
      expect(screen.getByRole("textbox", { name: "Deck name" })).toHaveValue("Team Deck"),
    );
    expect(onFormatChange).not.toHaveBeenCalled();
  });

  it("preserves folder and star membership across a rename", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Old Deck",
      JSON.stringify({
        main: [{ name: "Lightning Bolt", count: 4 }],
        sideboard: [],
        format: "Standard",
      }),
    );
    localStorage.setItem(ACTIVE_DECK_KEY, "Old Deck");
    const folder = createFolder(testSavedDeckTxn, "Aggro")!;
    setDeckFolder(testSavedDeckTxn, "Old Deck", folder.id);
    toggleDeckStar(testSavedDeckTxn, "Old Deck");

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Old Deck"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Old Deck"));
    await user.clear(nameInput);
    await user.type(nameInput, "Renamed Deck");
    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Renamed Deck")).not.toBeNull(),
    );
    // Organization follows the deck to its new name; the old entry is gone.
    const meta = getDeckMeta("Renamed Deck");
    expect(meta?.folderId).toBe(folder.id);
    expect(meta?.starred).toBe(true);
    expect(getDeckMeta("Old Deck")).toBeNull();
  });

  it("makes an edited autosave a user deck, freeing its slot for the next autosave", async () => {
    const user = userEvent.setup();
    await writeDraftAutosaveDeck(
      "Sealed",
      "[Autosave] Sealed",
      JSON.stringify({
        main: [{ name: "Lightning Bolt", count: 1 }],
        sideboard: [],
        format: "Limited",
      }),
    );

    render(
      <DeckBuilder
        format="Limited"
        onFormatChange={vi.fn()}
        initialDeckName="[Autosave] Sealed"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("[Autosave] Sealed"));
    await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));
    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(getDeckMeta("[Autosave] Sealed")?.autosaveSlot).toBeUndefined());
    const persisted = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "[Autosave] Sealed") ?? "{}");
    expect(persisted.main).toEqual([]);

    const nextAutosaveResult = await writeDraftAutosaveDeck("Sealed", "[Autosave] Sealed", "fresh-autosave-data");
    expect(nextAutosaveResult).toEqual({ status: "committed", value: "[Autosave] Sealed (2)" });
    // The user's edit at the original name is untouched by the new autosave.
    expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "[Autosave] Sealed") ?? "{}").main).toEqual([]);
  });

  it("makes a renamed autosave a user deck, carrying its folder", async () => {
    const user = userEvent.setup();
    await writeDraftAutosaveDeck(
      "Sealed",
      "[Autosave] Sealed",
      JSON.stringify({
        main: [{ name: "Lightning Bolt", count: 4 }],
        sideboard: [],
        format: "Limited",
      }),
    );
    const folder = createFolder(testSavedDeckTxn, "Drafts")!;
    setDeckFolder(testSavedDeckTxn, "[Autosave] Sealed", folder.id);

    render(
      <DeckBuilder
        format="Limited"
        onFormatChange={vi.fn()}
        initialDeckName="[Autosave] Sealed"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("[Autosave] Sealed"));
    await user.clear(nameInput);
    await user.type(nameInput, "My Sealed");
    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(localStorage.getItem(STORAGE_KEY_PREFIX + "My Sealed")).not.toBeNull());
    const meta = getDeckMeta("My Sealed");
    expect(meta?.autosaveSlot).toBeUndefined();
    expect(meta?.folderId).toBe(folder.id);
  });

  it("claims an autosave's name for a fresh deck saved under it", async () => {
    const user = userEvent.setup();
    await writeDraftAutosaveDeck(
      "Sealed",
      "[Autosave] Sealed",
      JSON.stringify({
        main: [{ name: "Lightning Bolt", count: 4 }],
        sideboard: [],
        format: "Limited",
      }),
    );

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    // user-event's `type` treats `[`/`]` as special-key syntax; `{[}`/`{]}` type the literal characters.
    await user.type(nameInput, "{[}Autosave{]} Sealed");
    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(getDeckMeta("[Autosave] Sealed")?.autosaveSlot).toBeUndefined());
  });

  it("warns about unsaved changes when leaving after an edit", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Dirty Deck",
      JSON.stringify({
        main: [{ name: "Forest", count: 10 }],
        sideboard: [],
        format: "Standard",
      }),
    );

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Dirty Deck"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Dirty Deck"));

    // A freshly loaded deck is clean — no confirmation owed yet. Make an edit.
    await user.click(screen.getByRole("button", { name: "remove-Forest" }));

    // Leaving now must prompt to save.
    await user.click(screen.getByRole("button", { name: /Menu/ }));
    expect(await screen.findByRole("button", { name: "Discard" })).toBeInTheDocument();

    // Cancel keeps you in the editor.
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("button", { name: "Discard" })).not.toBeInTheDocument();
  });

  it("loading another deck while a save is pending on the lock keeps both decks intact", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck A",
      JSON.stringify({ main: [{ name: "Lightning Bolt", count: 4 }], sideboard: [], format: "Standard" }),
    );
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck B",
      JSON.stringify({ main: [{ name: "Counterspell", count: 4 }], sideboard: [], format: "Standard" }),
    );

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Deck A"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Deck A"));
    await user.click(screen.getByRole("button", { name: "remove-Lightning Bolt" }));

    let releaseHolder!: () => void;
    const held = new Promise<void>((resolve) => {
      releaseHolder = resolve;
    });
    const holder = withSavedDeckLibrary(() => held);
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(1);
    });

    await user.click(screen.getByRole("button", { name: "Save" }));
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(1);
    });

    // Load Deck B while Deck A's save is still queued behind the lock. The deck is dirty
    // (from the edit above), so this routes through the discard-confirmation dialog.
    await user.click(screen.getByRole("button", { name: "Load deck..." }));
    await user.click(screen.getByRole("option", { name: "Deck B" }));
    await user.click(screen.getByRole("button", { name: "Discard" }));
    await waitFor(() => expect(nameInput).toHaveValue("Deck B"));

    releaseHolder();
    await holder;
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(0);
      expect((await navigator.locks.query()).pending).toHaveLength(0);
    });

    // Deck A's save completed with the edited payload.
    const savedA = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A") ?? "{}");
    expect(savedA.main).toEqual([{ name: "Lightning Bolt", count: 3 }]);
    // Deck B's data is untouched, and the editor still shows Deck B as open — the late-arriving
    // save of Deck A must not have reverted the deck name back to "Deck A".
    const savedB = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck B") ?? "{}");
    expect(savedB.main).toEqual([{ name: "Counterspell", count: 4 }]);
    expect(nameInput).toHaveValue("Deck B");

    // Editing and saving Deck B now must not take the rename branch against a stale
    // "savedDeckRef: Deck A" — that would move Deck A's data onto Deck B and delete it.
    await user.click(await screen.findByRole("button", { name: "remove-Counterspell" }));
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck B") ?? "{}").main).toEqual([
        { name: "Counterspell", count: 3 },
      ]),
    );
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A")).not.toBeNull();
  });

  it("an edit made while a save waits for the lock keeps the deck dirty after that save completes", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Dirty Deck",
      JSON.stringify({ main: [{ name: "Forest", count: 10 }], sideboard: [], format: "Standard" }),
    );

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Dirty Deck"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Dirty Deck"));

    await user.click(screen.getByRole("button", { name: "remove-Forest" })); // payload will hold 9

    let releaseHolder!: () => void;
    const held = new Promise<void>((resolve) => {
      releaseHolder = resolve;
    });
    const holder = withSavedDeckLibrary(() => held);
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(1);
    });

    await user.click(screen.getByRole("button", { name: "Save" }));
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(1);
    });

    await user.click(await screen.findByRole("button", { name: "remove-Forest" })); // editor now holds 8

    releaseHolder();
    await holder;
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(0);
      expect((await navigator.locks.query()).pending).toHaveLength(0);
    });

    // The save completed with the payload from the first click.
    const saved = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Dirty Deck") ?? "{}");
    expect(saved.main).toEqual([{ name: "Forest", count: 9 }]);

    // The second edit landed after the save's payload was captured, so the deck is still dirty.
    await user.click(screen.getByRole("button", { name: /Menu/ }));
    expect(await screen.findByRole("button", { name: "Discard" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Cancel" }));

    // Paired positive: saving again with no contention clears dirty.
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Dirty Deck") ?? "{}").main).toEqual([
        { name: "Forest", count: 8 },
      ]),
    );
    await user.click(screen.getByRole("button", { name: /Menu/ }));
    expect(screen.queryByRole("button", { name: "Discard" })).not.toBeInTheDocument();
  });

  describe("Save & continue while its save waits", () => {
    function seedThreeDecks() {
      localStorage.setItem(
        STORAGE_KEY_PREFIX + "Deck A",
        JSON.stringify({ main: [{ name: "Alpha", count: 1 }, { name: "Beta", count: 1 }, { name: "Delta", count: 1 }], sideboard: [], format: "Standard" }),
      );
      localStorage.setItem(
        STORAGE_KEY_PREFIX + "Deck B",
        JSON.stringify({ main: [{ name: "Gamma", count: 1 }], sideboard: [], format: "Standard" }),
      );
      localStorage.setItem(
        STORAGE_KEY_PREFIX + "Deck C",
        JSON.stringify({ main: [{ name: "Omega", count: 1 }], sideboard: [], format: "Standard" }),
      );
    }
    async function mountBuilder() {
      seedThreeDecks();
      render(
        <DeckBuilder
          format="Standard"
          onFormatChange={vi.fn()}
          initialDeckName="Deck A"
          searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
          onSearchFiltersChange={vi.fn()}
          onResetSearch={vi.fn()}
        />,
      );
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("Deck A"));
      return nameInput as HTMLInputElement;
    }
    async function holdLibrary() {
      let release!: () => void;
      const held = new Promise<void>((resolve) => { release = resolve; });
      const holder = withSavedDeckLibrary(() => held);
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).held).toHaveLength(1);
      });
      return async () => {
        release();
        await holder;
        await vi.waitFor(async () => {
          const q = await navigator.locks.query();
          expect(q.held).toHaveLength(0);
          expect(q.pending).toHaveLength(0);
        });
      };
    }
    async function loadDeck(user: ReturnType<typeof userEvent.setup>, name: string) {
      await user.click(screen.getByRole("button", { name: "Load deck..." }));
      await user.click(screen.getByRole("option", { name }));
    }

    it("cancelling Save & continue while its save waits keeps the deck open and a later edit unsaved", async () => {
      const user = userEvent.setup();
      const nameInput = await mountBuilder();
      await user.click(screen.getByRole("button", { name: "remove-Beta" }));

      const release = await holdLibrary();
      await loadDeck(user, "Deck B");
      await user.click(screen.getByRole("button", { name: "Save & continue" }));
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).pending).toHaveLength(1);
      });

      await user.click(screen.getByRole("button", { name: "Cancel" }));
      await user.click(await screen.findByRole("button", { name: "remove-Delta" }));

      await release();
      await waitFor(() => expect(nameInput).toHaveValue("Deck A"));
      expect(screen.getByText("1 Alpha")).toBeInTheDocument();
      expect(screen.queryByText("1 Delta")).not.toBeInTheDocument();
      expect(screen.queryByText("1 Gamma")).not.toBeInTheDocument();
      // The save committed its pre-cancel snapshot: reach guard that the save actually ran.
      const savedA = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A") ?? "{}");
      expect(savedA.main).toEqual([{ name: "Alpha", count: 1 }, { name: "Delta", count: 1 }]);

      await user.click(screen.getByRole("button", { name: /Menu/ }));
      expect(await screen.findByRole("button", { name: "Discard" })).toBeInTheDocument();
    });

    it("Save & continue that is not cancelled loads the requested deck once its save completes (paired positive)", async () => {
      const user = userEvent.setup();
      const nameInput = await mountBuilder();
      await user.click(screen.getByRole("button", { name: "remove-Beta" }));

      const release = await holdLibrary();
      await loadDeck(user, "Deck B");
      await user.click(screen.getByRole("button", { name: "Save & continue" }));
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).pending).toHaveLength(1);
      });

      await release();
      await waitFor(() => expect(nameInput).toHaveValue("Deck B"));
      expect(screen.getByText("1 Gamma")).toBeInTheDocument();
      const savedA = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A") ?? "{}");
      expect(savedA.main).toEqual([{ name: "Alpha", count: 1 }, { name: "Delta", count: 1 }]);
    });

    it("a newer request replaces one whose Save & continue is still waiting", async () => {
      const user = userEvent.setup();
      const nameInput = await mountBuilder();
      await user.click(screen.getByRole("button", { name: "remove-Beta" }));

      const release = await holdLibrary();
      await loadDeck(user, "Deck B");
      await user.click(screen.getByRole("button", { name: "Save & continue" }));
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).pending).toHaveLength(1);
      });
      await user.click(screen.getByRole("button", { name: "Cancel" }));
      await loadDeck(user, "Deck C");

      await release();
      await waitFor(() => expect(nameInput).toHaveValue("Deck A"));
      expect(await screen.findByRole("button", { name: "Save & continue" })).toBeInTheDocument();

      await user.click(screen.getByRole("button", { name: "Save & continue" }));
      await waitFor(() => expect(nameInput).toHaveValue("Deck C"));
      expect(screen.getByText("1 Omega")).toBeInTheDocument();
    });

    it("an edit that reaches the deck while the Save & continue dialog stays open keeps the deck open", async () => {
      const user = userEvent.setup();
      const nameInput = await mountBuilder();
      await user.click(screen.getByRole("button", { name: "remove-Beta" }));

      const release = await holdLibrary();
      await loadDeck(user, "Deck B");
      await user.click(screen.getByRole("button", { name: "Save & continue" }));
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).pending).toHaveLength(1);
      });

      // The dialog does not trap focus, so a keyboard user can still edit the deck behind it.
      screen.getByRole("button", { name: "remove-Delta" }).focus();
      await user.keyboard("{Enter}");

      await release();
      expect(screen.getByRole("dialog", { name: "Unsaved changes" })).toBeInTheDocument();
      expect(nameInput).toHaveValue("Deck A");
      expect(screen.queryByText("1 Delta")).not.toBeInTheDocument();
      const savedA = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A") ?? "{}");
      expect(savedA.main).toEqual([{ name: "Alpha", count: 1 }, { name: "Delta", count: 1 }]);
    });
  });

  describe("persisted metadata edits", () => {
    // Holds the format the way DeckBuilderPage's URL does, so choosing a format re-renders the builder.
    function StatefulFormatBuilder({ initialFormat }: { initialFormat: GameFormat }) {
      const [format, setFormat] = useState<GameFormat>(initialFormat);
      return (
        <DeckBuilder
          format={format}
          onFormatChange={setFormat}
          initialDeckName="Deck A"
          searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
          onSearchFiltersChange={vi.fn()}
          onResetSearch={vi.fn()}
        />
      );
    }

    function seed(format: GameFormat, extraA: Record<string, unknown> = {}) {
      localStorage.setItem(
        STORAGE_KEY_PREFIX + "Deck A",
        JSON.stringify({
          main: [{ name: "Alpha", count: 1 }, { name: "Beta", count: 1 }],
          sideboard: [],
          format,
          ...extraA,
        }),
      );
      localStorage.setItem(
        STORAGE_KEY_PREFIX + "Deck B",
        JSON.stringify({ main: [{ name: "Gamma", count: 1 }], sideboard: [], format }),
      );
    }

    async function mount(format: GameFormat) {
      seed(format);
      render(<StatefulFormatBuilder initialFormat={format} />);
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("Deck A"));
      return nameInput as HTMLInputElement;
    }

    async function holdLibrary() {
      let release!: () => void;
      const held = new Promise<void>((resolve) => { release = resolve; });
      const holder = withSavedDeckLibrary(() => held);
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).held).toHaveLength(1);
      });
      return async () => {
        release();
        await holder;
        await vi.waitFor(async () => {
          const q = await navigator.locks.query();
          expect(q.held).toHaveLength(0);
          expect(q.pending).toHaveLength(0);
        });
      };
    }

    function storedA() {
      return JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A") ?? "{}");
    }

    async function saveAndContinueToDeckB(user: ReturnType<typeof userEvent.setup>) {
      await user.click(screen.getByRole("button", { name: "remove-Beta" }));
      const release = await holdLibrary();
      await user.click(screen.getByRole("button", { name: "Load deck..." }));
      await user.click(screen.getByRole("option", { name: "Deck B" }));
      await user.click(screen.getByRole("button", { name: "Save & continue" }));
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).pending).toHaveLength(1);
      });
      return release;
    }

    async function expectLeavePrompts(user: ReturnType<typeof userEvent.setup>, prompts: boolean) {
      await user.click(screen.getByRole("button", { name: /Menu/ }));
      if (prompts) {
        expect(await screen.findByRole("button", { name: "Discard" })).toBeInTheDocument();
        expect(navigateMock).not.toHaveBeenCalled();
        await user.click(screen.getByRole("button", { name: "Cancel" }));
      } else {
        expect(screen.queryByRole("button", { name: "Discard" })).not.toBeInTheDocument();
        expect(navigateMock).toHaveBeenCalled();
      }
    }

    it("a rename typed behind the Save & continue dialog while its save waits keeps the renamed deck open", async () => {
      const user = userEvent.setup();
      const nameInput = await mount("Standard");
      const release = await saveAndContinueToDeckB(user);

      // The dialog does not trap focus, so a keyboard user can still edit the deck behind it.
      nameInput.focus();
      nameInput.setSelectionRange(0, nameInput.value.length);
      await user.keyboard("Deck Renamed");

      await release();
      expect(screen.getByRole("dialog", { name: "Unsaved changes" })).toBeInTheDocument();
      expect(nameInput).toHaveValue("Deck Renamed");
      expect(screen.queryByText("1 Gamma")).not.toBeInTheDocument();
      expect(storedA().main).toEqual([{ name: "Alpha", count: 1 }]);
    });

    it("a format chosen behind the Save & continue dialog while its save waits keeps the deck open in that format", async () => {
      const user = userEvent.setup();
      const nameInput = await mount("Standard");
      const release = await saveAndContinueToDeckB(user);

      screen.getByRole("button", { name: "Format" }).focus();
      await user.keyboard("{Enter}");
      const modernOption = await screen.findByRole("option", { name: "Modern" });
      modernOption.focus();
      await user.keyboard("{Enter}");

      await release();
      expect(screen.getByRole("dialog", { name: "Unsaved changes" })).toBeInTheDocument();
      expect(nameInput).toHaveValue("Deck A");
      expect(screen.getByRole("button", { name: "Format" })).toHaveTextContent("Modern");
      const stored = storedA();
      expect(stored.main).toEqual([{ name: "Alpha", count: 1 }]);
      expect(stored.format).toBe("Standard");
    });

    it("a bracket chosen behind the Save & continue dialog while its save waits keeps the deck open with that bracket", async () => {
      const user = userEvent.setup();
      const nameInput = await mount("Commander");
      const release = await saveAndContinueToDeckB(user);

      const clashButton = await screen.findByRole("button", { name: "3 Clash" });
      clashButton.focus();
      await user.keyboard("{Enter}");

      await release();
      expect(screen.getByRole("dialog", { name: "Unsaved changes" })).toBeInTheDocument();
      expect(nameInput).toHaveValue("Deck A");
      expect(await screen.findByRole("button", { name: "3 Clash" })).toHaveAttribute("aria-pressed", "true");
      const stored = storedA();
      expect(stored.main).toEqual([{ name: "Alpha", count: 1 }]);
      expect(stored.bracket).toBeUndefined();
    });

    it("Save & continue with no metadata change loads the requested deck once its save completes", async () => {
      const user = userEvent.setup();
      const nameInput = await mount("Standard");
      const release = await saveAndContinueToDeckB(user);

      await release();
      await waitFor(() => expect(nameInput).toHaveValue("Deck B"));
      expect(screen.getByText("1 Gamma")).toBeInTheDocument();
      expect(storedA().main).toEqual([{ name: "Alpha", count: 1 }]);
    });

    it("an ordinary Save that completes after a rename leaves the renamed deck unsaved", async () => {
      const user = userEvent.setup();
      const nameInput = await mount("Standard");
      await user.click(screen.getByRole("button", { name: "remove-Beta" }));
      const release = await holdLibrary();
      await user.click(screen.getByRole("button", { name: "Save" }));
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).pending).toHaveLength(1);
      });

      nameInput.focus();
      nameInput.setSelectionRange(0, nameInput.value.length);
      await user.keyboard("Deck Renamed");

      await release();
      await waitFor(() => expect(storedA().main).toEqual([{ name: "Alpha", count: 1 }]));
      expect(screen.getByRole("button", { name: "Save" })).toBeInTheDocument();
      await expectLeavePrompts(user, true);
    });

    it("renaming the deck marks it unsaved", async () => {
      const user = userEvent.setup();
      await mount("Standard");
      const nameInput = screen.getByRole("textbox", { name: "Deck name" });
      await user.clear(nameInput);
      await user.type(nameInput, "Deck Renamed");
      await expectLeavePrompts(user, true);
    });

    it("choosing another format marks the deck unsaved", async () => {
      const user = userEvent.setup();
      await mount("Standard");
      await user.click(screen.getByRole("button", { name: "Format" }));
      await user.click(await screen.findByRole("option", { name: "Modern" }));
      await expectLeavePrompts(user, true);
    });

    it("choosing another bracket marks the deck unsaved", async () => {
      const user = userEvent.setup();
      await mount("Commander");
      await user.click(await screen.findByRole("button", { name: "3 Clash" }));
      await expectLeavePrompts(user, true);
    });

    it("choosing the format already selected leaves the deck saved", async () => {
      const user = userEvent.setup();
      await mount("Standard");
      await user.click(screen.getByRole("button", { name: "Format" }));
      await user.click(await screen.findByRole("option", { name: "Standard" }));
      await expectLeavePrompts(user, false);
    });

    it("choosing the bracket already selected leaves the deck saved", async () => {
      const user = userEvent.setup();
      await mount("Commander");
      const unratedButton = await screen.findByRole("button", { name: "Unrated" });
      expect(unratedButton).toHaveAttribute("aria-pressed", "true");
      await user.click(unratedButton);
      await expectLeavePrompts(user, false);
    });

    it("loading a saved deck whose format and bracket differ from the editor's leaves it saved", async () => {
      const user = userEvent.setup();
      seed("Commander", { bracket: 3 });
      render(<StatefulFormatBuilder initialFormat="Standard" />);
      await waitFor(() => expect(screen.getByRole("button", { name: "Format" })).toHaveTextContent("Commander"));
      await waitFor(() =>
        expect(screen.getByRole("button", { name: "3 Clash" })).toHaveAttribute("aria-pressed", "true"),
      );
      await expectLeavePrompts(user, false);
    });
  });

  describe("cross-tab saved-deck transactions", () => {
    const AUTOSAVE_V2 = JSON.stringify({
      main: [{ name: "Mountain", count: 2 }],
      sideboard: [],
      format: "Limited",
    });

    afterEach(() => {
      setSavedDeckTxnGateForTests(null);
      setSavedDeckTxnLockWaitForTests(Number.POSITIVE_INFINITY);
    });

    it("a manual save refused while the autosave holds the ownership transition writes nothing, stays dirty, and saves over the autosave once the user chooses to", async () => {
      const user = userEvent.setup();
      await seedAutosave();

      render(
        <DeckBuilder
          format="Limited"
          onFormatChange={vi.fn()}
          initialDeckName="[Autosave] Sealed"
          searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
          onSearchFiltersChange={vi.fn()}
          onResetSearch={vi.fn()}
        />,
      );
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("[Autosave] Sealed"));

      let reachedResolve!: () => void;
      const reached = new Promise<void>((resolve) => {
        reachedResolve = resolve;
      });
      let releaseGate!: () => void;
      const gateHeld = new Promise<void>((resolve) => {
        releaseGate = resolve;
      });
      setSavedDeckTxnGateForTests((phase) => {
        if (phase === "draft-autosave-after-owner-selection") {
          reachedResolve();
          return gateHeld;
        }
      });

      const autosave = writeDraftAutosaveDeck("Sealed", "[Autosave] Sealed", AUTOSAVE_V2);
      await reached;

      await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));
      setSavedDeckTxnLockWaitForTests(50);
      await user.click(screen.getByRole("button", { name: "Save" }));

      await vi.waitFor(() => {
        expect(useAppNotificationStore.getState().notification).toEqual({
          title: "Couldn't save deck",
          description: "Another Phase tab is busy. Close other Phase tabs and try again.",
        });
      });

      const stillHeld = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "[Autosave] Sealed") ?? "{}");
      expect(stillHeld.main).toEqual([{ name: "Lightning Bolt", count: 1 }]);
      expect(getDeckMeta("[Autosave] Sealed")?.autosaveSlot).toBe("Sealed");

      await user.click(screen.getByRole("button", { name: /Menu/ }));
      expect(await screen.findByRole("button", { name: "Discard" })).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "Cancel" }));

      setSavedDeckTxnLockWaitForTests(Number.POSITIVE_INFINITY);
      releaseGate();
      await expect(autosave).resolves.toEqual({ status: "committed", value: "[Autosave] Sealed" });
      const autosaved = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "[Autosave] Sealed") ?? "{}");
      expect(autosaved.main).toEqual([{ name: "Mountain", count: 2 }]);
      expect(getDeckMeta("[Autosave] Sealed")?.autosaveSlot).toBe("Sealed");

      await user.click(screen.getByRole("button", { name: "Save" }));
      await screen.findByRole("dialog", { name: "Deck changed elsewhere" });
      const afterRetry = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "[Autosave] Sealed") ?? "{}");
      expect(afterRetry.main).toEqual([{ name: "Mountain", count: 2 }]);
      await user.click(screen.getByRole("button", { name: "Save my version" }));
      await waitFor(() => {
        const stored = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "[Autosave] Sealed") ?? "{}");
        expect(stored.main).toEqual([]);
      });
      expect(getDeckMeta("[Autosave] Sealed")?.autosaveSlot).toBeUndefined();
      await vi.waitFor(() => {
        expect(useAppNotificationStore.getState().notification?.title).toBe("Deck saved");
      });
    });

    it("Save & continue refused by a busy library keeps the dialog open and the edits in place", async () => {
      const user = userEvent.setup();
      localStorage.setItem(
        STORAGE_KEY_PREFIX + "Deck A",
        JSON.stringify({ main: [{ name: "Lightning Bolt", count: 4 }], sideboard: [], format: "Standard" }),
      );
      localStorage.setItem(
        STORAGE_KEY_PREFIX + "Deck B",
        JSON.stringify({ main: [{ name: "Counterspell", count: 4 }], sideboard: [], format: "Standard" }),
      );

      render(
        <DeckBuilder
          format="Standard"
          onFormatChange={vi.fn()}
          initialDeckName="Deck A"
          searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
          onSearchFiltersChange={vi.fn()}
          onResetSearch={vi.fn()}
        />,
      );
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("Deck A"));
      await user.click(screen.getByRole("button", { name: "remove-Lightning Bolt" }));

      let releaseHolder!: () => void;
      const held = new Promise<void>((resolve) => {
        releaseHolder = resolve;
      });
      const holder = withSavedDeckLibrary(() => held);
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).held).toHaveLength(1);
      });

      setSavedDeckTxnLockWaitForTests(50);
      await user.click(screen.getByRole("button", { name: "Load deck..." }));
      await user.click(screen.getByRole("option", { name: "Deck B" }));
      await user.click(screen.getByRole("button", { name: "Save & continue" }));

      await vi.waitFor(() => {
        expect(useAppNotificationStore.getState().notification?.title).toBe("Couldn't save deck");
      });
      expect(nameInput).toHaveValue("Deck A");
      expect(await screen.findByRole("button", { name: "Discard" })).toBeInTheDocument();
      const savedA = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A") ?? "{}");
      expect(savedA.main).toEqual([{ name: "Lightning Bolt", count: 4 }]);

      setSavedDeckTxnLockWaitForTests(Number.POSITIVE_INFINITY);
      releaseHolder();
      await holder;
    });

    it("Clone refused by a busy library writes no copy and leaves the editor alone", async () => {
      const user = userEvent.setup();
      localStorage.setItem(
        STORAGE_KEY_PREFIX + "Deck A",
        JSON.stringify({ main: [{ name: "Lightning Bolt", count: 4 }], sideboard: [], format: "Standard" }),
      );

      render(
        <DeckBuilder
          format="Standard"
          onFormatChange={vi.fn()}
          initialDeckName="Deck A"
          searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
          onSearchFiltersChange={vi.fn()}
          onResetSearch={vi.fn()}
        />,
      );
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("Deck A"));

      let releaseHolder!: () => void;
      const held = new Promise<void>((resolve) => {
        releaseHolder = resolve;
      });
      const holder = withSavedDeckLibrary(() => held);
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).held).toHaveLength(1);
      });

      setSavedDeckTxnLockWaitForTests(50);
      await user.click(screen.getByRole("button", { name: "Clone" }));

      await vi.waitFor(() => {
        expect(useAppNotificationStore.getState().notification?.title).toBe("Couldn't clone deck");
      });
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A copy")).toBeNull();
      expect(nameInput).toHaveValue("Deck A");

      setSavedDeckTxnLockWaitForTests(Number.POSITIVE_INFINITY);
      releaseHolder();
      await holder;
    });

    async function seedAutosave() {
      await writeDraftAutosaveDeck(
        "Sealed",
        "[Autosave] Sealed",
        JSON.stringify({
          main: [{ name: "Lightning Bolt", count: 1 }],
          sideboard: [],
          format: "Limited",
        }),
      );
    }

    // The maintainer's test: pause the autosave (tab A) right after it selects the deck it
    // owns, manually save the same deck in tab B, then resume the autosave and confirm the
    // manual data stays intact and unmarked.
    it("the autosave, paused after owner selection, does not clobber a manual save of the same deck", async () => {
      const user = userEvent.setup();
      await seedAutosave();

      render(
        <DeckBuilder
          format="Limited"
          onFormatChange={vi.fn()}
          initialDeckName="[Autosave] Sealed"
          searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
          onSearchFiltersChange={vi.fn()}
          onResetSearch={vi.fn()}
        />,
      );
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("[Autosave] Sealed"));

      let reachedResolve!: () => void;
      const reached = new Promise<void>((resolve) => {
        reachedResolve = resolve;
      });
      let releaseGate!: () => void;
      const gateHeld = new Promise<void>((resolve) => {
        releaseGate = resolve;
      });
      setSavedDeckTxnGateForTests((phase) => {
        if (phase === "draft-autosave-after-owner-selection") {
          reachedResolve();
          return gateHeld;
        }
      });

      const autosave = writeDraftAutosaveDeck("Sealed", "[Autosave] Sealed", AUTOSAVE_V2);
      await reached;

      await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));
      await user.click(screen.getByRole("button", { name: "Save" }));

      await vi.waitFor(async () => {
        const pending = ((await navigator.locks.query()).pending ?? []).length === 1;
        const stored = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "[Autosave] Sealed") ?? "{}");
        expect(pending || (stored.main ?? null)?.length === 0).toBe(true);
      });

      releaseGate();
      await autosave;
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).held).toHaveLength(0);
        expect((await navigator.locks.query()).pending).toHaveLength(0);
      });

      await screen.findByRole("dialog", { name: "Deck changed elsewhere" });
      const autosaved = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "[Autosave] Sealed") ?? "{}");
      expect(autosaved.main).toEqual([{ name: "Mountain", count: 2 }]);
      expect(getDeckMeta("[Autosave] Sealed")?.autosaveSlot).toBe("Sealed");
      await user.click(screen.getByRole("button", { name: "Save my version" }));
      await waitFor(() => {
        const persisted = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "[Autosave] Sealed") ?? "{}");
        expect(persisted.main).toEqual([]);
      });
      expect(getDeckMeta("[Autosave] Sealed")?.autosaveSlot).toBeUndefined();
      await expect(autosave).resolves.toEqual({ status: "committed", value: "[Autosave] Sealed" });
    });

    // The mirror: pause the manual save (tab B) right after its data write, let the autosave
    // (tab A) run to completion, then resume the manual save.
    it("a manual save, paused after its data write, does not lose to a concurrent autosave", async () => {
      const user = userEvent.setup();
      await seedAutosave();

      render(
        <DeckBuilder
          format="Limited"
          onFormatChange={vi.fn()}
          initialDeckName="[Autosave] Sealed"
          searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
          onSearchFiltersChange={vi.fn()}
          onResetSearch={vi.fn()}
        />,
      );
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("[Autosave] Sealed"));
      await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));

      let reachedResolve!: () => void;
      const reached = new Promise<void>((resolve) => {
        reachedResolve = resolve;
      });
      let releaseGate!: () => void;
      const gateHeld = new Promise<void>((resolve) => {
        releaseGate = resolve;
      });
      setSavedDeckTxnGateForTests((phase) => {
        if (phase === "builder-save-after-data-write") {
          reachedResolve();
          return gateHeld;
        }
      });

      await user.click(screen.getByRole("button", { name: "Save" }));
      await reached;

      const autosave = writeDraftAutosaveDeck("Sealed", "[Autosave] Sealed", AUTOSAVE_V2);
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).pending).toHaveLength(1);
      });

      releaseGate();
      await autosave;
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).held).toHaveLength(0);
        expect((await navigator.locks.query()).pending).toHaveLength(0);
      });

      const manual = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "[Autosave] Sealed") ?? "{}");
      expect(manual.main).toEqual([]);
      expect(getDeckMeta("[Autosave] Sealed")?.autosaveSlot).toBeUndefined();
      await expect(autosave).resolves.toEqual({ status: "committed", value: "[Autosave] Sealed (2)" });
      expect(getDeckMeta("[Autosave] Sealed (2)")?.autosaveSlot).toBe("Sealed");
    });

    // Rename: the manual rename is paused after the move and data write, and the autosave
    // arrives while it waits.
    it("a manual rename, paused after its data write, is not overtaken by a concurrent autosave", async () => {
      const user = userEvent.setup();
      await seedAutosave();

      render(
        <DeckBuilder
          format="Limited"
          onFormatChange={vi.fn()}
          initialDeckName="[Autosave] Sealed"
          searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
          onSearchFiltersChange={vi.fn()}
          onResetSearch={vi.fn()}
        />,
      );
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("[Autosave] Sealed"));
      await user.clear(nameInput);
      await user.type(nameInput, "My Sealed");

      let reachedResolve!: () => void;
      const reached = new Promise<void>((resolve) => {
        reachedResolve = resolve;
      });
      let releaseGate!: () => void;
      const gateHeld = new Promise<void>((resolve) => {
        releaseGate = resolve;
      });
      setSavedDeckTxnGateForTests((phase) => {
        if (phase === "builder-save-after-data-write") {
          reachedResolve();
          return gateHeld;
        }
      });

      await user.click(screen.getByRole("button", { name: "Save" }));
      await reached;

      const autosave = writeDraftAutosaveDeck("Sealed", "[Autosave] Sealed", AUTOSAVE_V2);
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).pending).toHaveLength(1);
      });

      releaseGate();
      await autosave;
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).held).toHaveLength(0);
        expect((await navigator.locks.query()).pending).toHaveLength(0);
      });

      const renamed = localStorage.getItem(STORAGE_KEY_PREFIX + "My Sealed");
      expect(renamed).not.toBeNull();
      expect(JSON.parse(renamed ?? "{}").main).toEqual([{ name: "Lightning Bolt", count: 1 }]);
      expect(getDeckMeta("My Sealed")?.autosaveSlot).toBeUndefined();

      const autosaved = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "[Autosave] Sealed") ?? "{}");
      expect(autosaved.main).toEqual([{ name: "Mountain", count: 2 }]);
      expect(getDeckMeta("[Autosave] Sealed")?.autosaveSlot).toBe("Sealed");
      await expect(autosave).resolves.toEqual({ status: "committed", value: "[Autosave] Sealed" });
    });

    const CHANGED = {
      title: "Couldn't save deck",
      description: "This deck changed before your action ran, so nothing was changed. Check the deck and try again.",
    };
    const CONFLICT = "Deck changed elsewhere";
    const otherTab = JSON.stringify({ main: [{ name: "Mountain", count: 60 }], sideboard: [] });

    function mountP(extra?: () => void) {
      localStorage.setItem(
        STORAGE_KEY_PREFIX + "P",
        JSON.stringify({ main: [{ name: "Lightning Bolt", count: 4 }], sideboard: [], format: "Standard" }),
      );
      extra?.();
      render(
        <DeckBuilder
          format="Standard"
          onFormatChange={vi.fn()}
          initialDeckName="P"
          searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
          onSearchFiltersChange={vi.fn()}
          onResetSearch={vi.fn()}
        />,
      );
    }

    // Removes one Lightning Bolt from P, then Saves while another writer holds the lock and replaces P.
    async function saveRacingOtherWriter(user: ReturnType<typeof userEvent.setup>, whileWaiting?: () => Promise<void>) {
      await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));
      let release!: () => void;
      const held = new Promise<void>((resolve) => {
        release = resolve;
      });
      const holder = withSavedDeckLibrary(async (txn) => {
        await held;
        writeSavedDeckData(txn, "P", otherTab);
      });
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).held).toHaveLength(1);
      });
      await user.click(screen.getByRole("button", { name: "Save" }));
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).pending).toHaveLength(1);
      });
      await whileWaiting?.();
      release();
      await holder;
    }

    it("a same-name save queued behind another tab's write to the open deck is refused and leaves that write", async () => {
      const user = userEvent.setup();
      mountP();
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("P"));
      await saveRacingOtherWriter(user);

      const dialog = await screen.findByRole("dialog", { name: CONFLICT });
      expect(dialog).toHaveTextContent('"P" was changed somewhere else');
      expect(useAppNotificationStore.getState().notification).toBeNull();
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P")).toBe(otherTab);
      // The refused write leaves the edit in the editor, not just in storage.
      expect(screen.getByText("3 Lightning Bolt")).toBeInTheDocument();
    });

    it("an ordinary second save after another tab's write replaced the deck is refused again and leaves that write", async () => {
      const user = userEvent.setup();
      mountP();
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("P"));
      await saveRacingOtherWriter(user);
      await screen.findByRole("dialog", { name: CONFLICT });
      await user.click(screen.getByRole("button", { name: "Cancel" }));
      await waitFor(() => expect(screen.queryByRole("dialog", { name: CONFLICT })).toBeNull());

      await user.click(screen.getByRole("button", { name: /^(Save|Saved ✓)$/ }));
      await screen.findByRole("dialog", { name: CONFLICT });
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P")).toBe(otherTab);
      expect(screen.getByText("3 Lightning Bolt")).toBeInTheDocument();
    });

    it("choosing Save my version after another tab's write replaced the deck writes the editor's deck", async () => {
      const user = userEvent.setup();
      mountP();
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("P"));
      await saveRacingOtherWriter(user);
      await screen.findByRole("dialog", { name: CONFLICT });
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P")).toBe(otherTab);

      await user.click(screen.getByRole("button", { name: "Save my version" }));
      await vi.waitFor(() => expect(useAppNotificationStore.getState().notification?.title).toBe("Deck saved"));
      const stored = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "P") ?? "{}");
      expect(stored.main).toEqual([{ name: "Lightning Bolt", count: 3 }]);
    });

    it("choosing Load saved version after another tab's write replaced the deck opens that write, and a Save then writes", async () => {
      const user = userEvent.setup();
      mountP();
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("P"));
      await saveRacingOtherWriter(user);
      await screen.findByRole("dialog", { name: CONFLICT });

      await user.click(screen.getByRole("button", { name: "Load saved version" }));
      expect(await screen.findByText("60 Mountain")).toBeInTheDocument();
      expect(screen.queryByText("3 Lightning Bolt")).toBeNull();

      await user.click(screen.getByRole("button", { name: "remove-Mountain" }));
      await user.click(screen.getByRole("button", { name: /^(Save|Saved ✓)$/ }));
      await vi.waitFor(() => expect(useAppNotificationStore.getState().notification?.title).toBe("Deck saved"));
      const stored = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "P") ?? "{}");
      expect(stored.main).toEqual([{ name: "Mountain", count: 59 }]);
    });

    it("a same-name save after the open deck was deleted elsewhere is refused, and an ordinary retry does not recreate it", async () => {
      const user = userEvent.setup();
      mountP();
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("P"));

      await withSavedDeckLibrary((txn) => removeSavedDeckData(txn, "P"));
      await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));
      await user.click(screen.getByRole("button", { name: "Save" }));

      const dialog = await screen.findByRole("dialog", { name: CONFLICT });
      expect(dialog).toHaveTextContent('"P" was deleted somewhere else');
      expect(screen.queryByRole("button", { name: "Load saved version" })).toBeNull();
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P")).toBeNull();

      await user.click(screen.getByRole("button", { name: "Cancel" }));
      await user.click(screen.getByRole("button", { name: /^(Save|Saved ✓)$/ }));
      await screen.findByRole("dialog", { name: CONFLICT });
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P")).toBeNull();
    });

    it("choosing Save my version after the open deck was deleted elsewhere recreates it", async () => {
      const user = userEvent.setup();
      mountP();
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("P"));

      await withSavedDeckLibrary((txn) => removeSavedDeckData(txn, "P"));
      await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));
      await user.click(screen.getByRole("button", { name: "Save" }));
      await screen.findByRole("dialog", { name: CONFLICT });

      await user.click(screen.getByRole("button", { name: "Save my version" }));
      await vi.waitFor(() => expect(useAppNotificationStore.getState().notification?.title).toBe("Deck saved"));
      const stored = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "P") ?? "{}");
      expect(stored.main).toEqual([{ name: "Lightning Bolt", count: 3 }]);
    });

    it("a rename-Save made after a same-name refusal leaves the other writer's deck in place", async () => {
      const user = userEvent.setup();
      mountP();
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("P"));
      await saveRacingOtherWriter(user);
      await screen.findByRole("dialog", { name: CONFLICT });
      await user.click(screen.getByRole("button", { name: "Cancel" }));
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P")).toBe(otherTab);

      await user.clear(nameInput);
      await user.type(nameInput, "Q");
      await user.click(screen.getByRole("button", { name: "Save" }));
      await vi.waitFor(() => expect(useAppNotificationStore.getState().notification?.title).toBe("Deck saved"));

      // The rename must not move or overwrite the other writer's deck at the old name.
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P")).toBe(otherTab);
      const atQ = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Q") ?? "{}");
      expect(atQ.main).toEqual([{ name: "Lightning Bolt", count: 3 }]);
    });

    it("Save my version after the name was changed while the refused save waited saves under that name and leaves the other writer's deck", async () => {
      const user = userEvent.setup();
      mountP();
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("P"));
      await saveRacingOtherWriter(user, async () => {
        await user.clear(nameInput);
        await user.type(nameInput, "Q");
      });
      await screen.findByRole("dialog", { name: CONFLICT });
      expect(nameInput).toHaveValue("Q");

      await user.click(screen.getByRole("button", { name: "Save my version" }));
      await vi.waitFor(() => expect(useAppNotificationStore.getState().notification?.title).toBe("Deck saved"));
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P")).toBe(otherTab);
      const atQ = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Q") ?? "{}");
      expect(atQ.main).toEqual([{ name: "Lightning Bolt", count: 3 }]);
    });

    it("a same-name refusal on P, after a Load moved the editor to D, does not blunt D's own change detection", async () => {
      const user = userEvent.setup();
      mountP(() =>
        localStorage.setItem(
          STORAGE_KEY_PREFIX + "D",
          JSON.stringify({ main: [{ name: "Counterspell", count: 4 }], sideboard: [], format: "Standard" }),
        ),
      );
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("P"));
      await saveRacingOtherWriter(user, async () => {
        await user.click(screen.getByRole("button", { name: "Load deck..." }));
        await user.click(screen.getByRole("option", { name: "D" }));
        await user.click(screen.getByRole("button", { name: "Discard" }));
        await waitFor(() => expect(nameInput).toHaveValue("D"));
      });
      // P's refusal ran after the Load, so it must not touch savedDeckRef — D owns it now.
      await vi.waitFor(() => expect(useAppNotificationStore.getState().notification).toEqual(CHANGED));
      expect(screen.queryByRole("dialog", { name: CONFLICT })).toBeNull();

      const changedElsewhere = JSON.stringify({ main: [{ name: "Island", count: 40 }], sideboard: [] });
      localStorage.setItem(STORAGE_KEY_PREFIX + "D", changedElsewhere);

      // If P's refusal had touched savedDeckRef anyway, this Save of D would have no snapshot
      // to compare against and would silently overwrite the change above instead of refusing.
      await user.click(await screen.findByRole("button", { name: "remove-Counterspell" }));
      await user.click(screen.getByRole("button", { name: "Save" }));
      const dialog = await screen.findByRole("dialog", { name: CONFLICT });
      expect(dialog).toHaveTextContent('"D"');
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "D")).toBe(changedElsewhere);
    });

    it("a Clone made after a same-name refusal lands in the source's folder", async () => {
      const user = userEvent.setup();
      let folderId = "";
      mountP(() => {
        const folderF = createFolder(testSavedDeckTxn, "F")!;
        folderId = folderF.id;
        setDeckFolder(testSavedDeckTxn, "P", folderF.id);
      });
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("P"));
      await saveRacingOtherWriter(user);
      await screen.findByRole("dialog", { name: CONFLICT });
      await user.click(screen.getByRole("button", { name: "Cancel" }));

      await user.click(screen.getByRole("button", { name: "Clone" }));
      await waitFor(() => expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P copy")).not.toBeNull());
      expect(getDeckMeta("P copy")?.folderId).toBe(folderId);
      // The other writer's bytes at the old name are untouched by the Clone.
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P")).toBe(otherTab);
    });

    it("Save & continue refused as changed shows the conflict and does not continue", async () => {
      const user = userEvent.setup();
      mountP();
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("P"));
      await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));
      await withSavedDeckLibrary((txn) => writeSavedDeckData(txn, "P", otherTab));

      await user.click(screen.getByRole("button", { name: /Menu/ }));
      await user.click(await screen.findByRole("button", { name: "Save & continue" }));
      await screen.findByRole("dialog", { name: CONFLICT });
      expect(navigateMock).not.toHaveBeenCalled();
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P")).toBe(otherTab);

      await user.click(screen.getByRole("button", { name: "Cancel" }));
      expect(await screen.findByRole("dialog", { name: "Unsaved changes" })).toBeInTheDocument();
    });

    it("Save my version resolving Save & continue's own conflict continues and shows no unsaved dialog", async () => {
      const user = userEvent.setup();
      mountP();
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("P"));
      await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));
      await withSavedDeckLibrary((txn) => writeSavedDeckData(txn, "P", otherTab));

      await user.click(screen.getByRole("button", { name: /Menu/ }));
      await user.click(await screen.findByRole("button", { name: "Save & continue" }));
      await screen.findByRole("dialog", { name: CONFLICT });
      expect(navigateMock).not.toHaveBeenCalled();

      await user.click(screen.getByRole("button", { name: "Save my version" }));
      await vi.waitFor(() => expect(navigateMock).toHaveBeenCalledWith("/"));
      await waitFor(() => expect(screen.queryByRole("dialog", { name: "Unsaved changes" })).toBeNull());
      const stored = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "P") ?? "{}");
      expect(stored.main).toEqual([{ name: "Lightning Bolt", count: 3 }]);
    });

    it("Load saved version resolving Save & continue's own conflict continues and shows no unsaved dialog", async () => {
      const user = userEvent.setup();
      mountP();
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("P"));
      await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));
      await withSavedDeckLibrary((txn) => writeSavedDeckData(txn, "P", otherTab));

      await user.click(screen.getByRole("button", { name: /Menu/ }));
      await user.click(await screen.findByRole("button", { name: "Save & continue" }));
      await screen.findByRole("dialog", { name: CONFLICT });
      expect(navigateMock).not.toHaveBeenCalled();

      // Loading the saved version is the user discarding their edits, so the pending Back
      // navigation from Menu (queued behind the failed same-name save) must still run.
      await user.click(screen.getByRole("button", { name: "Load saved version" }));
      await vi.waitFor(() => expect(navigateMock).toHaveBeenCalledWith("/"));
      await waitFor(() => expect(screen.queryByRole("dialog", { name: "Unsaved changes" })).toBeNull());
      expect(await screen.findByText("60 Mountain")).toBeInTheDocument();
      expect(screen.queryByText("3 Lightning Bolt")).toBeNull();
    });

    it("Save my version resolving Save & continue's own conflict, refused again by a third write, does not navigate and keeps the edit", async () => {
      const user = userEvent.setup();
      mountP();
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("P"));
      await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));
      await withSavedDeckLibrary((txn) => writeSavedDeckData(txn, "P", otherTab));

      await user.click(screen.getByRole("button", { name: /Menu/ }));
      await user.click(await screen.findByRole("button", { name: "Save & continue" }));
      await screen.findByRole("dialog", { name: CONFLICT });
      expect(navigateMock).not.toHaveBeenCalled();

      const thirdWrite = JSON.stringify({ main: [{ name: "Island", count: 40 }], sideboard: [] });
      await withSavedDeckLibrary((txn) => writeSavedDeckData(txn, "P", thirdWrite));

      await user.click(screen.getByRole("button", { name: "Save my version" }));
      const dialog = await screen.findByRole("dialog", { name: CONFLICT });
      expect(dialog).toHaveTextContent('"P" was changed somewhere else');
      expect(navigateMock).not.toHaveBeenCalled();
      expect(screen.getByText("3 Lightning Bolt")).toBeInTheDocument();
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P")).toBe(thirdWrite);
    });

    it("Load saved version continues Save & continue's pending action and leaves the loaded deck editable", async () => {
      const user = userEvent.setup();
      mountP();
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("P"));
      await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));
      await withSavedDeckLibrary((txn) => writeSavedDeckData(txn, "P", otherTab));

      await user.click(screen.getByRole("button", { name: /Menu/ }));
      await user.click(await screen.findByRole("button", { name: "Save & continue" }));
      await screen.findByRole("dialog", { name: CONFLICT });
      expect(navigateMock).not.toHaveBeenCalled();

      await user.click(screen.getByRole("button", { name: "Load saved version" }));
      await vi.waitFor(() => expect(navigateMock).toHaveBeenCalledExactlyOnceWith("/"));
      expect(resolveCommander).not.toHaveBeenCalled();
      expect(screen.getByText("60 Mountain")).toBeInTheDocument();

      await user.click(screen.getByRole("button", { name: "remove-Mountain" }));
      expect(screen.getByText("59 Mountain")).toBeInTheDocument();
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P")).toBe(otherTab);
    });

    // A write that lands after the refusal but while the dialog is still open must not be lost:
    // Save my version re-bases onto the bytes the refusal saw, not a fresh read taken at the click.
    it("a write that lands while the conflict dialog is open survives Save my version, which is refused again", async () => {
      const user = userEvent.setup();
      mountP();
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("P"));
      await saveRacingOtherWriter(user);
      await screen.findByRole("dialog", { name: CONFLICT });

      const thirdWrite = JSON.stringify({ main: [{ name: "Island", count: 40 }], sideboard: [] });
      await withSavedDeckLibrary((txn) => writeSavedDeckData(txn, "P", thirdWrite));

      await user.click(screen.getByRole("button", { name: "Save my version" }));
      const dialog = await screen.findByRole("dialog", { name: CONFLICT });
      expect(dialog).toHaveTextContent('"P" was changed somewhere else');
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P")).toBe(thirdWrite);
    });

    it("a deck recreated while the conflict dialog says deleted survives Save my version, which reopens as changed", async () => {
      const user = userEvent.setup();
      mountP();
      const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
      await waitFor(() => expect(nameInput).toHaveValue("P"));

      await withSavedDeckLibrary((txn) => removeSavedDeckData(txn, "P"));
      await user.click(await screen.findByRole("button", { name: "remove-Lightning Bolt" }));
      await user.click(screen.getByRole("button", { name: "Save" }));
      const deletedDialog = await screen.findByRole("dialog", { name: CONFLICT });
      expect(deletedDialog).toHaveTextContent('"P" was deleted somewhere else');

      const recreated = JSON.stringify({ main: [{ name: "Island", count: 40 }], sideboard: [] });
      await withSavedDeckLibrary((txn) => writeSavedDeckData(txn, "P", recreated));

      await user.click(screen.getByRole("button", { name: "Save my version" }));
      const changedDialog = await screen.findByRole("dialog", { name: CONFLICT });
      expect(changedDialog).toHaveTextContent('"P" was changed somewhere else');
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "P")).toBe(recreated);
    });
  });

  it("toggles between Deck and Info surfaces via the tab bar", async () => {
    const user = userEvent.setup();
    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    // Deck-first: the builder opens on the Deck surface.
    const deckTab = screen.getByRole("tab", { name: /deck/i });
    const infoTab = screen.getByRole("tab", { name: /info/i });
    expect(deckTab).toHaveAttribute("aria-selected", "true");

    await user.click(infoTab);
    expect(infoTab).toHaveAttribute("aria-selected", "true");
    expect(deckTab).toHaveAttribute("aria-selected", "false");

    await user.click(deckTab);
    expect(deckTab).toHaveAttribute("aria-selected", "true");
    expect(infoTab).toHaveAttribute("aria-selected", "false");
  });

  it("navigates the surface tabs with the arrow keys (APG tablist)", async () => {
    const user = userEvent.setup();
    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    const deckTab = screen.getByRole("tab", { name: /deck/i });
    const infoTab = screen.getByRole("tab", { name: /info/i });

    // Roving tabindex: only the selected tab is in the tab sequence.
    expect(deckTab).toHaveAttribute("tabindex", "0");
    expect(infoTab).toHaveAttribute("tabindex", "-1");

    deckTab.focus();
    await user.keyboard("{ArrowRight}");
    // Automatic activation: arrow moves both selection and focus.
    expect(infoTab).toHaveAttribute("aria-selected", "true");
    expect(infoTab).toHaveFocus();
    expect(infoTab).toHaveAttribute("tabindex", "0");

    await user.keyboard("{ArrowRight}");
    // Wraps back to the first tab.
    expect(deckTab).toHaveAttribute("aria-selected", "true");
    expect(deckTab).toHaveFocus();
  });

  it("traps focus in the mobile filter sheet and restores it on close", async () => {
    vi.mocked(useIsMobile).mockReturnValue(true);
    const user = userEvent.setup();
    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    const searchTrigger = screen.getByRole("button", { name: "Search" });
    await user.click(searchTrigger);

    // Opening the sheet exposes it as a modal dialog and moves focus inside it.
    const dialog = screen.getByRole("dialog", { name: "Filters" });
    expect(dialog).toHaveAttribute("aria-modal", "true");
    await waitFor(() => expect(dialog.contains(document.activeElement)).toBe(true));

    // The trap keeps Tab within the dialog — with the keydown listener removed,
    // Tab would escape to a control behind the overlay. This is the assertion
    // that actually discriminates "trap present" from "trap absent".
    await user.tab();
    expect(dialog.contains(document.activeElement)).toBe(true);

    // Closing returns focus to the control that opened it.
    await user.click(screen.getByRole("button", { name: "Done" }));
    expect(screen.queryByRole("dialog", { name: "Filters" })).not.toBeInTheDocument();
    expect(searchTrigger).toHaveFocus();
  });

  it("opens and closes the mobile filter sheet", async () => {
    vi.mocked(useIsMobile).mockReturnValue(true);
    const user = userEvent.setup();
    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    // The overlay backdrop only renders while the sheet is open. The trigger is
    // the "Search" button in the main canvas header.
    expect(screen.queryByRole("button", { name: "Close filters" })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Search" }));
    expect(screen.getByRole("button", { name: "Close filters" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Close filters" }));
    expect(screen.queryByRole("button", { name: "Close filters" })).not.toBeInTheDocument();
  });

  it("clones a deck into a new copy without deleting the original", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "My Deck",
      JSON.stringify({
        main: [{ name: "Lightning Bolt", count: 4 }],
        sideboard: [],
        format: "Standard",
      }),
    );

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="My Deck"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("My Deck"));

    await user.click(screen.getByRole("button", { name: "Clone" }));

    // Clone creates a new copy and leaves the original intact (unlike rename).
    await waitFor(() => {
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "My Deck")).not.toBeNull();
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "My Deck copy")).not.toBeNull();
    });
    expect(nameInput).toHaveValue("My Deck copy");
    expect(useAppNotificationStore.getState().notification).toEqual({
      title: "Deck cloned",
      description: 'A copy was saved as "My Deck copy".',
    });
  });

  it("a Load that lands while save-time commander inference is pending does not apply the inferred deck", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck A",
      JSON.stringify({ main: [{ name: "Alpha", count: 1 }, { name: "Beta", count: 1 }], sideboard: [], format: "Commander" }),
    );
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck B",
      JSON.stringify({ main: [{ name: "Gamma", count: 1 }], sideboard: [], format: "Commander" }),
    );

    render(
      <DeckBuilder
        format="Commander"
        onFormatChange={vi.fn()}
        initialDeckName="Deck A"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Deck A"));

    let resolveInference!: (deck: unknown) => void;
    const deferred = new Promise((resolve) => {
      resolveInference = resolve;
    });
    vi.mocked(resolveCommander).mockImplementationOnce(() => deferred as never);

    await user.click(screen.getByRole("button", { name: "Save" }));
    await vi.waitFor(() => expect(vi.mocked(resolveCommander)).toHaveBeenCalledTimes(1));

    await user.click(screen.getByRole("button", { name: "Load deck..." }));
    await user.click(screen.getByRole("option", { name: "Deck B" }));
    await waitFor(() => expect(nameInput).toHaveValue("Deck B"));

    resolveInference({
      main: [{ name: "Beta", count: 1 }],
      sideboard: [],
      commander: ["Alpha"],
    });

    await waitFor(() => {
      expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A") ?? "{}").commander).toEqual(["Alpha"]);
    });
    expect(screen.getByText("1 Gamma")).toBeInTheDocument();
    expect(screen.queryByText("1 Beta")).not.toBeInTheDocument();
    expect(nameInput).toHaveValue("Deck B");
    expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck B") ?? "{}").main).toEqual([
      { name: "Gamma", count: 1 },
    ]);
  });

  it("consecutive saved-deck Loads open the newest selection", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck A",
      JSON.stringify({ main: [{ name: "Alpha", count: 1 }], sideboard: [], format: "Standard" }),
    );
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck B",
      JSON.stringify({ main: [{ name: "Beta", count: 1 }], sideboard: [], format: "Standard" }),
    );
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck C",
      JSON.stringify({ main: [{ name: "Gamma", count: 1 }], sideboard: [], format: "Standard" }),
    );

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Deck A"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Deck A"));

    await user.click(screen.getByRole("button", { name: "Load deck..." }));
    await user.click(screen.getByRole("option", { name: "Deck B" }));
    expect(nameInput).toHaveValue("Deck B");
    expect(screen.getByText("1 Beta")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Load deck..." }));
    await user.click(screen.getByRole("option", { name: "Deck C" }));
    await waitFor(() => expect(nameInput).toHaveValue("Deck C"));

    expect(resolveCommander).not.toHaveBeenCalled();
    expect(nameInput).toHaveValue("Deck C");
    expect(screen.getByText("1 Gamma")).toBeInTheDocument();
    expect(screen.queryByText("1 Beta")).not.toBeInTheDocument();
  });

  it("a precon Load that resolves after a newer Load does not overwrite the editor", async () => {
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck A",
      JSON.stringify({ main: [{ name: "Alpha", count: 1 }], sideboard: [], format: "Standard" }),
    );
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck C",
      JSON.stringify({ main: [{ name: "Gamma", count: 1 }], sideboard: [], format: "Standard" }),
    );
    const catalog = {
      secrets: {
        code: "SOS",
        name: "Secrets of Strixhaven",
        type: "Commander",
        coveragePct: 100,
        mainBoard: [{ name: "Island", count: 99 }],
        sideBoard: [],
        commander: [{ name: "Zimone, Mystery Unraveler", count: 1 }],
      },
    };

    const { rerender } = render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Deck A"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Deck A"));

    let resolveCatalog!: (decks: typeof catalog) => void;
    const held = new Promise<typeof catalog>((resolve) => {
      resolveCatalog = resolve;
    });
    const catalogCalls = vi.mocked(loadPreconDeckMap).mock.calls.length;
    vi.mocked(loadPreconDeckMap).mockReturnValueOnce(held);

    rerender(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="[Pre-built] Secrets of Strixhaven (SOS)"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    expect(loadPreconDeckMap).toHaveBeenCalledTimes(catalogCalls + 1);
    expect(nameInput).toHaveValue("Deck A");

    rerender(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Deck C"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    await waitFor(() => expect(nameInput).toHaveValue("Deck C"));

    // Let the precon Load's now-resolved promise, and any state updates it triggers, settle
    // before asserting nothing changed.
    await act(async () => {
      resolveCatalog(catalog);
      await held;
    });
    expect(nameInput).toHaveValue("Deck C");
    expect(screen.getByText("1 Gamma")).toBeInTheDocument();
    expect(screen.queryByText("99 Island")).not.toBeInTheDocument();
  });

  it("a precon Load that resolves after the user edits the current deck does not overwrite that edit", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck A",
      JSON.stringify({ main: [{ name: "Alpha", count: 1 }, { name: "Beta", count: 1 }], sideboard: [], format: "Standard" }),
    );
    const catalog = {
      secrets: {
        code: "SOS",
        name: "Secrets of Strixhaven",
        type: "Commander",
        coveragePct: 100,
        mainBoard: [{ name: "Island", count: 99 }],
        sideBoard: [],
        commander: [{ name: "Zimone, Mystery Unraveler", count: 1 }],
      },
    };

    const { rerender } = render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Deck A"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Deck A"));

    let resolveCatalog!: (decks: typeof catalog) => void;
    const held = new Promise<typeof catalog>((resolve) => {
      resolveCatalog = resolve;
    });
    const catalogCalls = vi.mocked(loadPreconDeckMap).mock.calls.length;
    vi.mocked(loadPreconDeckMap).mockReturnValueOnce(held);

    rerender(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="[Pre-built] Secrets of Strixhaven (SOS)"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    expect(loadPreconDeckMap).toHaveBeenCalledTimes(catalogCalls + 1);
    expect(nameInput).toHaveValue("Deck A");

    // The user edits the still-displayed Deck A while the precon Load awaits.
    await user.click(await screen.findByRole("button", { name: "remove-Beta" }));
    expect(screen.queryByText("1 Beta")).not.toBeInTheDocument();

    // Let the precon Load's now-resolved promise, and any state updates it triggers, settle
    // before asserting the edit was not discarded.
    await act(async () => {
      resolveCatalog(catalog);
      await held;
    });
    expect(nameInput).toHaveValue("Deck A");
    expect(screen.getByText("1 Alpha")).toBeInTheDocument();
    expect(screen.queryByText("1 Beta")).not.toBeInTheDocument();
    expect(screen.queryByText("99 Island")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /Menu/ }));
    expect(await screen.findByRole("button", { name: "Discard" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Cancel" }));
  });

  it("a saved-deck Load leaves subsequent edits to the opened deck intact", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck A",
      JSON.stringify({ main: [{ name: "Alpha", count: 1 }, { name: "Beta", count: 1 }], sideboard: [], format: "Standard" }),
    );
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck B",
      JSON.stringify({ main: [{ name: "Gamma", count: 1 }], sideboard: [], format: "Standard" }),
    );

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Deck A"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Deck A"));

    await user.click(screen.getByRole("button", { name: "Load deck..." }));
    await user.click(screen.getByRole("option", { name: "Deck B" }));
    expect(nameInput).toHaveValue("Deck B");
    expect(screen.getByText("1 Gamma")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "remove-Gamma" }));
    expect(nameInput).toHaveValue("Deck B");
    expect(screen.queryByText("1 Gamma")).not.toBeInTheDocument();
    expect(resolveCommander).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: /Menu/ }));
    expect(await screen.findByRole("button", { name: "Discard" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Cancel" }));
  });

  it("an edit made while save-time commander inference is pending does not apply the inferred deck", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck A",
      JSON.stringify({ main: [{ name: "Alpha", count: 1 }, { name: "Beta", count: 1 }], sideboard: [], format: "Commander" }),
    );

    render(
      <DeckBuilder
        format="Commander"
        onFormatChange={vi.fn()}
        initialDeckName="Deck A"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Deck A"));

    let resolveInference!: (deck: unknown) => void;
    const deferred = new Promise((resolve) => {
      resolveInference = resolve;
    });
    vi.mocked(resolveCommander).mockImplementationOnce(() => deferred as never);

    await user.click(screen.getByRole("button", { name: "Save" }));
    await vi.waitFor(() => expect(vi.mocked(resolveCommander)).toHaveBeenCalledTimes(1));

    await user.click(await screen.findByRole("button", { name: "remove-Beta" }));

    resolveInference({
      main: [{ name: "Beta", count: 1 }],
      sideboard: [],
      commander: ["Alpha"],
    });

    await waitFor(() => {
      expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A") ?? "{}").commander).toEqual(["Alpha"]);
    });
    expect(screen.getByText("1 Alpha")).toBeInTheDocument();
    expect(screen.queryByText("1 Beta")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /Menu/ }));
    expect(await screen.findByRole("button", { name: "Discard" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Cancel" }));
  });

  it("with neither a Load nor an edit pending, the inferred deck is applied to the editor", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck A",
      JSON.stringify({ main: [{ name: "Alpha", count: 1 }, { name: "Beta", count: 1 }], sideboard: [], format: "Commander" }),
    );
    render(
      <DeckBuilder
        format="Commander"
        onFormatChange={vi.fn()}
        initialDeckName="Deck A"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Deck A"));

    vi.mocked(resolveCommander).mockImplementationOnce(async () => ({
      main: [{ name: "Beta", count: 1 }],
      sideboard: [],
      commander: ["Alpha"],
    }));

    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(screen.getByText("1 Beta")).toBeInTheDocument();
      expect(screen.queryByText("1 Alpha")).not.toBeInTheDocument();
    });
  });

  it("a Load during a pending Clone leaves the clone under its own name and the editor on the loaded deck", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck A",
      JSON.stringify({ main: [{ name: "Alpha", count: 1 }, { name: "Beta", count: 1 }], sideboard: [], format: "Standard" }),
    );
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck B",
      JSON.stringify({ main: [{ name: "Gamma", count: 1 }], sideboard: [], format: "Standard" }),
    );

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Deck A"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Deck A"));

    let releaseHolder!: () => void;
    const held = new Promise<void>((resolve) => {
      releaseHolder = resolve;
    });
    const holder = withSavedDeckLibrary(() => held);
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(1);
    });

    await user.click(screen.getByRole("button", { name: "Clone" }));
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(1);
    });

    await user.click(screen.getByRole("button", { name: "Load deck..." }));
    await user.click(screen.getByRole("option", { name: "Deck B" }));
    await waitFor(() => expect(nameInput).toHaveValue("Deck B"));

    releaseHolder();
    await holder;

    await waitFor(() => {
      expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A copy") ?? "{}").main).toEqual([
        { name: "Alpha", count: 1 },
        { name: "Beta", count: 1 },
      ]);
    });
    expect(nameInput).toHaveValue("Deck B");
    expect(screen.getByText("1 Gamma")).toBeInTheDocument();
    expect(useAppNotificationStore.getState().notification?.title).toBe("Deck cloned");

    // Editing and saving the now-loaded Deck B must not touch the clone the pending Clone left
    // under its own name.
    await user.click(await screen.findByRole("button", { name: "remove-Gamma" }));
    await user.click(screen.getByRole("button", { name: /^(Save|Saved ✓)$/ }));
    await waitFor(() =>
      expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck B") ?? "{}").main).toEqual([]),
    );
    expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A copy") ?? "{}").main).toEqual([
      { name: "Alpha", count: 1 },
      { name: "Beta", count: 1 },
    ]);
  });

  it("an edit during a pending Clone keeps the deck dirty and leaves the clone under its own name", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck A",
      JSON.stringify({ main: [{ name: "Alpha", count: 1 }, { name: "Beta", count: 1 }], sideboard: [], format: "Standard" }),
    );

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Deck A"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Deck A"));

    let releaseHolder!: () => void;
    const held = new Promise<void>((resolve) => {
      releaseHolder = resolve;
    });
    const holder = withSavedDeckLibrary(() => held);
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(1);
    });

    await user.click(screen.getByRole("button", { name: "Clone" }));
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(1);
    });

    await user.click(await screen.findByRole("button", { name: "remove-Beta" }));

    releaseHolder();
    await holder;

    await waitFor(() => {
      expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A copy") ?? "{}").main).toEqual([
        { name: "Alpha", count: 1 },
        { name: "Beta", count: 1 },
      ]);
    });
    expect(nameInput).toHaveValue("Deck A");
    await user.click(screen.getByRole("button", { name: /Menu/ }));
    expect(await screen.findByRole("button", { name: "Discard" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(useAppNotificationStore.getState().notification?.title).toBe("Deck cloned");

    // Saving now must go to Deck A, not the clone: the edit during the pending Clone must have
    // stopped handleClone's in-transaction write from claiming the ref for the copy.
    await user.click(screen.getByRole("button", { name: /^(Save|Saved ✓)$/ }));
    await waitFor(() =>
      expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A") ?? "{}").main).toEqual([
        { name: "Alpha", count: 1 },
      ]),
    );
    expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A copy") ?? "{}").main).toEqual([
      { name: "Alpha", count: 1 },
      { name: "Beta", count: 1 },
    ]);
  });

  it("a Load during a pending Clone keeps the clone in the source's folder, not the loaded deck's", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck A",
      JSON.stringify({ main: [{ name: "Alpha", count: 1 }], sideboard: [], format: "Standard" }),
    );
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck B",
      JSON.stringify({ main: [{ name: "Gamma", count: 1 }], sideboard: [], format: "Standard" }),
    );
    const folderA = createFolder(testSavedDeckTxn, "FA")!;
    const folderB = createFolder(testSavedDeckTxn, "FB")!;
    setDeckFolder(testSavedDeckTxn, "Deck A", folderA.id);
    setDeckFolder(testSavedDeckTxn, "Deck B", folderB.id);

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Deck A"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Deck A"));

    let releaseHolder!: () => void;
    const held = new Promise<void>((resolve) => {
      releaseHolder = resolve;
    });
    const holder = withSavedDeckLibrary(() => held);
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(1);
    });

    await user.click(screen.getByRole("button", { name: "Clone" }));
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(1);
    });

    await user.click(screen.getByRole("button", { name: "Load deck..." }));
    await user.click(screen.getByRole("option", { name: "Deck B" }));
    await waitFor(() => expect(nameInput).toHaveValue("Deck B"));

    releaseHolder();
    await holder;

    await waitFor(() =>
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A copy")).not.toBeNull(),
    );
    // The copy belongs beside its source (Deck A, in folder A) — a Load of Deck B that lands
    // mid-wait must not retarget the copy's folder onto Deck B's folder.
    expect(getDeckMeta("Deck A copy")?.folderId).toBe(folderA.id);
  });

  it("a rename-Save queued ahead of a Clone still leaves the clone beside the renamed deck's folder", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck A",
      JSON.stringify({ main: [{ name: "Alpha", count: 1 }], sideboard: [], format: "Standard" }),
    );
    const folderA = createFolder(testSavedDeckTxn, "FA")!;
    setDeckFolder(testSavedDeckTxn, "Deck A", folderA.id);

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Deck A"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Deck A"));

    let releaseHolder!: () => void;
    const held = new Promise<void>((resolve) => {
      releaseHolder = resolve;
    });
    const holder = withSavedDeckLibrary(() => held);
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(1);
    });

    // S1: rename-Save of Deck A -> Deck A2, queued behind the held lock.
    await user.clear(nameInput);
    await user.type(nameInput, "Deck A2");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(1);
    });

    // C1: Clone, queued behind S1.
    await user.click(screen.getByRole("button", { name: "Clone" }));
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(2);
    });

    releaseHolder();
    await holder;

    await waitFor(() =>
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A2 copy")).not.toBeNull(),
    );
    // S1 moved Deck A's metadata (including its folder) onto Deck A2 before C1's transaction
    // ran; the clone must land in that folder, not with no folder at all.
    expect(getDeckMeta("Deck A2 copy")?.folderId).toBe(folderA.id);
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A copy")).toBeNull();
  });

  it("a rename-Save queued ahead of a Clone, then a Load while both wait, still lands the clone in the click-time folder", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck A",
      JSON.stringify({ main: [{ name: "Alpha", count: 1 }], sideboard: [], format: "Standard" }),
    );
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck B",
      JSON.stringify({ main: [{ name: "Gamma", count: 1 }], sideboard: [], format: "Standard" }),
    );
    const folderA = createFolder(testSavedDeckTxn, "FA")!;
    setDeckFolder(testSavedDeckTxn, "Deck A", folderA.id);

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Deck A"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Deck A"));

    let releaseHolder!: () => void;
    const held = new Promise<void>((resolve) => {
      releaseHolder = resolve;
    });
    const holder = withSavedDeckLibrary(() => held);
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(1);
    });

    // S1: rename-Save of Deck A -> Deck A2, queued behind the held lock.
    await user.clear(nameInput);
    await user.type(nameInput, "Deck A2");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(1);
    });

    // C1: Clone, queued behind S1.
    await user.click(screen.getByRole("button", { name: "Clone" }));
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(2);
    });

    // A Load of Deck B lands while S1 and C1 both still wait on the held lock. The queued
    // rename left the editor dirty, so the Load is behind the unsaved-changes confirm — discard
    // to load directly rather than queuing yet another Save.
    await user.click(screen.getByRole("button", { name: "Load deck..." }));
    await user.click(screen.getByRole("option", { name: "Deck B" }));
    await user.click(await screen.findByRole("button", { name: "Discard" }));
    await waitFor(() => expect(nameInput).toHaveValue("Deck B"));

    releaseHolder();
    await holder;

    await waitFor(() =>
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A2 copy")).not.toBeNull(),
    );
    // The clone's folder was decided at the Clone click, before the Load — it must land in
    // FA regardless of the Load that raced it to the lock.
    expect(getDeckMeta("Deck A2 copy")?.folderId).toBe(folderA.id);
  });

  it("clicking Clone twice while a rename-Save is queued ahead of both leaves both copies in the click-time folder", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck A",
      JSON.stringify({ main: [{ name: "Alpha", count: 1 }], sideboard: [], format: "Standard" }),
    );
    const folderA = createFolder(testSavedDeckTxn, "FA")!;
    setDeckFolder(testSavedDeckTxn, "Deck A", folderA.id);

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Deck A"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Deck A"));

    let releaseHolder!: () => void;
    const held = new Promise<void>((resolve) => {
      releaseHolder = resolve;
    });
    const holder = withSavedDeckLibrary(() => held);
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(1);
    });

    // S1: rename-Save of Deck A -> Deck A2, queued behind the held lock.
    await user.clear(nameInput);
    await user.type(nameInput, "Deck A2");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(1);
    });

    // C1, C2: Clone clicked twice, both queued behind S1.
    await user.click(screen.getByRole("button", { name: "Clone" }));
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(2);
    });
    await user.click(screen.getByRole("button", { name: "Clone" }));
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(3);
    });

    releaseHolder();
    await holder;

    await waitFor(() =>
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A2 copy 2")).not.toBeNull(),
    );
    expect(getDeckMeta("Deck A2 copy")?.folderId).toBe(folderA.id);
    expect(getDeckMeta("Deck A2 copy 2")?.folderId).toBe(folderA.id);
  });

  it("a folder deleted between the Clone click and its transaction leaves the copy with no folder", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Deck A",
      JSON.stringify({ main: [{ name: "Alpha", count: 1 }], sideboard: [], format: "Standard" }),
    );
    const folderA = createFolder(testSavedDeckTxn, "FA")!;
    setDeckFolder(testSavedDeckTxn, "Deck A", folderA.id);

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="Deck A"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );
    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("Deck A"));

    let releaseHolder!: () => void;
    const held = new Promise<void>((resolve) => {
      releaseHolder = resolve;
    });
    const holder = withSavedDeckLibrary(() => held);
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(1);
    });

    // D1: delete folder FA through the real transaction path, queued behind the held lock —
    // this must run before the Clone click below so its transaction sees FA already gone.
    const deletion = withSavedDeckLibrary((txn) => deleteFolder(txn, folderA.id));
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(1);
    });

    // C1: Clone, clicked (and its folder captured) while FA still exists, queued behind D1.
    await user.click(screen.getByRole("button", { name: "Clone" }));
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(2);
    });

    releaseHolder();
    await holder;
    await deletion;

    await waitFor(() =>
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck A copy")).not.toBeNull(),
    );
    expect(listFolders().some((f) => f.id === folderA.id)).toBe(false);
    // The folder existed when Clone was clicked but was gone by the time its transaction ran —
    // the copy must not carry the now-dangling id.
    expect(getDeckMeta("Deck A copy")?.folderId).toBeUndefined();
  });

  it("clones into the source's folder but starts the copy unstarred", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "My Deck",
      JSON.stringify({
        main: [{ name: "Lightning Bolt", count: 4 }],
        sideboard: [],
        format: "Standard",
      }),
    );
    const folder = createFolder(testSavedDeckTxn, "Commander")!;
    setDeckFolder(testSavedDeckTxn, "My Deck", folder.id);
    toggleDeckStar(testSavedDeckTxn, "My Deck");

    render(
      <DeckBuilder
        format="Standard"
        onFormatChange={vi.fn()}
        initialDeckName="My Deck"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    const nameInput = await screen.findByRole("textbox", { name: "Deck name" });
    await waitFor(() => expect(nameInput).toHaveValue("My Deck"));
    await user.click(screen.getByRole("button", { name: "Clone" }));

    await waitFor(() =>
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "My Deck copy")).not.toBeNull(),
    );
    // The clone inherits the folder, but the star is a deliberate per-deck pin.
    const meta = getDeckMeta("My Deck copy");
    expect(meta?.folderId).toBe(folder.id);
    expect(meta?.starred).toBeUndefined();
    // Source deck keeps its own star.
    expect(getDeckMeta("My Deck")?.starred).toBe(true);
  });

  it("does not reactively auto-resolve a commander mid-edit", async () => {
    const mainBoard = Array.from({ length: 100 }, (_, i) => ({
      name: `Card ${i + 1}`,
      count: 1,
    }));
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      orphans: {
        code: "ORF",
        name: "Orphan Precon",
        type: "Commander",
        coveragePct: 100,
        mainBoard,
        sideBoard: [],
        commander: [],
      },
    });
    render(
      <DeckBuilder
        format="Commander"
        onFormatChange={vi.fn()}
        initialDeckName="[Pre-built] Orphan Precon (ORF)"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    // Wait for load to complete via the Save button becoming enabled.
    const saveButton = await screen.findByRole("button", { name: "Save" });
    await waitFor(() => expect(saveButton).not.toBeDisabled());

    await userEvent.click(screen.getByRole("button", { name: "remove-Card 1" }));
    expect(screen.queryByText("1 Card 1")).not.toBeInTheDocument();
    expect(resolveCommander).not.toHaveBeenCalled();
  });

  it("loads virtual precons into the editor without requiring saved storage", async () => {
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      secrets: {
        code: "SOS",
        name: "Secrets of Strixhaven",
        type: "Commander",
        coveragePct: 100,
        mainBoard: [{ name: "Island", count: 99 }],
        sideBoard: [],
        commander: [{ name: "Zimone, Mystery Unraveler", count: 1 }],
      },
    });

    render(
      <DeckBuilder
        format="Commander"
        onFormatChange={vi.fn()}
        initialDeckName="[Pre-built] Secrets of Strixhaven (SOS)"
        searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
        onSearchFiltersChange={vi.fn()}
        onResetSearch={vi.fn()}
      />,
    );

    expect(await screen.findByText("99 Island")).toBeInTheDocument();
    expect(screen.getByText("Zimone, Mystery Unraveler")).toBeInTheDocument();
    // Loading a deck foregrounds the Deck surface (replaces the old
    // "Show Browser"/"Expand Deck View" toggle assertion).
    expect(screen.getByRole("tab", { name: /deck/i })).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });
});

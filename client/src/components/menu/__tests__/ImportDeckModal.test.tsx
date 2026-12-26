import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useState } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

import { STORAGE_KEY_PREFIX, listSavedDeckNames, loadSavedDeck, writeSavedDeckData } from "../../../constants/storage";
import {
  inferCommander,
  isCardCommanderEligibleForFormat,
  signatureSpellSelectionPolicy,
} from "../../../services/engineRuntime";
import { IMPORT_ERROR_KEYS } from "../../../services/deckUrlImport";
import { useAiDeckCatalog } from "../../../services/aiDeckCatalog";
import type { DeckCatalogCandidate } from "../../../services/deckCatalog";
import type { DeckCompatibilityResult } from "../../../services/deckCompatibility";
import type { ImportedDeckLaunch } from "../../../services/deckImport";
import type { ImportLinkLaunch } from "../../../services/deckImportLink";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { UNDECLARED_COMBO } from "../../../types/bracketEstimate";
import { setSavedDeckTxnLockWaitForTests, withSavedDeckLibrary } from "../../../services/savedDeckTransaction";
import { useAppNotificationStore } from "../../../stores/appToastStore";
import { useConnectivityStore } from "../../../stores/connectivityStore";
import {
  installFifoWebLocks,
  resetSavedDeckLibraryForTests,
  uninstallWebLocks,
} from "../../../test/helpers/webLocks";
import { ImportDeckModal, type ImportDeckLaunchRequest } from "../ImportDeckModal";

const mocks = vi.hoisted(() => ({
  fetchDeckFromUrl: vi.fn(),
  canonicalCardNames: vi.fn(
    async (names: string[]): Promise<(string | null)[]> => names.map(() => null),
  ),
  formatGate: vi.fn(),
  buildDeckCatalog: vi.fn(),
  evaluateDeckCompatibility: vi.fn(),
}));

vi.mock("../../../services/engineRuntime", () => ({
  inferCommander: vi.fn(),
  isCardCommanderEligibleForFormat: vi.fn(),
  signatureSpellSelectionPolicy: vi.fn(),
}));

vi.mock("../../../services/deckUrlImport", async (importOriginal) => ({
  fetchDeckFromUrl: mocks.fetchDeckFromUrl,
  IMPORT_ERROR_KEYS: (await importOriginal<typeof import("../../../services/deckUrlImport")>())
    .IMPORT_ERROR_KEYS,
}));

vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({
    canonicalCardNames: mocks.canonicalCardNames,
    evaluateDeckFormatGate: mocks.formatGate,
  }),
}));

// The real `useAiDeckCatalog` runs (spied, passthrough) over a mocked catalog source, so the
// launch panel sees the hook's true mount state and reload behaviour.
vi.mock("../../../services/aiDeckCatalog", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../services/aiDeckCatalog")>();
  return { ...actual, useAiDeckCatalog: vi.fn(actual.useAiDeckCatalog) };
});

vi.mock("../../../services/deckCatalog", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../../services/deckCatalog")>()),
  buildDeckCatalog: mocks.buildDeckCatalog,
}));

vi.mock("../../../services/deckCompatibility", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../../services/deckCompatibility")>()),
  evaluateDeckCompatibility: mocks.evaluateDeckCompatibility,
}));

function legalSummary(): DeckCompatibilityResult {
  return {
    standard: { compatible: true, reasons: [] },
    commander: { compatible: true, reasons: [] },
    bo3_ready: true,
    unknown_cards: [],
    selected_format_compatible: true,
    selected_format_reasons: [],
    color_identity: [],
    color_distribution: [],
    coverage: { total_unique: 10, supported_unique: 9, unsupported_cards: [] },
  };
}

function candidate(name: string): DeckCatalogCandidate {
  return {
    id: `saved:${name}`,
    name,
    source: { type: "saved" },
    deck: { main: [{ name: "Lightning Bolt", count: 4 }, { name: "Mountain", count: 56 }], sideboard: [] },
    bracket: null,
    comboDeclaration: UNDECLARED_COMBO,
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((r) => { resolve = r; });
  return { promise, resolve };
}

/**
 * Records the text of every node added to or removed from the page. A node React shows for one
 * commit and then removes still appears here through its removal record.
 */
function recordMutations() {
  const texts: string[] = [];
  const collect = (records: MutationRecord[]) => {
    for (const record of records) {
      for (const node of [...record.addedNodes, ...record.removedNodes]) texts.push(node.textContent ?? "");
    }
  };
  const observer = new MutationObserver(collect);
  observer.observe(document.body, { childList: true, subtree: true });
  return {
    seen: () => {
      collect(observer.takeRecords());
      return texts;
    },
    reset: () => {
      observer.takeRecords();
      texts.length = 0;
    },
    disconnect: () => observer.disconnect(),
  };
}

const BOLT_ROWS = [{ name: "Lightning Bolt", count: 4 }, { name: "Mountain", count: 20 }];
const BOLT_LIST = "Name: Bolt Deck\n[Main]\n4 Lightning Bolt\n20 Mountain";
const SEED_SEATS = [{ difficulty: "VeryEasy" as const, deckId: "saved:Other" }];
const NO_LEGAL_DECKS = "No legal AI decks are available for this format.";

function launchRequest(
  onPlay: (launch: ImportedDeckLaunch) => void,
  launch: Partial<ImportLinkLaunch> = {},
): ImportDeckLaunchRequest {
  return {
    launch: { difficulty: "Hard", format: null, opponent: "Random", confirmation: "Dialog", ...launch },
    onPlay,
  };
}

const supplementaryText = "Attractions\n2 Clown Extruder\nContraptions\n1 Arms Depot\nSticker Sheets\n1 Playable Delusionary Hydra";
const registeredSections = {
  attraction_deck: ["Clown Extruder", "Clown Extruder"],
  contraption_deck: ["Arms Depot"],
  sticker_sheets: ["Playable Delusionary Hydra"],
};

describe("ImportDeckModal", () => {
  beforeEach(() => {
    localStorage.clear();
    useAppNotificationStore.setState({ notification: null, expiresAt: 0 });
    vi.mocked(inferCommander).mockReset().mockResolvedValue(null);
    vi.mocked(isCardCommanderEligibleForFormat).mockReset();
    vi.mocked(signatureSpellSelectionPolicy).mockReset();
    mocks.fetchDeckFromUrl.mockReset();
    mocks.canonicalCardNames.mockReset();
    mocks.canonicalCardNames.mockImplementation(async (names: string[]) => names.map(() => null));
    mocks.formatGate.mockReset().mockResolvedValue({ compatible: true, reasons: [] });
    mocks.buildDeckCatalog.mockReset().mockResolvedValue([candidate("Alpha")]);
    mocks.evaluateDeckCompatibility.mockReset().mockResolvedValue(legalSummary());
    vi.mocked(useAiDeckCatalog).mockClear();
    usePreferencesStore.setState({ aiSeats: SEED_SEATS });
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  afterEach(() => {
    cleanup();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    vi.unstubAllGlobals();
  });

  it("keeps URL import visible but unavailable offline without calling the service", async () => {
    const user = userEvent.setup();
    render(<ImportDeckModal open onClose={vi.fn()} onImported={vi.fn()} />);

    await user.click(screen.getByRole("button", { name: "From URL" }));
    const urlInput = screen.getByPlaceholderText(/moxfield\.com\/decks/i);
    const importButton = screen.getByRole("button", { name: "Import" });
    await user.type(urlInput, "https://moxfield.com/decks/abc");
    expect(importButton).toBeEnabled();

    act(() => useConnectivityStore.getState().setForcedOffline(true));

    expect(urlInput).toBeDisabled();
    expect(screen.getByText(/URL imports are unavailable offline/i)).toBeInTheDocument();
    expect(importButton).toBeDisabled();
    await user.click(importButton);
    expect(mocks.fetchDeckFromUrl).not.toHaveBeenCalled();
  });

  it("imports canonical deck text from a URL online", async () => {
    const user = userEvent.setup();
    const onImported = vi.fn();
    mocks.fetchDeckFromUrl.mockResolvedValue(
      `Name: URL Deck\n[Main]\n1 Sol Ring\n${supplementaryText}`,
    );
    render(<ImportDeckModal open onClose={vi.fn()} onImported={onImported} />);

    await user.click(screen.getByRole("button", { name: "From URL" }));
    await user.type(screen.getByPlaceholderText(/moxfield\.com\/decks/i), "https://moxfield.com/decks/abc");
    await user.click(screen.getByRole("button", { name: "Import" }));

    await waitFor(() => expect(onImported).toHaveBeenCalledWith("URL Deck", ["URL Deck"], "open"));
    expect(mocks.fetchDeckFromUrl).toHaveBeenCalledWith("https://moxfield.com/decks/abc");
    expect(loadSavedDeck("URL Deck")).toMatchObject(registeredSections);
  });

  it("shows the localized import error and preserves the saved deck when a URL section exceeds the limit", async () => {
    const user = userEvent.setup();
    const onImported = vi.fn();
    const saved = JSON.stringify({ main: [{ name: "Plains", count: 60 }], sideboard: [] });
    localStorage.setItem(STORAGE_KEY_PREFIX + "URL Deck", saved);
    mocks.fetchDeckFromUrl.mockResolvedValue(
      "Name: URL Deck\n[Main]\n1 Sol Ring\nAttractions\n201 Clown Extruder",
    );
    render(<ImportDeckModal open onClose={vi.fn()} onImported={onImported} />);

    await user.click(screen.getByRole("button", { name: "From URL" }));
    await user.type(screen.getByPlaceholderText(/moxfield\.com\/decks/i), "https://moxfield.com/decks/abc");
    await user.click(screen.getByRole("button", { name: "Import" }));

    expect(await screen.findByText("Failed to import deck.")).toBeInTheDocument();
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "URL Deck")).toBe(saved);
    expect(listSavedDeckNames()).toEqual(["URL Deck"]);
    expect(onImported).not.toHaveBeenCalled();
  });

  it("saves and reopens the Archidekt Minstrel printing and finish", async () => {
    const user = userEvent.setup();
    const onImported = vi.fn();
    const name = "YoshiP";
    mocks.fetchDeckFromUrl.mockResolvedValue(
      "Name: YoshiP\n[Commander]\n1 The Wandering Minstrel (FIN) 403 *F*\n[Main]\n1 A Realm Reborn (FIN) 196 *F*\n1 Aesi, Tyrant of Gyre Strait (PLST) CMR-365\n",
    );
    render(<ImportDeckModal open onClose={vi.fn()} onImported={onImported} />);
    await user.click(screen.getByRole("button", { name: "From URL" }));
    await user.type(screen.getByPlaceholderText(/moxfield\.com\/decks/i), "https://archidekt.com/decks/123456");
    await user.click(screen.getByRole("button", { name: "Import" }));
    await waitFor(() => expect(onImported).toHaveBeenCalledWith(name, [name], "open"));
    const raw = localStorage.getItem(STORAGE_KEY_PREFIX + name);
    expect(raw).not.toBeNull();
    const expected = [{
      name: "The Wandering Minstrel", sourcePrinting: { setCode: "fin", collectorNumber: "403" }, finishIntent: "foil",
    }];
    expect(JSON.parse(raw!).commander).toEqual(expected);
    expect(loadSavedDeck(name)?.commander).toEqual(expected);
  });

  it("saves an unmarked 60-card URL import when commander inference rejects", async () => {
    const user = userEvent.setup();
    const onImported = vi.fn();
    const name = "URL Plains";
    const rows = [{ name: "Plains", count: 60 }];
    mocks.fetchDeckFromUrl.mockResolvedValue(`Name: ${name}\n[Main]\n60 Plains`);
    vi.mocked(inferCommander).mockRejectedValueOnce(new Error("engine initialization failed"));
    render(<ImportDeckModal open onClose={vi.fn()} onImported={onImported} />);

    await user.click(screen.getByRole("button", { name: "From URL" }));
    await user.type(screen.getByPlaceholderText(/moxfield\.com\/decks/i), "https://moxfield.com/decks/abc");
    await user.click(screen.getByRole("button", { name: "Import" }));

    await waitFor(() => expect(onImported).toHaveBeenCalledWith(name, [name], "open"));
    expect(vi.mocked(inferCommander).mock.calls).toEqual([[rows]]);
    const saved = loadSavedDeck(name);
    expect(saved?.main).toEqual(rows);
    expect(saved?.commander).toBeUndefined();
  });

  const isamaru = { name: "Isamaru, Hound of Konda", count: 1 };

  it.each([
    ["60 Plains", "engine initialization failed", [{ name: "Plains", count: 60 }]],
    ["2000 Plains", "card database unavailable", [{ name: "Plains", count: 2000 }]],
    [
      `1 ${isamaru.name}\n2 The One Ring\n97 Plains`,
      "card database unavailable",
      [isamaru, { name: "The One Ring", count: 2 }, { name: "Plains", count: 97 }],
    ],
    [
      `1 ${isamaru.name}\n99 Plains`,
      "card database unavailable",
      [isamaru, { name: "Plains", count: 99 }],
    ],
  ] as const)("saves the exact pasted counts after inference rejects for %s", async (text, message, rows) => {
    const user = userEvent.setup();
    const onImported = vi.fn();
    const name = "Pasted Plains";
    mocks.canonicalCardNames.mockRejectedValue(new Error(message));
    vi.mocked(inferCommander).mockRejectedValueOnce(new Error(message));
    render(<ImportDeckModal open onClose={vi.fn()} onImported={onImported} />);

    fireEvent.change(screen.getByPlaceholderText(/Paste deck list here/i), { target: { value: `Name: ${name}\n[Main]\n${text}` } });
    await user.click(screen.getByRole("button", { name: "Import" }));

    await waitFor(() => expect(onImported).toHaveBeenCalledWith(name, [name], "open"));
    expect(mocks.canonicalCardNames).toHaveBeenCalledWith(rows.map(({ name }) => name));
    expect(vi.mocked(inferCommander).mock.calls).toEqual([[rows]]);
    const saved = loadSavedDeck(name);
    expect(saved?.main).toEqual(rows);
    expect(saved?.commander).toBeUndefined();
  });

  it("saves nothing for a list with too many cards", async () => {
    const user = userEvent.setup();
    const onImported = vi.fn();
    render(<ImportDeckModal open onClose={vi.fn()} onImported={onImported} />);

    await user.type(screen.getByPlaceholderText(/Paste deck list here/i), "2001 Plains");
    await user.click(screen.getByRole("button", { name: "Import" }));

    expect(await screen.findByText("Failed to import deck.")).toBeInTheDocument();
    expect(onImported).not.toHaveBeenCalled();
    expect(listSavedDeckNames()).toEqual([]);
  });

  it.each([true, false])("persists the Commander designation with explicit markup = %s", async (marked) => {
    const user = userEvent.setup();
    const onImported = vi.fn();
    const name = "Commander Paste";
    const plains = { name: "Plains", count: 99 };
    if (marked) {
      const failure = new Error("card database unavailable");
      mocks.canonicalCardNames.mockRejectedValue(failure);
      vi.mocked(inferCommander).mockRejectedValue(failure);
    } else {
      vi.mocked(inferCommander).mockResolvedValue(isamaru.name);
    }
    const text = marked
      ? `[Commander]\n1 ${isamaru.name}\n[Main]\n99 Plains`
      : `[Main]\n1 ${isamaru.name}\n99 Plains`;
    render(<ImportDeckModal open onClose={vi.fn()} onImported={onImported} />);

    fireEvent.change(screen.getByPlaceholderText(/Paste deck list here/i), { target: { value: `Name: ${name}\n${text}` } });
    await user.click(screen.getByRole("button", { name: "Import" }));

    await waitFor(() => expect(onImported).toHaveBeenCalledWith(name, [name], "open"));
    expect(mocks.canonicalCardNames).toHaveBeenCalled();
    expect(vi.mocked(inferCommander).mock.calls).toEqual(marked ? [] : [[[isamaru, plains]]]);
    const stored = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + name) ?? "{}");
    expect(stored).toMatchObject({ main: [plains], commander: [isamaru.name] });
  });

  it.each([
    [
      "translates a frontend-authored error key",
      IMPORT_ERROR_KEYS.offline,
      "URL imports are unavailable offline. Use Paste Text or From File instead.",
    ],
    [
      "shows a server-authored error verbatim",
      "Deck is private on Moxfield",
      "Deck is private on Moxfield",
    ],
  ])("%s when the URL import rejects", async (_name, message, shown) => {
    const user = userEvent.setup();
    mocks.fetchDeckFromUrl.mockRejectedValue(new Error(message));
    render(<ImportDeckModal open onClose={vi.fn()} onImported={vi.fn()} />);

    await user.click(screen.getByRole("button", { name: "From URL" }));
    await user.type(screen.getByPlaceholderText(/moxfield\.com\/decks/i), "https://moxfield.com/decks/abc");
    await user.click(screen.getByRole("button", { name: "Import" }));

    expect(await screen.findByText(shown)).toBeInTheDocument();
  });

  it("saves imported card names in the engine's canonical spelling", async () => {
    const user = userEvent.setup();
    const onImported = vi.fn();
    mocks.canonicalCardNames.mockImplementation(async (names: string[]) =>
      names.map((name) => {
        if (name === "Revival/Revenge" || name === "Revival // Revenge") return "Revival // Revenge";
        if (name === "Summon: Choco // Mog") return "Summon: Choco/Mog";
        return null;
      }),
    );
    render(<ImportDeckModal open onClose={vi.fn()} onImported={onImported} />);

    await user.type(
      screen.getByPlaceholderText(/Paste deck list here/i),
      "Name: Slash Deck\n[Main]\n1 Revival/Revenge\n1 Summon: Choco // Mog\n1 Revival // Revenge",
    );
    await user.click(screen.getByRole("button", { name: "Import" }));

    await waitFor(() => expect(onImported).toHaveBeenCalledWith("Slash Deck", ["Slash Deck"], "open"));
    const stored = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Slash Deck") ?? "{}");
    expect(stored.main).toEqual([
      { count: 2, name: "Revival // Revenge" },
      { count: 1, name: "Summon: Choco/Mog" },
    ]);
  });

  it("keeps pasted and file deck imports local while offline", async () => {
    const user = userEvent.setup();
    const onImported = vi.fn();
    class OfflineFileReader {
      result = `Name: File Deck\n[Main]\n1 Sol Ring\n${supplementaryText}`;
      onload: (() => void) | null = null;

      readAsText() {
        this.onload?.();
      }
    }
    vi.stubGlobal("FileReader", OfflineFileReader);
    useConnectivityStore.getState().setForcedOffline(true);
    render(<ImportDeckModal open onClose={vi.fn()} onImported={onImported} />);

    await user.click(screen.getByPlaceholderText(/Paste deck list here/i));
    await user.paste(`Name: Paste Deck\n[Main]\n1 Sol Ring\n${supplementaryText}`);
    await user.click(screen.getByRole("button", { name: "Import" }));
    await waitFor(() => expect(onImported).toHaveBeenCalledWith("Paste Deck", ["Paste Deck"], "open"));

    cleanup();
    render(<ImportDeckModal open onClose={vi.fn()} onImported={onImported} />);
    await user.click(screen.getByRole("button", { name: "From File" }));
    const fileInput = document.querySelector('input[type="file"]') as HTMLInputElement;
    await user.upload(fileInput, new File([""], "file-deck.txt", { type: "text/plain" }));

    await waitFor(() => expect(onImported).toHaveBeenCalledWith("File Deck", ["File Deck", "Paste Deck"], "open"));
    expect(loadSavedDeck("Paste Deck")).toMatchObject(registeredSections);
    expect(loadSavedDeck("File Deck")).toMatchObject(registeredSections);
    expect(mocks.fetchDeckFromUrl).not.toHaveBeenCalled();
  });

  it("derives the saved deck name from pasted metadata when the name field is empty", async () => {
    const onImported = vi.fn();
    render(
      <ImportDeckModal
        open
        onClose={vi.fn()}
        onImported={onImported}
      />,
    );

    await userEvent.type(
      screen.getByPlaceholderText(/Paste deck list here/i),
      `About
Name Lagomos Sacrifice Pauper Duel Commander

Commander
1x Lagomos, Hand of Hatred (DMU) 205

Deck
1x Abrade (VOW) 139`,
    );
    await userEvent.click(screen.getByRole("button", { name: "Import" }));

    await waitFor(() => {
      expect(onImported).toHaveBeenCalledWith(
        "Lagomos Sacrifice Pauper Duel Commander",
        ["Lagomos Sacrifice Pauper Duel Commander"],
        "open",
      );
    });
    expect(useAppNotificationStore.getState().notification).toEqual({
      title: "Deck imported",
      description: '"Lagomos Sacrifice Pauper Duel Commander" was added to your decks.',
    });
    expect(localStorage.getItem(
      STORAGE_KEY_PREFIX + "Lagomos Sacrifice Pauper Duel Commander",
    )).not.toBeNull();
  });

  it("shows an error when pasted text contains no recognizable cards", async () => {
    const onImported = vi.fn();
    render(
      <ImportDeckModal
        open
        onClose={vi.fn()}
        onImported={onImported}
      />,
    );

    await userEvent.type(
      screen.getByPlaceholderText(/Paste deck list here/i),
      "asdasd",
    );
    await userEvent.click(screen.getByRole("button", { name: "Import" }));

    expect(
      await screen.findByText(/couldn't find any cards/i),
    ).toBeInTheDocument();
    expect(onImported).not.toHaveBeenCalled();
  });

  it("lets the importer assign Oathbreaker and signature-spell slots", async () => {
    const user = userEvent.setup();
    const onImported = vi.fn();
    vi.mocked(isCardCommanderEligibleForFormat).mockImplementation(
      async (name) => name === "Daretti, Ingenious Iconoclast",
    );
    vi.mocked(signatureSpellSelectionPolicy).mockResolvedValue({
      type: "Required",
      data: { candidates: ["Scheming Symmetry", "Temporal Extortion"] },
    });
    render(
      <ImportDeckModal
        open
        onClose={vi.fn()}
        onImported={onImported}
      />,
    );

    await user.type(screen.getByPlaceholderText("Deck name"), "Daretti's Mirrors");
    await user.type(
      screen.getByPlaceholderText(/Paste deck list here/i),
      `Deck
1 Daretti, Ingenious Iconoclast
1 Scheming Symmetry
1 Temporal Extortion`,
    );
    await user.click(screen.getByLabelText("Set up as an Oathbreaker deck"));
    await user.click(screen.getByRole("button", { name: "Import" }));

    expect(await screen.findByLabelText("Oathbreaker")).toHaveValue(
      "Daretti, Ingenious Iconoclast",
    );
    await user.selectOptions(screen.getByLabelText("Signature spell"), "Scheming Symmetry");
    await user.click(screen.getByRole("button", { name: "Import Oathbreaker Deck" }));

    await waitFor(() => {
      expect(onImported).toHaveBeenCalledWith("Daretti's Mirrors", ["Daretti's Mirrors"], "open");
    });
    expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Daretti's Mirrors") ?? "{}")).toMatchObject({
      main: [{ count: 1, name: "Temporal Extortion" }],
      commander: ["Daretti, Ingenious Iconoclast"],
      signature_spell: ["Scheming Symmetry"],
      format: "Oathbreaker",
    });
  });

  it.each([true, false])("saves the printed Chandra after Oathbreaker confirmation (declared %s)", async (declared) => {
    const user = userEvent.setup();
    const onImported = vi.fn();
    const chandra = "Chandra, Torch of Defiance";
    const line = `1 ${chandra} (KLD) 110 *F*`;
    vi.mocked(isCardCommanderEligibleForFormat).mockImplementation(async (name) => name === chandra);
    vi.mocked(signatureSpellSelectionPolicy).mockResolvedValue({
      type: "Required", data: { candidates: ["Lightning Bolt"] },
    });
    render(<ImportDeckModal open onClose={vi.fn()} onImported={onImported} />);
    await user.type(screen.getByPlaceholderText("Deck name"), "Chandra's Bolt");
    await user.type(
      screen.getByPlaceholderText(/Paste deck list here/i),
      declared ? `Commander\n${line}\nDeck\n58 Mountain\n1 Lightning Bolt (M11) 149`
        : `Deck\n29 Mountain\n${line}\n1 Lightning Bolt (M11) 149\n29 Mountain`,
    );
    await user.click(screen.getByLabelText("Set up as an Oathbreaker deck"));
    await user.click(screen.getByRole("button", { name: "Import" }));
    expect(await screen.findByLabelText("Oathbreaker")).toHaveValue(chandra);
    await user.selectOptions(screen.getByLabelText("Signature spell"), "Lightning Bolt");
    await user.click(screen.getByRole("button", { name: "Import Oathbreaker Deck" }));
    await waitFor(() => expect(onImported).toHaveBeenCalledOnce());
    const saved = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Chandra's Bolt")!);
    expect(saved.format).toBe("Oathbreaker");
    expect(JSON.stringify(saved.main)).toBe('[{"count":58,"name":"Mountain"}]');
    expect(JSON.stringify(saved.sideboard)).toBe('[]');
    expect(saved.commander).toEqual([{ name: chandra, sourcePrinting: { setCode: "kld", collectorNumber: "110" }, finishIntent: "foil" }]);
    expect(saved.signature_spell).toEqual(["Lightning Bolt"]);
  });

  it("prefills the paste text and its error", () => {
    render(
      <ImportDeckModal open onClose={vi.fn()} onImported={vi.fn()} initialText={BOLT_LIST} initialError="Failed to import deck." />,
    );
    expect(screen.getByPlaceholderText(/Paste deck list here/i)).toHaveValue(BOLT_LIST);
    expect(screen.getByText("Failed to import deck.")).toBeInTheDocument();
  });

  it("keeps the import-only dialog without play buttons or the opponent catalog", () => {
    render(<ImportDeckModal open onClose={vi.fn()} onImported={vi.fn()} initialText={BOLT_LIST} />);
    expect(screen.getByRole("button", { name: "Import" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "From URL" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "From File" })).toBeInTheDocument();
    expect(screen.getByLabelText("Set up as an Oathbreaker deck")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Import & Play" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Play without saving" })).toBeNull();
    expect(useAiDeckCatalog).not.toHaveBeenCalled();
  });

  describe("play mode", () => {
    it("offers only the pasted list, without the URL and file imports that never launch", () => {
      render(<ImportDeckModal open onClose={vi.fn()} onImported={vi.fn()} initialText={BOLT_LIST} launchRequest={launchRequest(vi.fn())} />);

      expect(screen.getByPlaceholderText(/Paste deck list here/i)).toHaveValue(BOLT_LIST);
      expect(screen.getByRole("button", { name: "Import & Play" })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Play without saving" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "From URL" })).toBeNull();
      expect(screen.queryByRole("button", { name: "From File" })).toBeNull();
      expect(screen.queryByRole("button", { name: "Paste Text" })).toBeNull();
    });

    it("plays the list without saving it, against a Random opponent by default", async () => {
      const user = userEvent.setup();
      const onPlay = vi.fn();
      const onImported = vi.fn();
      render(<ImportDeckModal open onClose={vi.fn()} onImported={onImported} initialText={BOLT_LIST} launchRequest={launchRequest(onPlay)} />);

      expect(screen.queryByRole("button", { name: "Import" })).toBeNull();
      expect(screen.queryByLabelText("Set up as an Oathbreaker deck")).toBeNull();
      expect(useAiDeckCatalog).not.toHaveBeenCalled();
      await user.click(screen.getByRole("button", { name: "Play without saving" }));

      expect(await screen.findByText("Standard · Hard")).toBeInTheDocument();
      await waitFor(() => expect(screen.getByRole("button", { name: "Deck" })).toHaveTextContent("Random (1)"));
      expect(vi.mocked(useAiDeckCatalog).mock.lastCall?.[0]).toEqual(expect.objectContaining({ selectedFormat: "Standard" }));
      await user.click(screen.getByRole("button", { name: "Start game" }));

      expect(onPlay).toHaveBeenCalledOnce();
      const launch: ImportedDeckLaunch = onPlay.mock.calls[0][0];
      expect(launch).toMatchObject({ format: "Standard", difficulty: "Hard", opponent: "Random" });
      expect(launch.deck.name).toBeNull();
      expect(launch.deck.parsedDeck?.main).toEqual(BOLT_ROWS);
      expect(listSavedDeckNames()).toEqual([]);
      expect(onImported).not.toHaveBeenCalled();
    });

    it("saves the list, then launches the saved deck", async () => {
      const user = userEvent.setup();
      const onPlay = vi.fn();
      const onImported = vi.fn();
      render(<ImportDeckModal open onClose={vi.fn()} onImported={onImported} initialText={BOLT_LIST} launchRequest={launchRequest(onPlay)} />);

      await user.click(screen.getByRole("button", { name: "Import & Play" }));
      await waitFor(() => expect(screen.getByRole("button", { name: "Start game" })).toBeEnabled());
      await user.click(screen.getByRole("button", { name: "Start game" }));

      await waitFor(() => expect(onPlay).toHaveBeenCalledOnce());
      expect(onImported).toHaveBeenCalledWith("Bolt Deck", ["Bolt Deck"], "open");
      const launch: ImportedDeckLaunch = onPlay.mock.calls[0][0];
      expect(launch).toMatchObject({ format: "Standard", difficulty: "Hard", opponent: "Random" });
      expect(launch.deck.name).toBe("Bolt Deck");
      expect(launch.deck.parsedDeck?.main).toEqual(BOLT_ROWS);
      expect(launch.deck.parsedDeck).toEqual(loadSavedDeck("Bolt Deck"));
    });

    it("saves under a free name when the derived name is taken", async () => {
      const user = userEvent.setup();
      const onPlay = vi.fn();
      const original = JSON.stringify({ main: [{ name: "Plains", count: 60 }], sideboard: [] });
      localStorage.setItem(STORAGE_KEY_PREFIX + "Bolt Deck", original);
      render(<ImportDeckModal open onClose={vi.fn()} onImported={vi.fn()} initialText={BOLT_LIST} launchRequest={launchRequest(onPlay)} />);

      await user.click(screen.getByRole("button", { name: "Import & Play" }));
      await waitFor(() => expect(screen.getByRole("button", { name: "Start game" })).toBeEnabled());
      await user.click(screen.getByRole("button", { name: "Start game" }));

      await waitFor(() => expect(onPlay).toHaveBeenCalledOnce());
      expect(onPlay.mock.calls[0][0].deck.name).toBe("Bolt Deck 2");
      expect(onPlay.mock.calls[0][0].deck.parsedDeck.main).toEqual(BOLT_ROWS);
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Bolt Deck")).toBe(original);
    });

    it("launches against the picked opponent without touching the AI seat preferences", async () => {
      const user = userEvent.setup();
      const onPlay = vi.fn();
      render(<ImportDeckModal open onClose={vi.fn()} onImported={vi.fn()} initialText={BOLT_LIST} launchRequest={launchRequest(onPlay)} />);

      await user.click(screen.getByRole("button", { name: "Play without saving" }));
      await waitFor(() => expect(screen.getByRole("button", { name: "Deck" })).toHaveTextContent("Random (1)"));
      await user.click(screen.getByRole("button", { name: "Deck" }));
      await user.click(screen.getByRole("option", { name: /^Alpha/ }));
      await user.click(screen.getByRole("button", { name: "Start game" }));

      expect(onPlay).toHaveBeenCalledOnce();
      expect(onPlay.mock.calls[0][0].opponent).toBe("saved:Alpha");
      expect(usePreferencesStore.getState().aiSeats).toEqual(SEED_SEATS);
    });

    it("goes back to the import step with the text kept", async () => {
      const user = userEvent.setup();
      const onPlay = vi.fn();
      render(<ImportDeckModal open onClose={vi.fn()} onImported={vi.fn()} initialText={BOLT_LIST} launchRequest={launchRequest(onPlay)} />);

      await user.click(screen.getByRole("button", { name: "Import & Play" }));
      await user.click(await screen.findByRole("button", { name: "Back to import" }));

      expect(screen.getByRole("button", { name: "Import & Play" })).toBeInTheDocument();
      expect(screen.getByPlaceholderText(/Paste deck list here/i)).toHaveValue(BOLT_LIST);
      expect(listSavedDeckNames()).toEqual([]);
      expect(onPlay).not.toHaveBeenCalled();
    });

    it("shows the no-cards error instead of the launch step", async () => {
      const user = userEvent.setup();
      const onPlay = vi.fn();
      render(<ImportDeckModal open onClose={vi.fn()} onImported={vi.fn()} initialText="// none" launchRequest={launchRequest(onPlay)} />);

      await user.click(screen.getByRole("button", { name: "Play without saving" }));

      expect(await screen.findByText("Couldn't find any cards. Paste a deck in MTGA or .dck format.")).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Start game" })).toBeNull();
      expect(onPlay).not.toHaveBeenCalled();
    });

    it("blocks the start when no opponent deck is legal for the format", async () => {
      const user = userEvent.setup();
      mocks.buildDeckCatalog.mockResolvedValue([]);
      render(<ImportDeckModal open onClose={vi.fn()} onImported={vi.fn()} initialText={BOLT_LIST} launchRequest={launchRequest(vi.fn())} />);

      await user.click(screen.getByRole("button", { name: "Play without saving" }));

      expect(await screen.findByText(NO_LEGAL_DECKS)).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Start game" })).toBeDisabled();
    });

    it("shows loading, never the no-legal-decks warning, while the opponent catalog is pending", async () => {
      const user = userEvent.setup();
      mocks.buildDeckCatalog.mockReturnValue(new Promise(() => {}));
      render(<ImportDeckModal open onClose={vi.fn()} onImported={vi.fn()} initialText={BOLT_LIST} launchRequest={launchRequest(vi.fn())} />);
      const recorder = recordMutations();

      await user.click(screen.getByRole("button", { name: "Play without saving" }));

      expect(await screen.findByText("Analyzing decks…")).toBeInTheDocument();
      const seen = recorder.seen();
      recorder.disconnect();
      expect(seen.some((text) => text.includes("Analyzing decks…"))).toBe(true);
      expect(seen.filter((text) => text.includes(NO_LEGAL_DECKS))).toEqual([]);
      expect(screen.queryByText(NO_LEGAL_DECKS)).toBeNull();
      expect(screen.getByRole("button", { name: "Start game" })).toBeDisabled();
    });

    it("never shows an earlier staging's opponents for a new format", async () => {
      const user = userEvent.setup();
      const atraxa = "Atraxa, Praetors' Voice";
      render(
        <ImportDeckModal
          open
          onClose={vi.fn()}
          onImported={vi.fn()}
          initialText={`[Commander]\n1 ${atraxa}\n[Main]\n4 Plains`}
          launchRequest={launchRequest(vi.fn())}
        />,
      );

      await user.click(screen.getByRole("button", { name: "Play without saving" }));
      expect(await screen.findByText("Commander · Hard")).toBeInTheDocument();
      expect(await screen.findByText("Random (1)")).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "Back to import" }));

      fireEvent.change(screen.getByPlaceholderText(/Paste deck list here/i), { target: { value: BOLT_LIST } });
      const held = deferred<DeckCatalogCandidate[]>();
      mocks.buildDeckCatalog.mockReturnValue(held.promise);
      const recorder = recordMutations();
      recorder.reset();
      await user.click(screen.getByRole("button", { name: "Play without saving" }));

      expect(await screen.findByText("Standard · Hard")).toBeInTheDocument();
      expect(await screen.findByText("Analyzing decks…")).toBeInTheDocument();
      expect(recorder.seen().filter((text) => text.includes("Random (1)"))).toEqual([]);
      recorder.disconnect();

      await act(async () => held.resolve([candidate("Bravo")]));
      expect(await screen.findByText("Random (1)")).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "Deck" }));
      const options = within(screen.getByRole("listbox")).getAllByRole("option");
      expect(options.some((option) => /^Bravo/.test(option.textContent ?? ""))).toBe(true);
      expect(options.some((option) => /^Alpha/.test(option.textContent ?? ""))).toBe(false);
    });

    it("shows the generic error when preparation fails", async () => {
      const user = userEvent.setup();
      const onPlay = vi.fn();
      mocks.formatGate.mockRejectedValue(new Error("card database unavailable"));
      render(<ImportDeckModal open onClose={vi.fn()} onImported={vi.fn()} initialText={BOLT_LIST} launchRequest={launchRequest(onPlay)} />);

      await user.click(screen.getByRole("button", { name: "Play without saving" }));

      expect(await screen.findByText("Failed to import deck.")).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Start game" })).toBeNull();
      expect(onPlay).not.toHaveBeenCalled();
    });
  });

  describe("cross-tab saved-deck transactions", () => {
    beforeEach(async () => {
      installFifoWebLocks();
      await resetSavedDeckLibraryForTests();
    });

    afterEach(() => {
      uninstallWebLocks();
      setSavedDeckTxnLockWaitForTests(Number.POSITIVE_INFINITY);
    });

    it("a deck another writer creates under the chosen name while the import waits is not overwritten", async () => {
      const user = userEvent.setup();
      const onImported = vi.fn();
      let releaseHeld!: () => void;
      const held = new Promise<void>((resolve) => {
        releaseHeld = resolve;
      });
      const holder = withSavedDeckLibrary(async (txn) => {
        await held;
        writeSavedDeckData(txn, "Probe Deck", "OTHER-TAB");
      });
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).held).toHaveLength(1);
      });

      render(<ImportDeckModal open onClose={vi.fn()} onImported={onImported} />);
      await user.type(
        screen.getByPlaceholderText(/Paste deck list here/i),
        "About\nName Probe Deck\n\nDeck\n1x Abrade (VOW) 139",
      );
      await user.click(screen.getByRole("button", { name: "Import" }));
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).pending).toHaveLength(1);
      });
      releaseHeld();
      await holder;

      await waitFor(() => expect(onImported).toHaveBeenCalledWith("Probe Deck 2", ["Probe Deck", "Probe Deck 2"], "open"));
      expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Probe Deck")).toBe("OTHER-TAB");
      expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Probe Deck 2") ?? "{}").main).toEqual(
        expect.arrayContaining([expect.objectContaining({ name: "Abrade" })]),
      );
    });

    it("an import refused by a busy library keeps the modal open and writes nothing", async () => {
      const user = userEvent.setup();
      const onImported = vi.fn();
      let releaseHolder!: () => void;
      const held = new Promise<void>((resolve) => {
        releaseHolder = resolve;
      });
      const holder = withSavedDeckLibrary(() => held);
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).held).toHaveLength(1);
      });

      render(<ImportDeckModal open onClose={vi.fn()} onImported={onImported} />);
      const pasteText = "Name: Paste Deck\n[Main]\n1 Sol Ring";
      fireEvent.change(screen.getByPlaceholderText(/Paste deck list here/i), { target: { value: pasteText } });
      setSavedDeckTxnLockWaitForTests(50);
      await user.click(screen.getByRole("button", { name: "Import" }));

      await vi.waitFor(() => {
        expect(useAppNotificationStore.getState().notification?.title).toBe("Couldn't import deck");
      });
      expect(onImported).not.toHaveBeenCalled();
      expect(screen.getByPlaceholderText(/Paste deck list here/i)).toHaveValue(pasteText);
      expect(listSavedDeckNames()).toEqual([]);

      setSavedDeckTxnLockWaitForTests(Number.POSITIVE_INFINITY);
      releaseHolder();
      await holder;
    });
  });

  describe("closing and reopening while an import waits", () => {
    beforeEach(async () => {
      installFifoWebLocks();
      await resetSavedDeckLibraryForTests();
    });

    afterEach(() => {
      uninstallWebLocks();
    });

    function Harness({
      onImported,
      onClose,
      launchRequest,
      initialText,
    }: {
      onImported: (name: string, deckNames: string[], session: "open" | "dismissed") => void;
      onClose?: () => void;
      launchRequest?: ImportDeckLaunchRequest;
      initialText?: string;
    }) {
      const [open, setOpen] = useState(true);
      return (
        <>
          <button type="button" onClick={() => setOpen(true)}>reopen</button>
          <ImportDeckModal
            open={open}
            onClose={() => { onClose?.(); setOpen(false); }}
            onImported={onImported}
            launchRequest={launchRequest}
            initialText={initialText}
          />
        </>
      );
    }

    async function holdLibrary() {
      let release!: () => void;
      const held = new Promise<void>((resolve) => {
        release = resolve;
      });
      const holder = withSavedDeckLibrary(() => held);
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).held).toHaveLength(1);
      });
      return { release: async () => { release(); await holder; } };
    }

    async function waitForPendingSave() {
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).pending).toHaveLength(1);
      });
    }

    it("an Import & Play dismissed while its save waits never launches", async () => {
      const user = userEvent.setup();
      const onImported = vi.fn();
      const onPlay = vi.fn();
      render(<Harness onImported={onImported} initialText={BOLT_LIST} launchRequest={launchRequest(onPlay)} />);
      await user.click(screen.getByRole("button", { name: "Import & Play" }));
      await waitFor(() => expect(screen.getByRole("button", { name: "Start game" })).toBeEnabled());

      const library = await holdLibrary();
      await user.click(screen.getByRole("button", { name: "Start game" }));
      await waitForPendingSave();
      await user.click(screen.getByRole("button", { name: /cancel/i }));
      await user.click(screen.getByRole("button", { name: "reopen" }));
      await library.release();

      await waitFor(() => expect(onImported).toHaveBeenCalledWith("Bolt Deck", ["Bolt Deck"], "dismissed"));
      expect(loadSavedDeck("Bolt Deck")?.main).toEqual(BOLT_ROWS);
      expect(onPlay).not.toHaveBeenCalled();
      expect(screen.getByPlaceholderText(/Paste deck list here/i)).toBeInTheDocument();
    });

    it("cannot go back to the list while a started save waits", async () => {
      const user = userEvent.setup();
      const onPlay = vi.fn();
      render(<ImportDeckModal open onClose={vi.fn()} onImported={vi.fn()} initialText={BOLT_LIST} launchRequest={launchRequest(onPlay)} />);
      await user.click(screen.getByRole("button", { name: "Import & Play" }));
      await waitFor(() => expect(screen.getByRole("button", { name: "Start game" })).toBeEnabled());
      expect(screen.getByRole("button", { name: "Back to import" })).toBeEnabled();

      const library = await holdLibrary();
      await user.click(screen.getByRole("button", { name: "Start game" }));
      await waitForPendingSave();
      await user.click(screen.getByRole("button", { name: "Back to import" }));
      expect(screen.queryByPlaceholderText(/Paste deck list here/i)).toBeNull();
      expect(screen.getByRole("button", { name: "Back to import" })).toBeDisabled();
      await library.release();

      await waitFor(() => expect(onPlay).toHaveBeenCalledOnce());
    });

    it("a double Start saves and launches once", async () => {
      const user = userEvent.setup();
      const onPlay = vi.fn();
      render(<ImportDeckModal open onClose={vi.fn()} onImported={vi.fn()} initialText={BOLT_LIST} launchRequest={launchRequest(onPlay)} />);
      await user.click(screen.getByRole("button", { name: "Import & Play" }));
      await waitFor(() => expect(screen.getByRole("button", { name: "Start game" })).toBeEnabled());

      const library = await holdLibrary();
      const start = screen.getByRole("button", { name: "Start game" });
      await user.click(start);
      await waitForPendingSave();
      await user.click(start);
      await library.release();

      await waitFor(() => expect(onPlay).toHaveBeenCalledOnce());
      expect(listSavedDeckNames()).toEqual(["Bolt Deck"]);
    });

    it("an Oathbreaker confirmation dismissed while its save waits leaves the reopened modal open", async () => {
      const user = userEvent.setup();
      const onImported = vi.fn();
      vi.mocked(isCardCommanderEligibleForFormat).mockImplementation(
        async (name) => name === "Daretti, Ingenious Iconoclast",
      );
      vi.mocked(signatureSpellSelectionPolicy).mockResolvedValue({
        type: "Required",
        data: { candidates: ["Scheming Symmetry"] },
      });
      render(<Harness onImported={onImported} />);
      await user.type(screen.getByPlaceholderText("Deck name"), "Daretti's Mirrors");
      await user.type(
        screen.getByPlaceholderText(/Paste deck list here/i),
        "Deck\n1 Daretti, Ingenious Iconoclast\n1 Scheming Symmetry",
      );
      await user.click(screen.getByLabelText("Set up as an Oathbreaker deck"));
      await user.click(screen.getByRole("button", { name: "Import" }));
      expect(await screen.findByLabelText("Signature spell")).toHaveValue("Scheming Symmetry");

      const library = await holdLibrary();
      await user.click(screen.getByRole("button", { name: "Import Oathbreaker Deck" }));
      await waitForPendingSave();
      await user.click(screen.getByRole("button", { name: /cancel/i }));
      await user.click(screen.getByRole("button", { name: "reopen" }));
      await library.release();

      await waitFor(() => expect(onImported).toHaveBeenCalledWith("Daretti's Mirrors", ["Daretti's Mirrors"], "dismissed"));
      expect(screen.getByPlaceholderText(/Paste deck list here/i)).toBeInTheDocument();
    });

    it("an import that finishes after its host unmounts (without closing the modal first) is reported dismissed", async () => {
      const user = userEvent.setup();
      const onImported = vi.fn();
      let releaseHolder!: () => void;
      const held = new Promise<void>((resolve) => {
        releaseHolder = resolve;
      });
      const holder = withSavedDeckLibrary(() => held);
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).held).toHaveLength(1);
      });

      const r = render(<Harness onImported={onImported} />);
      await user.type(
        screen.getByPlaceholderText(/Paste deck list here/i),
        "Name: Paste Deck\n[Main]\n1 Sol Ring",
      );
      await user.click(screen.getByRole("button", { name: "Import" }));
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).pending).toHaveLength(1);
      });

      r.unmount();
      releaseHolder();
      await holder;

      await waitFor(() => expect(onImported).toHaveBeenCalledWith("Paste Deck", ["Paste Deck"], "dismissed"));
    });

    it("an import that finishes after the modal was closed and reopened leaves the reopened modal open", async () => {
      const user = userEvent.setup();
      const onImported = vi.fn();
      const onClose = vi.fn();
      let releaseHolder!: () => void;
      const held = new Promise<void>((resolve) => {
        releaseHolder = resolve;
      });
      const holder = withSavedDeckLibrary(() => held);
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).held).toHaveLength(1);
      });

      render(<Harness onImported={onImported} onClose={onClose} />);
      await user.type(
        screen.getByPlaceholderText(/Paste deck list here/i),
        "Name: Paste Deck\n[Main]\n1 Sol Ring",
      );
      await user.click(screen.getByRole("button", { name: "Import" }));
      await vi.waitFor(async () => {
        expect((await navigator.locks.query()).pending).toHaveLength(1);
      });

      await user.click(screen.getByRole("button", { name: /cancel/i }));
      await user.click(screen.getByRole("button", { name: "reopen" }));
      await user.type(screen.getByPlaceholderText(/Paste deck list here/i), "second session");

      releaseHolder();
      await holder;
      await waitFor(() => expect(onImported).toHaveBeenCalledWith("Paste Deck", ["Paste Deck"], "dismissed"));
      expect(onClose).toHaveBeenCalledTimes(1);
      expect(screen.getByPlaceholderText(/Paste deck list here/i)).toHaveValue("second session");
    });

    it("a URL import dismissed while its fetch is pending leaves the reopened modal open", async () => {
      const user = userEvent.setup();
      const onImported = vi.fn();
      const onClose = vi.fn();
      let releaseFetch!: (content: string) => void;
      mocks.fetchDeckFromUrl.mockImplementation(
        () => new Promise<string>((resolve) => { releaseFetch = resolve; }),
      );

      render(<Harness onImported={onImported} onClose={onClose} />);
      await user.click(screen.getByRole("button", { name: "From URL" }));
      await user.type(screen.getByPlaceholderText(/moxfield\.com\/decks/i), "https://moxfield.com/decks/abc");
      await user.click(screen.getByRole("button", { name: "Import" }));
      await vi.waitFor(() => expect(mocks.fetchDeckFromUrl).toHaveBeenCalled());

      await user.click(screen.getByRole("button", { name: /cancel/i }));
      await user.click(screen.getByRole("button", { name: "reopen" }));

      releaseFetch("Name: URL Deck\n[Main]\n1 Sol Ring\n");
      await waitFor(() =>
        expect(onImported).toHaveBeenCalledWith("URL Deck", ["URL Deck"], "dismissed"),
      );
      expect(onClose).toHaveBeenCalledTimes(1);
      expect(screen.queryByPlaceholderText(/Paste deck list here/i)).not.toBeNull();
    });

    it("a file import dismissed while its read is pending leaves the reopened modal open", async () => {
      const readers: Array<{ onload: (() => void) | null; result: string }> = [];
      class DeferredReader {
        result = `Name: File Deck\n[Main]\n1 Sol Ring\n${supplementaryText}`;
        onload: (() => void) | null = null;
        readAsText() {
          readers.push(this);
        }
      }
      vi.stubGlobal("FileReader", DeferredReader);
      const user = userEvent.setup();
      const onImported = vi.fn();
      const onClose = vi.fn();

      render(<Harness onImported={onImported} onClose={onClose} />);
      await user.click(screen.getByRole("button", { name: "From File" }));
      const fileInput = document.querySelector('input[type="file"]') as HTMLInputElement;
      await user.upload(fileInput, new File([""], "file-deck.txt", { type: "text/plain" }));
      expect(readers).toHaveLength(1);
      expect(onImported).not.toHaveBeenCalled();

      await user.click(screen.getByRole("button", { name: /cancel/i }));
      await user.click(screen.getByRole("button", { name: "reopen" }));
      readers[0].onload?.();

      await waitFor(() => expect(onImported).toHaveBeenCalledWith("File Deck", ["File Deck"], "dismissed"));
      expect(onClose).toHaveBeenCalledTimes(1);
      expect(screen.queryByPlaceholderText(/Paste deck list here/i)).not.toBeNull();
    });

    it("an Oathbreaker setup staged after the modal was dismissed does not open on the reopened modal", async () => {
      const user = userEvent.setup();
      const onImported = vi.fn();
      const resolvers: Array<(v: boolean) => void> = [];
      vi.mocked(isCardCommanderEligibleForFormat).mockImplementation(
        () => new Promise<boolean>((r) => { resolvers.push(r); }),
      );
      vi.mocked(signatureSpellSelectionPolicy).mockResolvedValue({
        type: "Required",
        data: { candidates: ["Scheming Symmetry"] },
      });

      render(<Harness onImported={onImported} />);
      await user.click(screen.getByLabelText("Set up as an Oathbreaker deck"));
      await user.type(
        screen.getByPlaceholderText(/Paste deck list here/i),
        "Deck\n1 Daretti, Ingenious Iconoclast",
      );
      await user.click(screen.getByRole("button", { name: "Import" }));
      await vi.waitFor(() => expect(resolvers.length).toBeGreaterThan(0));

      await user.click(screen.getByRole("button", { name: /cancel/i }));
      await user.click(screen.getByRole("button", { name: "reopen" }));
      await act(async () => {
        resolvers.forEach((r) => r(true));
      });

      expect(screen.queryByLabelText("Oathbreaker")).not.toBeInTheDocument();
      expect(screen.getByPlaceholderText(/Paste deck list here/i)).toBeInTheDocument();
      expect(signatureSpellSelectionPolicy).not.toHaveBeenCalled();
    });
  });
});

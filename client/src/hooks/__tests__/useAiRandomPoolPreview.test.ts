import "../../test/helpers/persistedStorage";

import { act, renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";

import { STORAGE_KEY_PREFIX } from "../../constants/storage";
import type { AiDeckCandidate } from "../../services/aiDeckCatalog";
import { emptyPoolSelection, folderPoolGroup } from "../../services/randomPoolSelection";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useAiRandomPoolPreview } from "../useAiRandomPoolPreview";
import { useDeckFolders } from "../useDeckFolders";

function candidate(id: string, overrides: Partial<AiDeckCandidate> = {}): AiDeckCandidate {
  return {
    id,
    name: id,
    source: { type: "precon", deckId: id, code: "TST" },
    deck: { main: [], sideboard: [] },
    coveragePct: 100,
    archetype: null,
    bracket: null,
    declaredBracket: null,
    comboDeclaration: { kind: "undeclared" },
    ...overrides,
  };
}

function ids(pool: readonly AiDeckCandidate[]): string[] {
  return pool.map((deck) => deck.id);
}

beforeEach(() => {
  localStorage.clear();
  usePreferencesStore.setState({
    aiBracketFilter: [],
    aiPoolSelection: emptyPoolSelection(),
    aiArchetypeFilter: "Any",
    aiCoverageFloor: 0,
  });
});

describe("useAiRandomPoolPreview", () => {
  describe("cEDH mode and selected format", () => {
    const candidates = [
      candidate("Cedh", { bracket: 5, declaredBracket: 5 }),
      candidate("Estimated", { bracket: 5, declaredBracket: null }),
      candidate("Casual", { bracket: 2 }),
    ];

    it("keeps only declared bracket-5 decks in a Commander cEDH table", () => {
      const { result } = renderHook(() =>
        useAiRandomPoolPreview(candidates, { selectedFormat: "Commander", cedhMode: true }),
      );
      expect(ids(result.current)).toEqual(["Cedh"]);
    });

    it("keeps every deck when cEDH mode is off", () => {
      const { result } = renderHook(() =>
        useAiRandomPoolPreview(candidates, { selectedFormat: "Commander", cedhMode: false }),
      );
      expect(ids(result.current)).toEqual(["Cedh", "Estimated", "Casual"]);
    });

    it("ignores cEDH mode outside the Commander family", () => {
      const { result } = renderHook(() =>
        useAiRandomPoolPreview(candidates, { selectedFormat: "Standard", cedhMode: true }),
      );
      expect(ids(result.current)).toEqual(["Cedh", "Estimated", "Casual"]);
    });
  });

  it("drops a saved deck moved into an excluded folder after mount", async () => {
    localStorage.setItem(STORAGE_KEY_PREFIX + "Burn", JSON.stringify({ main: [], sideboard: [] }));
    const candidates = [candidate("Burn", { source: { type: "saved" } }), candidate("P")];
    const { result, rerender } = renderHook(() => ({
      pool: useAiRandomPoolPreview(candidates, { selectedFormat: null, cedhMode: false }),
      folders: useDeckFolders(),
    }));

    let folderId = "";
    await act(async () => {
      folderId = (await result.current.folders.createFolder("F"))!.id;
      usePreferencesStore.setState({
        aiPoolSelection: { ...emptyPoolSelection(), excludedGroups: [folderPoolGroup(folderId)] },
      });
    });
    expect(ids(result.current.pool)).toEqual(["Burn", "P"]);

    await act(async () => {
      await result.current.folders.assignDeck("Burn", folderId);
    });
    rerender();
    expect(ids(result.current.pool)).toEqual(["P"]);
  });

  describe("coverage floor", () => {
    const candidates = [candidate("Low", { coveragePct: 60 }), candidate("High", { coveragePct: 95 })];

    it("keeps only decks at or above the floor", () => {
      usePreferencesStore.setState({ aiCoverageFloor: 90 });
      const { result } = renderHook(() =>
        useAiRandomPoolPreview(candidates, { selectedFormat: null, cedhMode: false }),
      );
      expect(ids(result.current)).toEqual(["High"]);
    });

    it("keeps every deck with no floor", () => {
      const { result } = renderHook(() =>
        useAiRandomPoolPreview(candidates, { selectedFormat: null, cedhMode: false }),
      );
      expect(ids(result.current)).toEqual(["Low", "High"]);
    });
  });

  describe("archetype filter", () => {
    const candidates = [candidate("Agg", { archetype: "Aggro" }), candidate("Ctl", { archetype: "Control" })];

    it("keeps only decks of the preferred archetype", () => {
      usePreferencesStore.setState({ aiArchetypeFilter: "Aggro" });
      const { result } = renderHook(() =>
        useAiRandomPoolPreview(candidates, { selectedFormat: null, cedhMode: false }),
      );
      expect(ids(result.current)).toEqual(["Agg"]);
    });

    it("keeps every deck for Any", () => {
      const { result } = renderHook(() =>
        useAiRandomPoolPreview(candidates, { selectedFormat: null, cedhMode: false }),
      );
      expect(ids(result.current)).toEqual(["Agg", "Ctl"]);
    });
  });
});

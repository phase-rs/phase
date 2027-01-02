import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createRef } from "react";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";

import { DeckStack } from "../DeckStack";
import * as scryfall from "../../../services/scryfall";
import type { ScryfallCard } from "../../../services/scryfall";

vi.mock("../../../hooks/useCardImage", () => ({
  useCardImage: () => ({ src: null, isLoading: false }),
}));

class ResizeObserverMock {
  observe(): void {}
  disconnect(): void {}
  unobserve(): void {}
}

function makeCard(
  name: string,
  typeLine: string,
  cmc = 0,
  oracleText?: string,
): ScryfallCard {
  return {
    id: name.toLowerCase(),
    name,
    mana_cost: "",
    cmc,
    type_line: typeLine,
    color_identity: [],
    legalities: {},
    oracle_text: oracleText,
  };
}

function getRequiredParent(
  element: HTMLElement,
  label: string,
): HTMLElement {
  const parent = element.parentElement;
  if (!parent) {
    throw new Error(`Missing parent element for ${label}`);
  }
  return parent;
}

function getTileByRemoveTitle(cardName: string): HTMLElement {
  const removeButton = screen.getByTitle(`Remove one ${cardName}`);
  return getRequiredParent(
    getRequiredParent(removeButton, `remove button for ${cardName}`),
    `tile for ${cardName}`,
  );
}

function expectDocumentOrder(before: HTMLElement, after: HTMLElement): void {
  expect(
    before.compareDocumentPosition(after) & Node.DOCUMENT_POSITION_FOLLOWING,
  ).toBeTruthy();
}

describe("DeckStack", () => {
  beforeEach(() => {
    vi.stubGlobal("ResizeObserver", ResizeObserverMock);
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("renders each card as its own stack tile with its own count badge", () => {
    render(
      <DeckStack
        deck={{
          main: [
            { name: "Banishing Light", count: 2 },
            { name: "Leyline of Hope", count: 3 },
            { name: "Forest", count: 24 },
          ],
          sideboard: [],
        }}
        commanders={[]}
        cardDataCache={
          new Map([
            ["Banishing Light", makeCard("Banishing Light", "Enchantment")],
            ["Leyline of Hope", makeCard("Leyline of Hope", "Enchantment")],
            ["Forest", makeCard("Forest", "Basic Land — Forest")],
          ])
        }
        onAddCard={vi.fn()}
        canAddCard={() => true}
        onRemoveCard={vi.fn()}
        onMoveCard={vi.fn()}
        onRemoveCommander={vi.fn()}
        groupMode="type"
      />,
    );

    const forestTile = getTileByRemoveTitle("Forest");
    const leylineTile = getTileByRemoveTitle("Leyline of Hope");
    const banishingTile = getTileByRemoveTitle("Banishing Light");

    expect(screen.getByTitle("Add one Forest")).toBeInTheDocument();
    expect(forestTile.textContent).toContain("24");
    expect(forestTile.textContent).toContain("Forest");
    expect(forestTile.textContent).not.toContain("Leyline of Hope");
    expect(forestTile.textContent).not.toContain("Banishing Light");

    expect(leylineTile.textContent).toContain("3");
    expect(leylineTile.textContent).toContain("Leyline of Hope");
    expect(leylineTile.textContent).not.toContain("Forest");

    expect(banishingTile.textContent).toContain("2");
    expect(banishingTile.textContent).toContain("Banishing Light");
    expect(banishingTile.textContent).not.toContain("Forest");
  });

  it("sorts by type first, then cmc, then name, with lands after spells", () => {
    render(
      <DeckStack
        deck={{
          main: [
            { name: "Plains", count: 20 },
            { name: "Ajani's Pridemate", count: 4 },
            { name: "Leyline of Hope", count: 3 },
            { name: "Banishing Light", count: 2 },
            { name: "Healer's Hawk", count: 4 },
            { name: "Angel of Vitality", count: 1 },
          ],
          sideboard: [],
        }}
        commanders={[]}
        cardDataCache={
          new Map([
            ["Plains", makeCard("Plains", "Basic Land — Plains")],
            ["Ajani's Pridemate", makeCard("Ajani's Pridemate", "Creature", 2)],
            ["Angel of Vitality", makeCard("Angel of Vitality", "Creature", 2)],
            ["Leyline of Hope", makeCard("Leyline of Hope", "Enchantment", 4)],
            ["Banishing Light", makeCard("Banishing Light", "Enchantment", 3)],
            ["Healer's Hawk", makeCard("Healer's Hawk", "Creature", 1)],
          ])
        }
        onAddCard={vi.fn()}
        canAddCard={() => true}
        onRemoveCard={vi.fn()}
        onMoveCard={vi.fn()}
        onRemoveCommander={vi.fn()}
        groupMode="type"
      />,
    );

    const ajaniTile = getTileByRemoveTitle("Ajani's Pridemate");
    const angelTile = getTileByRemoveTitle("Angel of Vitality");
    const hawkTile = getTileByRemoveTitle("Healer's Hawk");
    const leylineTile = getTileByRemoveTitle("Leyline of Hope");
    const banishingTile = getTileByRemoveTitle("Banishing Light");
    const plainsTile = getTileByRemoveTitle("Plains");

    expect(screen.getByText("Creatures")).toBeInTheDocument();
    expect(screen.getByText("Enchantments")).toBeInTheDocument();
    expect(screen.getByText("Lands")).toBeInTheDocument();
    expect(screen.getByTitle("Add one Ajani's Pridemate")).toBeEnabled();
    expect(screen.queryByText("MD")).not.toBeInTheDocument();
    expect(screen.queryByText("SB")).not.toBeInTheDocument();

    expectDocumentOrder(hawkTile, ajaniTile);
    expectDocumentOrder(ajaniTile, angelTile);
    expectDocumentOrder(angelTile, banishingTile);
    expectDocumentOrder(banishingTile, leylineTile);
    expectDocumentOrder(banishingTile, plainsTile);
  });

  it("keeps the add button enabled for main-deck cards regardless of copy count", () => {
    // Copy-limit legality is enforced by evaluateDeckCompatibility, not the stack UI.
    render(
      <DeckStack
        deck={{
          main: [{ name: "Relentless Rats", count: 5 }],
          sideboard: [],
        }}
        commanders={[]}
        cardDataCache={
          new Map([
            ["Relentless Rats", makeCard("Relentless Rats", "Creature — Rat", 3)],
          ])
        }
        onAddCard={vi.fn()}
        canAddCard={() => true}
        onRemoveCard={vi.fn()}
        onMoveCard={vi.fn()}
        onRemoveCommander={vi.fn()}
        groupMode="type"
      />,
    );

    expect(screen.getByTitle("Add one Relentless Rats")).toBeEnabled();
  });

  it("does not disable the add button at an override cap — engine validates copies", () => {
    render(
      <DeckStack
        deck={{ main: [{ name: "Seven Dwarves", count: 7 }], sideboard: [] }}
        commanders={[]}
        cardDataCache={
          new Map([["Seven Dwarves", makeCard("Seven Dwarves", "Creature — Dwarf", 4)]])
        }
        onAddCard={vi.fn()}
        canAddCard={() => true}
        onRemoveCard={vi.fn()}
        onMoveCard={vi.fn()}
        onRemoveCommander={vi.fn()}
        groupMode="type"
      />,
    );
    expect(screen.getByTitle("Add one Seven Dwarves")).toBeEnabled();
  });

  it("keeps the add button enabled in singleton formats — engine validates copies", () => {
    render(
      <DeckStack
        deck={{
          main: [{ name: "Sol Ring", count: 1 }],
          sideboard: [],
        }}
        commanders={[]}
        cardDataCache={
          new Map([["Sol Ring", makeCard("Sol Ring", "Artifact", 1)]])
        }
        format="Commander"
        onAddCard={vi.fn()}
        canAddCard={() => true}
        onRemoveCard={vi.fn()}
        onMoveCard={vi.fn()}
        onRemoveCommander={vi.fn()}
        groupMode="type"
      />,
    );

    expect(screen.getByTitle("Add one Sol Ring")).toBeEnabled();
  });

  it("disables the add button when the engine says the card is at its copy limit", () => {
    // The counterpart to the three cases above: those prove the stack never
    // derives a ceiling of its own, this proves it does honour the one the
    // engine hands it. Without this case every test here supplies a predicate
    // that returns true, so they would all still pass if DeckStack dropped the
    // engine's answer on the floor.
    const canAddCard = vi.fn(() => false);
    render(
      <DeckStack
        deck={{ main: [{ name: "Sol Ring", count: 1 }], sideboard: [] }}
        commanders={[]}
        cardDataCache={new Map([["Sol Ring", makeCard("Sol Ring", "Artifact", 1)]])}
        format="Commander"
        onAddCard={vi.fn()}
        canAddCard={canAddCard}
        onRemoveCard={vi.fn()}
        onMoveCard={vi.fn()}
        onRemoveCommander={vi.fn()}
        groupMode="type"
      />,
    );

    // At the limit the control stays on screen but goes inert, and its title
    // explains why rather than still offering the add.
    expect(screen.queryByTitle("Add one Sol Ring")).not.toBeInTheDocument();
    expect(screen.getByTitle("Sol Ring is at the copy limit")).toBeDisabled();
    expect(canAddCard).toHaveBeenCalledWith("Sol Ring");
  });

  it("moves a second-section card back to the main deck via its move button", () => {
    // The recovery path for the Commander 'maybeboard trap': a card parked in
    // the second section must be returnable to the main deck from the stack.
    const onMoveCard = vi.fn();
    render(
      <DeckStack
        deck={{
          main: [{ name: "Sol Ring", count: 1 }],
          sideboard: [{ name: "Arcane Signet", count: 1 }],
        }}
        commanders={[]}
        cardDataCache={
          new Map([
            ["Sol Ring", makeCard("Sol Ring", "Artifact", 1)],
            ["Arcane Signet", makeCard("Arcane Signet", "Artifact", 2)],
          ])
        }
        onAddCard={vi.fn()}
        canAddCard={() => true}
        onRemoveCard={vi.fn()}
        onMoveCard={onMoveCard}
        onRemoveCommander={vi.fn()}
        groupMode="type"
      />,
    );

    fireEvent.click(
      screen.getByRole("button", { name: /move one arcane signet to main/i }),
    );
    expect(onMoveCard).toHaveBeenCalledWith(expect.objectContaining({ name: "Arcane Signet", count: 1 }), "sideboard");
  });

  it("renders separate labelled tiles and increments the clicked printing", () => {
    const one = { count: 4, name: "Forest", sourcePrinting: { setCode: "one", collectorNumber: "276" } };
    const dmu = { count: 3, name: "Forest", sourcePrinting: { setCode: "dmu", collectorNumber: "277" } };
    const onAddCard = vi.fn();
    const consoleError = vi.spyOn(console, "error");
    try {
      render(
        <DeckStack deck={{ main: [one, dmu], sideboard: [{ ...one, count: 1 }] }}
          commanders={[]} cardDataCache={new Map()} onAddCard={onAddCard}
          canAddCard={() => true} onRemoveCard={vi.fn()} onMoveCard={vi.fn()}
          onRemoveCommander={vi.fn()} groupMode="type" />,
      );
      expect(screen.getByText("ONE 276")).toBeInTheDocument();
      expect(screen.getByText("DMU 277")).toBeInTheDocument();
      expect(consoleError.mock.calls.flat().join(" ")).not.toContain("same key");
      // The main tiles share a name, so each control names its printing.
      expect(screen.getByTitle("Add one Forest (ONE 276)")).toBeInTheDocument();
      expect(screen.getByTitle("Remove one Forest")).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Remove one Forest (DMU 277)" })).toBeInTheDocument();
      fireEvent.click(screen.getByRole("button", { name: "Add one Forest (DMU 277)" }));
      expect(onAddCard).toHaveBeenCalledWith(expect.objectContaining(dmu));
    } finally {
      consoleError.mockRestore();
    }
  });

  it("moves the foil copy of a shared printing by its accessible label", () => {
    const witness = { count: 1, name: "Eternal Witness", sourcePrinting: { setCode: "cmm", collectorNumber: "286" } };
    const foil = { ...witness, finishIntent: "foil" as const };
    const onMoveCard = vi.fn();
    render(
      <DeckStack deck={{ main: [witness, foil], sideboard: [] }}
        commanders={[]} cardDataCache={new Map()} onAddCard={vi.fn()}
        canAddCard={() => true} onRemoveCard={vi.fn()} onMoveCard={onMoveCard}
        onRemoveCommander={vi.fn()} groupMode="type" />,
    );
    expect(screen.getByText("CMM 286")).toBeVisible();
    expect(screen.getByText("CMM 286 · Foil")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: /^move one Eternal Witness \(CMM 286 · Foil\)/i }));
    expect(onMoveCard).toHaveBeenCalledWith(expect.objectContaining(foil), "main");
  });

  it("offers finish for the clicked sideboard printing and leaves the commander art-only", async () => {
    const name = "Eternal Witness";
    const sideboard = { name, count: 2, sourcePrinting: { setCode: "cmm", collectorNumber: "286" } };
    vi.spyOn(scryfall, "resolveOracleIdSync").mockReturnValue("30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c");
    vi.spyOn(scryfall, "hasAlternatePrintingsSync").mockReturnValue(true);
    vi.spyOn(scryfall, "getCardPrintings").mockResolvedValue([{
      id: "39704000-65d3-4d39-849e-a3b617376bbc", set: "cmm", set_name: "Commander Masters",
      collector_number: "286", games: ["paper", "mtgo"], finishes: ["nonfoil", "foil"],
      released_at: "2023-08-04", border_color: "black", frame_effects: [], full_art: false, faces: [],
    }]);
    const onChangePrinting = vi.fn();
    render(<DeckStack
      deck={{ main: [], sideboard: [sideboard] }} commanders={[name]}
      cardDataCache={new Map([[name, makeCard(name, "Creature", 3)]])}
      onAddCard={vi.fn()} canAddCard={() => true} onRemoveCard={vi.fn()} onMoveCard={vi.fn()}
      onRemoveCommander={vi.fn()} onChangePrinting={onChangePrinting} groupMode="type"
    />);

    fireEvent.contextMenu(screen.getByRole("button", { name: `Remove ${name} as commander` }));
    expect(screen.getByRole("menuitem", { name: "Choose Art…" })).toBeVisible();
    expect(screen.queryByRole("menuitemradio")).not.toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });

    fireEvent.contextMenu(getTileByRemoveTitle(name));
    fireEvent.click(await screen.findByRole("menuitemradio", { name: "Foil" }));
    expect(onChangePrinting).toHaveBeenCalledWith(
      { entry: expect.objectContaining(sideboard), section: "sideboard" }, "foil",
    );
  });

  it("returns focus to the durable deck surface after the art picker closes", async () => {
    vi.spyOn(scryfall, "resolveOracleIdSync").mockReturnValue("oracle-1");
    vi.spyOn(scryfall, "hasAlternatePrintingsSync").mockReturnValue(true);
    vi.spyOn(scryfall, "getCardPrintings").mockResolvedValue([]);
    const deckSurfaceRef = createRef<HTMLElement>();

    render(
      <>
        <section ref={deckSurfaceRef} tabIndex={-1} aria-label="Deck surface" />
        <DeckStack
          deck={{ main: [{ name: "Sol Ring", count: 1 }], sideboard: [] }}
          commanders={[]}
          cardDataCache={
            new Map([["Sol Ring", makeCard("Sol Ring", "Artifact", 1)]])
          }
          onAddCard={vi.fn()}
          canAddCard={() => true}
          onRemoveCard={vi.fn()}
          onMoveCard={vi.fn()}
          onRemoveCommander={vi.fn()}
          groupMode="type"
          pickerReturnFocusRef={deckSurfaceRef}
        />
      </>,
    );

    fireEvent.contextMenu(getTileByRemoveTitle("Sol Ring"), {
      clientX: 20,
      clientY: 20,
    });
    fireEvent.click(screen.getByRole("menuitem", { name: "Choose Art…" }));

    const dialog = screen.getByRole("dialog", { name: "Choose Art" });
    expect(dialog).toBeInTheDocument();
    fireEvent.keyDown(dialog, { key: "Escape" });

    await waitFor(() => expect(deckSurfaceRef.current).toHaveFocus());
  });

  it("renders a dedicated companion lane outside main count and promotes eligible main/sideboard tiles without overlapping the commander button", () => {
    const lurrus = { name: "Lurrus of the Dream-Den", count: 1 };
    const kaheera = { name: "Kaheera, the Orphanguard", count: 1 };
    const onSetAsCommander = vi.fn();
    const onSetAsCompanion = vi.fn();
    const onRemoveCompanion = vi.fn();
    render(
      <DeckStack
        deck={{ main: [lurrus], sideboard: [kaheera], companion: "Gyruda, Doom of Depths" }}
        commanders={[]}
        cardDataCache={new Map([
          [lurrus.name, makeCard(lurrus.name, "Creature", 3)],
          [kaheera.name, makeCard(kaheera.name, "Creature", 3)],
          ["Gyruda, Doom of Depths", makeCard("Gyruda, Doom of Depths", "Creature", 6)],
        ])}
        onAddCard={vi.fn()}
        canAddCard={() => true}
        onRemoveCard={vi.fn()}
        onMoveCard={vi.fn()}
        onRemoveCommander={vi.fn()}
        onRemoveCompanion={onRemoveCompanion}
        onSetAsCommander={onSetAsCommander}
        isCommanderEligible={(name) => name === lurrus.name}
        onSetAsCompanion={onSetAsCompanion}
        isCompanionEligible={(name) => name === lurrus.name || name === kaheera.name}
        groupMode="type"
      />,
    );

    // Companion stays outside the Main badge count (1 main, not 2).
    expect(screen.getByText("Main 1")).toBeInTheDocument();
    expect(document.querySelector("[data-companion-row]")).not.toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Remove Gyruda, Doom of Depths as companion" }));
    expect(onRemoveCompanion).toHaveBeenCalledOnce();

    // When both buttons show on the same card (all 10 companions are legendary),
    // the companion button shifts left (right-10) so it does not overlap ♛ (right-2).
    const cmdBtn = screen.getByRole("button", { name: `Make ${lurrus.name} the commander` });
    const compMainBtn = screen.getByRole("button", { name: `Make ${lurrus.name} the companion` });
    expect(cmdBtn.className).toContain("right-2");
    expect(compMainBtn.className).toContain("right-10");
    fireEvent.click(compMainBtn);
    expect(onSetAsCompanion).toHaveBeenCalledWith(expect.objectContaining(lurrus), "main");

    // Sideboard eligible card shows only the companion button at right-2.
    const compSideBtn = screen.getByRole("button", { name: `Make ${kaheera.name} the companion` });
    expect(compSideBtn.className).toContain("right-2");
    fireEvent.click(compSideBtn);
    expect(onSetAsCompanion).toHaveBeenCalledWith(expect.objectContaining(kaheera), "sideboard");
  });
});

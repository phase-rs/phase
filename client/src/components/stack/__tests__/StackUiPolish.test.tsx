import { act, type ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";

import { StackDisplay } from "../StackDisplay.tsx";
import { StackEntry } from "../StackEntry.tsx";
import {
  stackFanStepPx, stackNameTagHitHeightPx, stackNameTagHitTopPx,
  stackNameTagTopPx, stackNameTitleFontPx, stackTargetsChipHeightPx, stackChipFontPx,
  stackNameTagPillOffsetPx, stackCornerBadgeTopPx, stackNameTagPillHeightPx, stackCornerBadgeLineHeightPx,
} from "../stackLayout.ts";
import i18n from "../../../i18n/index.ts";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { holdsFullControl, usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import type { StackEntryDisplay } from "../../../adapter/types.ts";
import { buildStackEntry, buildTargetSelectionProgress, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";

const { dispatchActionMock, imageState } = vi.hoisted(() => ({
  dispatchActionMock: vi.fn(),
  imageState: { src: "/test-card.png" as string | null },
}));
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: imageState.src, isLoading: false }),
}));
vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children }: { children: ReactNode }) => <div>{children}</div>,
}));

const cardSize = { width: 112, height: 156 };
const entry = buildStackEntry({
  id: 50, source_id: 1050, controller: 0,
  kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } },
});
// Display-projection fixtures, not a claim to generate these targets in a game.
const details: StackEntryDisplay = {
  source_name: "Fireball", kind_label: "Spell", controller: 1,
  targets: [
    { target: { Player: 0 }, label: "You" },
    { target: { Player: 1 }, label: "Opponent" },
    { target: { Object: 90 }, label: "Grizzly Bears" },
    { target: { Object: 91 }, label: "Serra Angel" },
  ],
};

let preferences = usePreferencesStore.getState();
let multiplayer = useMultiplayerStore.getState();
let ui = useUiStore.getState();
let persisted: string | null;
const viewport = { width: window.innerWidth, height: window.innerHeight };

beforeEach(() => {
  preferences = usePreferencesStore.getState();
  multiplayer = useMultiplayerStore.getState();
  ui = useUiStore.getState();
  persisted = localStorage.getItem("phase-preferences");
  usePreferencesStore.setState({ ...usePreferencesStore.getInitialState(), language: "en" });
  useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false, playerNames: new Map() });
  useUiStore.setState(useUiStore.getInitialState());
  useGameStore.getState().reset();
  dispatchActionMock.mockClear();
  imageState.src = "/test-card.png";
});

afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
  usePreferencesStore.setState(preferences);
  useMultiplayerStore.setState(multiplayer);
  useUiStore.setState(ui);
  if (persisted === null) localStorage.removeItem("phase-preferences");
  else localStorage.setItem("phase-preferences", persisted);
  Object.defineProperty(window, "innerWidth", { configurable: true, value: viewport.width });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: viewport.height });
  vi.useRealTimers();
  vi.restoreAllMocks();
});

function mountEntry(rowDetails = details) {
  setGameStoreForTest({
    gameMode: "ai",
    gameState: gameStateFactory.withStack(entry).targetSelection({
      selection: buildTargetSelectionProgress({ current_legal_targets: [{ Object: entry.id }] }),
    }).build(),
  });
  render(<StackEntry entry={entry} index={0} isTop cardSize={cardSize} details={rowDetails} />);
  return screen.getByRole("group", { name: "Fireball" });
}

function seedPanel() {
  const entries = [10, 11, 12].map((id) => buildStackEntry({
    id, source_id: id + 1000, controller: 0,
    kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } },
  }));
  const state = gameStateFactory.withStack(...entries).params({ derived: {
    stack_display_groups: [
      { representative: 10, count: 2, member_ids: [10, 11] },
      { representative: 12, count: 1, member_ids: [12] },
    ],
    stack_entry_details: {
      "10": { source_name: "Opt", kind_label: "Spell", controller: 0 },
      "11": { source_name: "Opt", kind_label: "Spell", controller: 0 },
      "12": { source_name: "Shock", kind_label: "Spell", controller: 1 },
    },
  } }).build();
  setGameStoreForTest({ gameState: state });
  usePreferencesStore.setState({ showOwnerPrintings: false });
  return state;
}

describe("stack target overflow", () => {
  it("names the first two targets on one chip and counts the rest, inside a 44px button", () => {
    mountEntry();
    const more = screen.getByRole("button", { name: "+2 more" });
    // The button is the transparent 44px target; the visible control is the chip at its top.
    expect(more).toHaveClass("min-h-11", "min-w-11", "bg-transparent", "items-start");
    expect(more.className).not.toContain("ring-");
    const chip = within(more).getByTestId("stack-targets-chip");
    expect(chip).toHaveTextContent(/^\u2192 You, Opp 2 \+2$/);
    expect(chip).toHaveClass("max-w-full", "rounded");
    // Only the names truncate; the count never does, so a long name cannot hide it.
    expect(chip.firstElementChild).toHaveClass("truncate", "min-w-0");
    const count = within(chip).getByTestId("stack-targets-count");
    expect(count).toHaveTextContent(/^\+2$/);
    expect(count).toHaveClass("shrink-0");
    expect(count.className).not.toContain("truncate");
    expect(Number.parseFloat(chip.style.height)).toBe(stackTargetsChipHeightPx(cardSize.height));
    expect(more).toHaveAccessibleName("+2 more");
    expect(more.getAttribute("title")).toContain("Serra Angel");
  });
  it("puts the targets button in a fixed row at the name pill's left edge, above the scrolling details", () => {
    mountEntry();
    const column = screen.getByTestId("stack-spell-column");
    const details = screen.getByTestId("stack-spell-details");
    expect(column).toHaveClass("flex", "flex-col");
    expect(column.style.left).toBe("7px");
    expect(column.className).not.toContain("pl-12");
    // The button row does not scroll: scrolling the modes never slides it under the name row.
    const buttonRow = column.firstElementChild!;
    expect(buttonRow).toHaveClass("shrink-0");
    expect(buttonRow.firstElementChild).toBe(screen.getByRole("button", { name: "+2 more" }));
    expect(details.parentElement).toBe(column);
    expect(details).toHaveClass("overflow-y-auto", "flex-1", "min-h-0");
    expect(details).not.toContainElement(screen.getByRole("button", { name: "+2 more" }));
    expect(within(column).getAllByText(/\u2192/)).toHaveLength(1);
  });
  it("lists every target on the chip, with no count, when none is hidden", () => {
    mountEntry({ ...details, targets: details.targets?.slice(0, 2) });
    const all = screen.getByRole("button", { name: "All targets" });
    expect(within(all).getByTestId("stack-targets-chip")).toHaveTextContent(/^\u2192 You, Opp 2$/);
  });
  it("names a player target like the controller pill when the engine only knows \"Player N\"", () => {
    // The WASM engine has no lobby names, so it labels players "Player 0" and "Player 1".
    mountEntry({
      ...details,
      targets: [
        { target: { Player: 0 }, label: "Player 0" },
        { target: { Player: 1 }, label: "Player 1" },
        { target: { Object: 90 }, label: "Grizzly Bears" },
      ],
    });
    const chip = screen.getByTestId("stack-targets-chip");
    expect(chip).toHaveTextContent(/^\u2192 You, Opp 2 \+1$/);
    expect(screen.getByTestId("stack-spell-details")).not.toHaveTextContent("Player");
  });
  it("draws keyboard focus as an outline, which forced-colors mode keeps, not a box-shadow ring", () => {
    mountEntry();
    const more = screen.getByRole("button", { name: "+2 more" });
    const chip = within(more).getByTestId("stack-targets-chip");
    const pill = within(screen.getByRole("button", { name: "Opp 2" })).getByTestId("stack-controller-name-pill");
    for (const el of [chip, pill]) {
      expect(el).toHaveClass("group-focus-visible:outline", "group-focus-visible:outline-2", "group-focus-visible:outline-white");
      expect(el.className).not.toContain("group-focus-visible:ring");
    }
  });

  it("opens all engine-provided targets without selecting the eligible entry, and restores focus", () => {
    const row = mountEntry();
    // Positive reach control: this is a selectable entry, not an inert fixture.
    fireEvent.click(row);
    expect(dispatchActionMock).toHaveBeenCalledWith({ type: "ChooseTarget", data: { target: { Object: 50 } } });
    dispatchActionMock.mockClear();
    expect(screen.getByTestId("stack-targets-chip")).toHaveTextContent("\u2192 You, Opp 2 +2");
    expect(screen.queryByText(/Grizzly Bears/)).not.toBeInTheDocument();
    const more = screen.getByRole("button", { name: "+2 more" });
    fireEvent.pointerDown(more, { pointerType: "touch" });
    fireEvent.click(more);
    const dialog = screen.getByRole("dialog", { name: "All targets" });
    for (const target of details.targets ?? []) {
      // A player target reads like the controller pill: "You" for the viewer, else "Opp N".
      const shown = "Player" in target.target ? (target.target.Player === 0 ? "You" : "Opp 2") : target.label;
      expect(within(dialog).getByText(`→ ${shown}`)).toBeInTheDocument();
    }
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    fireEvent.keyDown(dialog, { key: "Escape" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(more).toHaveFocus();
    fireEvent.click(more);
    fireEvent.pointerDown(document.body);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("has no target dialog without targets", () => {
    mountEntry({ ...details, targets: [] });
    expect(screen.queryByRole("button", { name: "All targets" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /more/ })).not.toBeInTheDocument();
  });

});

// Matt's third review F1, Howard 2026-12-07: on touch screens up to an iPad's width the bolt has a
// 44x44 box. Docked left (the bolt on the card's right edge), the name tag's row, X chip and all,
// ends clear of it, however long the name.
describe("an ability's bolt box beside an X chip and a long name", () => {
  // Helix Pinnacle: "{X}: Put X tower counters on Helix Pinnacle."
  const ability = buildStackEntry({
    id: 60, source_id: 1060, controller: 0,
    kind: { type: "ActivatedAbility", data: { source_id: 1060, ability: { targets: [] } } },
  } as Parameters<typeof buildStackEntry>[0]);
  const abilityDetails = {
    source_name: "Helix Pinnacle", kind_label: "Ability", controller: 1, targets: [],
    paid: [{ type: "XValue", data: { value: 4 } }],
  } as unknown as StackEntryDisplay;
  const mount = (toggleRoom: boolean) => {
    setGameStoreForTest({ gameMode: "ai", gameState: gameStateFactory.withStack(ability).build() });
    useMultiplayerStore.setState({ playerNames: new Map([[1, "Asmoranomardicadaistinaculdacar"]]) });
    render(<StackEntry entry={ability} index={0} isTop={false} cardSize={cardSize} calloutSide="right" toggleRoom={toggleRoom} details={abilityDetails} />);
    const bolt = screen.getByTestId("stack-callout-toggle");
    const row = screen.getByTestId("stack-x-badge").parentElement!;
    const inset = Number(/^calc\(100% - (\d+(?:\.\d+)?)px\)$/.exec(row.style.maxWidth)?.[1]);
    return { boltLeft: Number.parseFloat(bolt.style.left), boltWidth: Number.parseFloat(bolt.style.width), rowRight: cardSize.width - inset + Number.parseFloat(row.style.left) };
  };
  it("ends the row 2px short of the bolt's 44x44 box on a touch screen", () => {
    const { boltLeft, boltWidth, rowRight } = mount(true);
    expect(boltWidth).toBe(44);
    expect(rowRight).toBe(boltLeft - 2);
  });
  it("keeps the row as it was, 7px from the edge, with a mouse", () => {
    const { boltWidth, rowRight } = mount(false);
    expect(boltWidth).toBe(18);
    expect(rowRight).toBe(cardSize.width - 7);
  });
});

describe("stack X chip", () => {
  const xDetails: StackEntryDisplay = {
    ...details,
    paid: [{ type: "XValue", data: { value: 4 } }],
  } as StackEntryDisplay;
  it("sits left of the name pill on the same row, the same height and text size, never on the card face", () => {
    mountEntry(xDetails);
    const chip = screen.getByTestId("stack-x-badge");
    const pill = screen.getByTestId("stack-controller-name-pill");
    expect(chip).toHaveTextContent("X=4");
    // One row: the chip is the previous sibling of the name button, so it comes first (to the left).
    const button = pill.closest<HTMLElement>('[data-testid="stack-controller-name"]')!;
    expect(chip.nextElementSibling).toBe(button);
    expect(chip.parentElement).toBe(button.parentElement);
    // Lined up with the pill: same height, text size and line height; its top offset is the pill's.
    for (const property of ["height", "fontSize", "lineHeight"] as const) expect(chip.style[property]).toBe(pill.style[property]);
    expect(chip.style.marginTop).toBe(button.style.paddingTop);
    expect(chip.className).not.toContain("absolute");
    expect(chip).toHaveClass("rounded-full", "shrink-0");
    expect(chip.parentElement).toHaveClass("pointer-events-none");
    // The row may use the card's width less both 7px margins, so "X=4 · 8 mana" never squeezes the name.
    expect(chip.parentElement!.style.maxWidth).toBe("calc(100% - 14px)");
    expect(button).toHaveClass("pointer-events-auto");
    // The name button keeps its accessible name and its whole 44px target.
    expect(button).toHaveAccessibleName("Opp 2");
    expect(Number.parseFloat(button.style.height)).toBeGreaterThanOrEqual(44);
  });
  it("shows once: not repeated in the capped paid chips", () => {
    mountEntry({ ...xDetails, paid: [{ type: "XValue", data: { value: 4 } }, { type: "ManaSpent", data: { amount: 8 } }] } as StackEntryDisplay);
    expect(screen.getAllByText(/X\s*=\s*4/)).toHaveLength(1);
  });
  it("folds the mana spent into the X chip on a card wide enough for it, and into the targets list on a narrow one", () => {
    const paid = [{ type: "XValue", data: { value: 4 } }, { type: "ManaSpent", data: { amount: 8 } }];
    const rowDetails = { ...xDetails, paid } as StackEntryDisplay;
    mountEntry(rowDetails);
    // Narrow card: two rows only, so the mana spent is in the list the targets chip opens.
    expect(screen.getByTestId("stack-x-badge")).toHaveTextContent(/^X=4$/);
    expect(screen.getByTestId("stack-spell-details")).not.toHaveTextContent("mana");
    fireEvent.click(screen.getByRole("button", { name: "+2 more" }));
    expect(within(screen.getByRole("dialog", { name: "All targets" })).getByText("8 mana")).toBeInTheDocument();
    cleanup();
    setGameStoreForTest({ gameMode: "ai", gameState: gameStateFactory.withStack(entry).build() });
    render(<StackEntry entry={entry} index={0} isTop cardSize={{ width: 160, height: 224 }} details={rowDetails} />);
    expect(screen.getByTestId("stack-x-badge")).toHaveTextContent("X=4 \u00B7 8 mana");
    expect(screen.getByTestId("stack-spell-details")).not.toHaveTextContent("mana");
  });
  it("reads the X chip and its tooltip through the localized templates, compact and wide", () => {
    const paid = [{ type: "XValue", data: { value: 4 } }, { type: "ManaSpent", data: { amount: 8 } }];
    const rowDetails = { ...xDetails, paid } as StackEntryDisplay;
    // A locale may order and punctuate the parts its own way; the chip follows its templates.
    const saved = ["paidXValue", "paidManaSpent", "paidXValueWithMana"].map((key) => [key, i18n.getResource("en", "game", `stack.${key}`) as string] as const);
    i18n.addResource("en", "game", "stack.paidXValue", "X:{{value}}");
    i18n.addResource("en", "game", "stack.paidManaSpent", "{{amount}} total");
    i18n.addResource("en", "game", "stack.paidXValueWithMana", "{{mana}} / {{x}}");
    try {
      mountEntry(rowDetails);
      expect(screen.getByTestId("stack-x-badge")).toHaveTextContent(/^X:4$/);
      expect(screen.getByTestId("stack-x-badge")).toHaveAttribute("title", "X:4");
      cleanup();
      setGameStoreForTest({ gameMode: "ai", gameState: gameStateFactory.withStack(entry).build() });
      render(<StackEntry entry={entry} index={0} isTop cardSize={{ width: 160, height: 224 }} details={rowDetails} />);
      expect(screen.getByTestId("stack-x-badge")).toHaveTextContent(/^8 total \/ X:4$/);
      expect(screen.getByTestId("stack-x-badge")).toHaveAttribute("title", "8 total / X:4");
    } finally {
      for (const [key, value] of saved) i18n.addResource("en", "game", `stack.${key}`, value);
    }
  });
  it("grows the paid chip, the Next badge and the xN badge with the card, from their 10px floor", () => {
    const paid = { ...details, paid: [{ type: "ManaSpent", data: { amount: 1 } }] } as StackEntryDisplay;
    for (const [size, font] of [[cardSize, 10], [{ width: 480, height: 670 }, 16]] as const) {
      cleanup();
      setGameStoreForTest({ gameMode: "ai", gameState: gameStateFactory.withStack(entry).build() });
      render(<StackEntry entry={entry} index={0} isTop groupCount={2} cardSize={size} details={paid} />);
      expect(stackChipFontPx(size.height)).toBe(font);
      for (const id of ["stack-paid-chip", "stack-next-badge", "stack-group-count", "stack-targets-chip"]) {
        expect(screen.getByTestId(id).style.fontSize).toBe(`${font}px`);
      }
      expect(screen.getByTestId("stack-paid-chip").style.height).toBe(`${stackTargetsChipHeightPx(size.height)}px`);
    }
  });
  it("keeps the mana-spent chip for a spell with no X", () => {
    mountEntry({ ...details, paid: [{ type: "ManaSpent", data: { amount: 3 } }] } as StackEntryDisplay);
    expect(screen.getByTestId("stack-spell-details")).toHaveTextContent("3 mana");
  });
  it("marks the name pill with a person glyph that assistive tech skips", () => {
    mountEntry();
    const pill = screen.getByTestId("stack-controller-name-pill");
    const glyph = pill.querySelector("svg");
    expect(glyph).not.toBeNull();
    expect(glyph).toHaveAttribute("aria-hidden", "true");
    expect(glyph!.style.width).toBe(pill.style.fontSize);
    expect(pill).toHaveTextContent(/^Opp 2$/);
    expect(screen.getByRole("button", { name: "Opp 2" })).toBeInTheDocument();
  });
  it("leaves the name button where it was when no X was chosen", () => {
    mountEntry();
    expect(screen.queryByTestId("stack-x-badge")).not.toBeInTheDocument();
    expect(screen.getByTestId("stack-controller-name")).toHaveClass("absolute");
    expect(screen.getByTestId("stack-controller-name").style.left).toBe("7px");
  });
});

describe("repeat-count badge", () => {
  it("does not take taps meant for the name button under it", () => {
    seedPanel();
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const badge = within(screen.getByRole("group", { name: "Opt" })).getByText("×2");
    expect(badge).toHaveClass("pointer-events-none");
  });
});

describe("one fan step for every row", () => {
  it("ends each row's 44px hit strip 4px above the next row, with its pill inside, at every card size", () => {
    for (let height = 100; height <= 700; height += 1) {
      const step = stackFanStepPx(height);
      const top = stackNameTagHitTopPx(height);
      const offset = stackNameTagPillOffsetPx(height);
      expect(top).toBeGreaterThanOrEqual(0);
      expect(top + stackNameTagHitHeightPx(height) + 4).toBe(step);
      expect(offset).toBeGreaterThanOrEqual(0);
      expect(offset + stackNameTagPillHeightPx(height)).toBeLessThanOrEqual(stackNameTagHitHeightPx(height));
      // The pill still sits below the printed title bar.
      expect(top + offset).toBeGreaterThanOrEqual(stackNameTagTopPx(height));
    }
    expect(stackFanStepPx(156)).toBe(48);
  });
  it("keeps the Next badge 8px above the card and tightens its line height on a small card so it clears the printed cost", () => {
    // 8px above, as on main: a phone's stack panel leaves only 10px above its first card.
    for (const [width, height, lineHeight] of [[112, 156, 10], [240, 335, 17], [480, 670, 24]] as const) {
      expect(stackCornerBadgeTopPx(width, height)).toBe(-8);
      expect(stackCornerBadgeLineHeightPx(width, height)).toBe(lineHeight);
      expect(lineHeight).toBeGreaterThanOrEqual(stackChipFontPx(height));
      // The cost's box starts 5% of the height down less 0.5% of the width; the badge ends 1px or more above it.
      const badgeBottom = stackCornerBadgeTopPx(width, height) + stackCornerBadgeLineHeightPx(width, height) + 4;
      expect(badgeBottom).toBeLessThanOrEqual(height * 0.05 - width * 0.005 - 1);
    }
  });
  it("lays Shock out under a Genemorph Imago trigger exactly as under a spell: one name strip down", async () => {
    const ability = buildStackEntry({
      id: 20, source_id: 1020, controller: 0,
      kind: { type: "TriggeredAbility", data: { source_id: 0, source_name: "Genemorph Imago", ability: { targets: [] } } } as never,
    });
    const shock = buildStackEntry({
      id: 21, source_id: 1021, controller: 1,
      kind: { type: "Spell", data: { card_id: 2, actual_mana_spent: 0 } },
    });
    const state = gameStateFactory.withStack(ability, shock).params({ derived: {
      stack_display_groups: [
        { representative: 20, count: 1, member_ids: [20] },
        { representative: 21, count: 1, member_ids: [21] },
      ],
      stack_entry_details: {
        "20": { source_name: "Genemorph Imago", kind_label: "Triggered", controller: 0 },
        "21": { source_name: "Shock", kind_label: "Spell", controller: 1 },
      },
    } }).build();
    setGameStoreForTest({ gameState: state });
    usePreferencesStore.setState({ showOwnerPrintings: false });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const imago = document.querySelector<HTMLElement>('[data-stack-entry="20"]')!;
    const shockRow = document.querySelector<HTMLElement>('[data-stack-entry="21"]')!;
    // The card box: the first child sized by inline width and height.
    const card = [...imago.querySelectorAll<HTMLElement>("div")].find((el) => el.style.height !== "" && el.style.width !== "")!;
    const step = Number.parseFloat(shockRow.style.top) - Number.parseFloat(imago.style.top);
    expect(step).toBe(stackFanStepPx(Number.parseFloat(card.style.height)));
    // Nothing on the trigger's card but its art and name strip: its text opens beside the panel.
    expect(screen.queryByTestId("stack-callout")).toBeNull();
    // The covered trigger takes the hover once the pointer rests on it.
    fireEvent.mouseEnter(imago);
    const callout = await screen.findByTestId("stack-callout");
    expect(imago.contains(callout)).toBe(false);
    expect(callout).toHaveAccessibleName(imago.getAttribute("aria-label")!);
  });

  // The card preview is the card's: the pointer on the bubble (a React child of the card,
  // portaled beside the panel) keeps the bubble open but never opens the preview.
  it("opens the card preview from the card, never from its bubble", () => {
    const ability = buildStackEntry({
      id: 20, source_id: 1020, controller: 0,
      kind: { type: "TriggeredAbility", data: { source_id: 0, source_name: "Genemorph Imago", ability: { targets: [] } } } as never,
    });
    const state = gameStateFactory.withStack(ability).params({ derived: {
      stack_display_groups: [{ representative: 20, count: 1, member_ids: [20] }],
      stack_entry_details: { "20": { source_name: "Genemorph Imago", kind_label: "Triggered", controller: 0 } },
    } }).build();
    setGameStoreForTest({ gameState: state });
    vi.useFakeTimers();
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const imago = document.querySelector<HTMLElement>('[data-stack-entry="20"]')!;
    // The pointer rests on the card a moment (250ms) before its preview opens.
    const rest = () => act(() => vi.advanceTimersByTime(260));
    fireEvent.mouseEnter(imago);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    rest();
    expect(useUiStore.getState().inspectedObjectId).toBe(1020);
    // Off the card onto its bubble: the preview closes (its clear waits 50ms), the bubble stays.
    const callout = screen.getByTestId("stack-callout");
    fireEvent.mouseLeave(imago, { relatedTarget: callout });
    fireEvent.mouseEnter(callout, { relatedTarget: imago });
    act(() => vi.advanceTimersByTime(100));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(screen.getByTestId("stack-callout")).toBe(callout);
    // From outside straight onto the bubble: still no preview.
    fireEvent.mouseLeave(callout);
    fireEvent.mouseEnter(callout);
    act(() => vi.advanceTimersByTime(100));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    // Back onto the card: the preview opens again once the pointer rests.
    fireEvent.mouseEnter(imago, { relatedTarget: callout });
    rest();
    expect(useUiStore.getState().inspectedObjectId).toBe(1020);
    // Onto the card's bolt tab, a control of its own: the preview closes; resting off it, it opens.
    const tab = within(imago).getByTestId("stack-callout-toggle");
    fireEvent.mouseOver(tab);
    act(() => vi.advanceTimersByTime(100));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    fireEvent.mouseOver(imago);
    rest();
    expect(useUiStore.getState().inspectedObjectId).toBe(1020);
    // Crossing the card to its tab, quicker than the rest, opens no preview at all.
    fireEvent.mouseLeave(imago);
    act(() => vi.advanceTimersByTime(100));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    fireEvent.mouseEnter(imago);
    act(() => vi.advanceTimersByTime(120));
    fireEvent.mouseOver(tab);
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });
});

describe("stack keyboard and name controls", () => {
  it.each(["Enter", " ", "Spacebar"])("uses the click target identity for %j", (key) => {
    const row = mountEntry();
    expect(row).toHaveAttribute("tabindex", "0");
    const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
    fireEvent(row, event);
    expect(event.defaultPrevented).toBe(true);
    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith({ type: "ChooseTarget", data: { target: { Object: 50 } } });
  });

  it("previews on focus, retains it within the entry, and clears it on leaving", () => {
    setGameStoreForTest({ gameState: gameStateFactory.withStack(entry).build() });
    render(<StackEntry entry={entry} index={0} isTop cardSize={cardSize} details={details} />);
    const row = screen.getByRole("group", { name: "Fireball" });
    act(() => row.focus());
    expect(useUiStore.getState().inspectedObjectId).toBe(1050);
    const tag = screen.getByRole("button", { name: "Opp 2" });
    act(() => tag.focus());
    expect(useUiStore.getState().inspectedObjectId).toBe(1050);
    vi.useFakeTimers();
    fireEvent.blur(tag, { relatedTarget: document.body });
    act(() => vi.advanceTimersByTime(500));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    fireEvent.keyDown(row, { key: "Enter" });
    expect(useUiStore.getState().inspectedObjectId).toBe(1050);
  });

  it("updates the engine-selected controller's full name and contains tag activation", () => {
    const row = mountEntry();
    const tag = screen.getByRole("button", { name: "Opp 2" });
    act(() => useMultiplayerStore.setState({ playerNames: new Map([[1, "Alexandria the Bold"]]) }));
    expect(tag).toHaveAccessibleName("Alexandria the Bold");
    fireEvent.keyDown(tag, { key: "Enter" });
    expect(dispatchActionMock).not.toHaveBeenCalled();
    fireEvent.click(tag);
    expect(screen.getByRole("tooltip")).toHaveTextContent("Alexandria the Bold");
    expect(dispatchActionMock).not.toHaveBeenCalled();
    fireEvent.click(row);
    expect(dispatchActionMock).toHaveBeenCalledTimes(1);
    fireEvent.blur(tag, { relatedTarget: document.body });
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
    act(() => useMultiplayerStore.setState({ playerNames: new Map([[1, ""]]) }));
    expect(tag).toHaveAccessibleName("Opp 2");
    act(() => useGameStore.setState({ gameMode: "online" }));
    act(() => useMultiplayerStore.setState({ activePlayerId: 1 }));
    expect(tag).toHaveAccessibleName("You");
  });

  it("keeps controller identity relative to the local seat during shared turn control", () => {
    setGameStoreForTest({
      gameMode: "ai",
      gameState: gameStateFactory.withStack(entry).params({
        active_player: 1, turn_decision_controller: 0,
      }).build(),
    });
    const view = render(<StackEntry entry={entry} index={0} isTop cardSize={cardSize} details={details} />);
    expect(screen.getByTestId("stack-controller-name")).toHaveAccessibleName("Opp 2");
    view.rerender(<StackEntry entry={entry} index={0} isTop cardSize={cardSize} details={{ ...details, controller: 0 }} />);
    expect(screen.getByTestId("stack-controller-name")).toHaveAccessibleName("You");
  });
  it("does not turn a long press into a tap or a target selection", () => {
    vi.useFakeTimers();
    const onTap = vi.fn();
    const onHoverChange = vi.fn();
    setGameStoreForTest({
      gameMode: "ai",
      gameState: gameStateFactory.withStack(entry).targetSelection({
        selection: buildTargetSelectionProgress({ current_legal_targets: [{ Object: entry.id }] }),
      }).build(),
    });
    render(<StackEntry entry={entry} index={0} isTop cardSize={cardSize} details={details}
      onTap={onTap} onHoverChange={onHoverChange} />);
    const row = screen.getByRole("group", { name: "Fireball" });
    fireEvent.pointerDown(row, { pointerType: "touch", pointerId: 1, isPrimary: true, button: 0 });
    act(() => vi.advanceTimersByTime(500));
    expect(onHoverChange).toHaveBeenCalledWith(true);
    expect(useUiStore.getState().inspectedObjectId).toBe(1050);
    fireEvent.pointerUp(row, { pointerType: "touch", pointerId: 1 });
    fireEvent.click(row);
    expect(onTap).not.toHaveBeenCalled();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    // A subsequent plain tap still reaches the exact target action.
    fireEvent.pointerDown(row, { pointerType: "touch", pointerId: 2, isPrimary: true, button: 0 });
    fireEvent.pointerUp(row, { pointerType: "touch", pointerId: 2 });
    fireEvent.click(row);
    expect(onTap).toHaveBeenCalledTimes(1);
    expect(dispatchActionMock).toHaveBeenCalledWith({ type: "ChooseTarget", data: { target: { Object: 50 } } });
  });
});

describe("stack count and fan", () => {
  it.each(["left", "right"] as const)("keeps a counted collapsed tab at the %s edge and updates the next name", (side) => {
    usePreferencesStore.setState({ stackDockSide: side });
    const state = seedPanel();
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(screen.getByText("Stack").parentElement).toHaveTextContent("3");
    expect(screen.getByText("×2")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Collapse stack panel" }));
    const tab = screen.getByRole("button", { name: "Show the stack (3), next: Shock" });
    expect(document.querySelector("[data-stack-entry]")).toBeNull();
    expect(tab).toHaveTextContent("3");
    expect(tab).toHaveClass("w-11", "h-16", side === "left" ? "right-0" : "left-0");
    act(() => useGameStore.setState({ gameState: {
      ...state, stack: state.stack.slice(0, 2), derived: {
        ...state.derived, stack_display_groups: [{ representative: 10, count: 2, member_ids: [10, 11] }],
      },
    } }));
    expect(tab).toHaveAccessibleName("Show the stack (2), next: Opt");
    fireEvent.click(tab);
    expect(screen.getByText("×2")).toBeInTheDocument();
    expect(screen.getByText("Stack").parentElement).toHaveTextContent("2");
  });

  it("raises a covered controller's full-name tooltip on touch without choosing the card", () => {
    seedPanel();
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const covered = screen.getByRole("group", { name: "Opt" });
    const next = screen.getByRole("group", { name: "Shock" });
    expect(Number(covered.style.zIndex)).toBeLessThan(Number(next.style.zIndex));
    const tag = within(covered).getByRole("button", { name: "You" });
    fireEvent.pointerDown(tag, { pointerType: "touch" });
    fireEvent.click(tag);
    expect(tag).toHaveFocus();
    expect(within(covered).getByRole("tooltip")).toHaveTextContent("You");
    expect(Number(covered.style.zIndex)).toBeGreaterThan(Number(next.style.zIndex));
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    act(() => tag.blur());
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
    expect(Number(covered.style.zIndex)).toBeLessThan(Number(next.style.zIndex));
  });

  it("keeps keyboard focus raised over pointer hover, then falls back to hover on blur", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1700 });
    const state = seedPanel();
    setGameStoreForTest({ gameState: {
      ...state, derived: {
        ...state.derived,
        stack_entry_details: {
          ...state.derived?.stack_entry_details,
          "10": { source_name: "Opt", kind_label: "Spell", controller: 0,
            targets: [{ target: { Player: 1 }, label: "Opponent" }] },
        },
      },
    } });
    render(<>
      <div data-player-hud="1" />
      <StackDisplay effectiveMultiplayerBoardLayout="focused" />
    </>);
    const focused = screen.getByRole("group", { name: "Shock" });
    const hovered = screen.getByRole("group", { name: "Opt" });
    act(() => focused.focus());
    fireEvent.mouseEnter(hovered);
    // The covered card takes the hover once the pointer rests on it.
    await act(() => new Promise((resolve) => setTimeout(resolve, 200)));
    expect(Number(focused.style.zIndex)).toBeGreaterThan(Number(hovered.style.zIndex));
    act(() => focused.blur());
    const raisedZIndex = Number(hovered.style.zIndex);
    expect(raisedZIndex).toBeGreaterThan(Number(focused.style.zIndex));
    await waitFor(() => expect(document.querySelector('path[stroke="#C9B037"]')).toBeInTheDocument());
    fireEvent.mouseLeave(hovered);
    expect(Number(hovered.style.zIndex)).toBeLessThan(Number(focused.style.zIndex));
    expect(document.querySelector('path[stroke="#C9B037"]')).not.toBeInTheDocument();
  });

  it.each([1, 1.5, 3])("exposes the entire controller tag at stack scale %s", (scale) => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1700 });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 1000 });
    usePreferencesStore.setState((state) => ({ flexLayout: {
      ...state.flexLayout, scales: { ...state.flexLayout.scales, stack: scale },
    } }));
    seedPanel();
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const covered = screen.getByRole("group", { name: "Opt" });
    const next = screen.getByRole("group", { name: "Shock" });
    expect(screen.getAllByTestId("stack-controller-name")).toHaveLength(2);
    const tag = within(covered).getByTestId("stack-controller-name");
    // Happy DOM has no layout. Compare the actual rendered CSS lengths, not a
    // copy of stackLayout's formula; changing only the tag's top must fail.
    const tagBottom = Number.parseFloat(covered.style.top)
      + Number.parseFloat(tag.style.top) + Number.parseFloat(tag.style.height);
    expect(tagBottom).toBeGreaterThan(0);
    expect(Number.parseFloat(next.style.top)).toBeGreaterThanOrEqual(tagBottom);
  });

  it.each([1, 2])("draws a readable controller pill inside a transparent hit area that ends a gutter above the fan step (stack scale %s)", (scale) => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1700 });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 1000 });
    usePreferencesStore.setState((state) => ({ flexLayout: {
      ...state.flexLayout, scales: { ...state.flexLayout.scales, stack: scale },
    } }));
    seedPanel();
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const covered = screen.getByRole("group", { name: "Opt" });
    const next = screen.getByRole("group", { name: "Shock" });
    const tag = within(covered).getByTestId("stack-controller-name");
    const pill = within(tag).getByTestId("stack-controller-name-pill");
    const cardHeight = [covered, ...covered.querySelectorAll<HTMLElement>("[style]")]
      .map((element) => Number.parseFloat(element.style.height)).find((height) => height > 100) ?? Number.NaN;
    // A flat pill, not a 44px disc: 1.6 times its text (3.6% of the card, 11px to 17px), never below 18px.
    const fontPx = Math.min(17, Math.max(11, Math.round(cardHeight * 0.036)));
    const pillHeight = Number.parseFloat(pill.style.height);
    expect(pillHeight).toBe(Math.max(18, Math.round(1.6 * fontPx)));
    expect(pillHeight).toBeGreaterThanOrEqual(18);
    expect(pill).toHaveClass("rounded-full", "truncate");
    // Readable text: at least 11px, 3.6% of the card's height as it grows, at most 17px.
    expect(Number.parseFloat(pill.style.fontSize)).toBeGreaterThanOrEqual(11);
    expect(Number.parseFloat(pill.style.fontSize)).toBe(fontPx);
    expect(Number.parseFloat(pill.style.fontSize)).toBeLessThanOrEqual(17);
    expect(Number.parseFloat(pill.style.minWidth)).toBe(pillHeight);
    expect(Number.parseFloat(pill.style.paddingInline)).toBeGreaterThanOrEqual(7);
    expect(tag.className).not.toMatch(/rounded|bg-(?!transparent)/);
    // The button keeps a 44px (or taller) touch and keyboard target.
    const hitHeight = Math.max(44, pillHeight);
    expect(Number.parseFloat(tag.style.height)).toBe(hitHeight);
    expect(Number.parseFloat(tag.style.minWidth)).toBe(hitHeight);
    // The pill sits inside it, and it never reaches the next card.
    const hitTop = Number.parseFloat(tag.style.top);
    const pillTop = hitTop + Number.parseFloat(tag.style.paddingTop);
    expect(pillTop).toBeGreaterThanOrEqual(hitTop);
    expect(pillTop + pillHeight).toBeLessThanOrEqual(hitTop + hitHeight);
    expect(hitTop).toBeGreaterThanOrEqual(0);
    expect(Number.parseFloat(covered.style.top) + hitTop + hitHeight).toBeLessThanOrEqual(Number.parseFloat(next.style.top));
    // A gutter separates the hit box from the next card, so adjacent boxes never touch,
    // and the whole pill stays exposed above the next card.
    const step = Number.parseFloat(next.style.top) - Number.parseFloat(covered.style.top);
    expect(step).toBeGreaterThanOrEqual(pillTop + pillHeight + 3);
    expect(step).toBe(hitTop + hitHeight + 4);
    expect(step).toBe(Math.ceil(Math.max(Math.max(9 + Math.ceil((Number.parseFloat(pill.style.fontSize) + 1) * 1.25) + 1, Math.ceil(cardHeight * 0.125) + 1) + pillHeight + 4, hitHeight + 4)));
  });

  it("starts the pill below the printed title bar at every card size, so the card's name is never covered", () => {
    // Measured on real art: the title bar ends at 0.11 to 0.12 of the card's height (156, 335, 570px).
    for (let height = 100; height <= 700; height += 7) {
      expect(stackNameTagTopPx(height)).toBeGreaterThanOrEqual(Math.ceil(height * 0.12));
    }
    expect(stackNameTagTopPx(156)).toBe(25);
    expect(stackNameTagTopPx(335)).toBeGreaterThanOrEqual(41);
    expect(stackNameTagTopPx(570)).toBeGreaterThanOrEqual(69);
  });

  it("draws the no-art card title at the size it is given, one pixel above the player name", () => {
    // A 500px-tall card: name 17px (the cap), title 18px, so the title is not the tile's default 12px.
    imageState.src = null;
    const tall = { width: 360, height: 500 };
    setGameStoreForTest({ gameMode: "ai", gameState: gameStateFactory.withStack(entry).build() });
    render(<StackEntry entry={entry} index={0} isTop cardSize={tall} details={details} />);
    const title = screen.getByRole("img", { name: "Fireball" });
    const pill = screen.getByTestId("stack-controller-name-pill");
    expect(stackNameTitleFontPx(500)).toBe(18);
    expect(title.style.fontSize).toBe("18px");
    expect(Number.parseFloat(title.style.fontSize)).toBe(Number.parseFloat(pill.style.fontSize) + 1);
  });

  it("keeps an opponent's long name whole for assistive tech while the pill truncates it", () => {
    const longName = "Alexandria the Bold of the Seventh Kingdom";
    act(() => useMultiplayerStore.setState({ playerNames: new Map([[1, longName]]) }));
    mountEntry();
    const tag = screen.getByRole("button", { name: longName });
    const pill = within(tag).getByTestId("stack-controller-name-pill");
    // Exact text everywhere: shortening any of them fails this test.
    expect(tag).toHaveAttribute("aria-label", longName);
    expect(tag).toHaveAttribute("title", longName);
    expect(pill).toHaveTextContent(longName);
    // The cap is applied inline so it grows with the pill: 80px at the base size, never more than 65% of the card.
    expect(tag.style.maxWidth).toBe("min(80px, 65%)");
    expect(pill).toHaveClass("truncate", "max-w-full");
  });

  it("keeps header activation local while preserving other global shortcuts", () => {
    function Board() { useKeyboardShortcuts(); return <StackDisplay effectiveMultiplayerBoardLayout="focused" />; }
    const state = seedPanel();
    setGameStoreForTest({ gameMode: "ai", gameState: state });
    render(<Board />);
    const dock = screen.getByRole("button", { name: "Dock stack on the left" });
    fireEvent.keyDown(dock, { key: " " });
    fireEvent.keyDown(dock, { key: "Enter" });
    expect(dispatchActionMock).not.toHaveBeenCalled();
    fireEvent.click(dock);
    expect(usePreferencesStore.getState().stackDockSide).toBe("left");
    fireEvent.keyDown(dock, { key: "F" });
    expect(holdsFullControl(usePreferencesStore.getState())).toBe(true);
    fireEvent.keyDown(document.body, { key: " " });
    expect(dispatchActionMock).toHaveBeenCalledWith({ type: "PassPriority" });
  });
});

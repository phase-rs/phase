import { act, type CSSProperties, type ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

import { StackDisplay } from "../StackDisplay.tsx";
import { boundsOverlap, stackRectsCoverEligibleTarget } from "../stackLayout.ts";
import {
  getObjectChoicePromptKey,
  getWaitingForSelectableObjectIds,
} from "../../../viewmodel/gameStateView.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useTargetingPromptStore } from "../../../stores/targetingPromptStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildStackEntry,
  buildTargetSelectionProgress,
  buildTargetSelectionSlot,
  gameStateFactory,
} from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));

vi.mock("../StackTargetArcs.tsx", () => ({
  StackTargetArcs: () => null,
}));

vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children, style }: { children: ReactNode; style?: CSSProperties }) => (
    <div data-testid="stack-panel-anchor" data-flex-zone="stackPanel" style={style}>
      {children}
    </div>
  ),
}));

const BOARD_RECT = new DOMRect(0, 0, 1280, 720);
const STACK_RECT = new DOMRect(900, 200, 220, 228);
const OVERLAPPING_CARD_RECT = new DOMRect(960, 320, 120, 168);
const CLEAR_CARD_RECT = new DOMRect(200, 320, 120, 168);
const TRIGGER_ENTRY_ID = 100;
const SOURCE_VEHICLE_ID = 10;
const OTHER_VEHICLE_ID = 20;

function mockRects(rectsByTestId: Record<string, DOMRect>) {
  const original = HTMLElement.prototype.getBoundingClientRect;
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (this.classList.contains("contain-paint")) {
      return BOARD_RECT;
    }
    const testId = this.getAttribute("data-testid");
    if (testId && testId in rectsByTestId) {
      return rectsByTestId[testId];
    }
    const permanentId = this.getAttribute("data-permanent-card");
    if (permanentId && `perm-${permanentId}` in rectsByTestId) {
      return rectsByTestId[`perm-${permanentId}`];
    }
    if (this.hasAttribute("data-stack-callout") && "callout" in rectsByTestId) {
      return rectsByTestId.callout;
    }
    return original.call(this);
  });
}

function seedTriggerTargeting({
  actingPlayer = 0,
  legalObjectIds = [OTHER_VEHICLE_ID],
  stackIds = [TRIGGER_ENTRY_ID],
}: {
  actingPlayer?: number;
  legalObjectIds?: number[];
  stackIds?: number[];
} = {}) {
  const entries = stackIds.map((id) =>
    buildStackEntry({
      id,
      source_id: SOURCE_VEHICLE_ID,
      controller: 0,
      kind: {
        type: "TriggeredAbility",
        data: { source_id: SOURCE_VEHICLE_ID, ability: { targets: [] }, source_name: "Mobilizer Mech" },
      },
    }),
  );
  const legalTargets = legalObjectIds.map((id) => ({ Object: id }));
  const gameState = gameStateFactory
    .withPlayers(0, 1)
    .withStack(...entries)
    .withObjects(
      gameObjectFactory.build({ id: SOURCE_VEHICLE_ID, name: "Mobilizer Mech", controller: 0, owner: 0 }),
      gameObjectFactory.build({ id: OTHER_VEHICLE_ID, name: "Reckoner Bankbuster", controller: 0, owner: 0 }),
    )
    .triggerTargetSelection({
      player: actingPlayer,
      source_id: SOURCE_VEHICLE_ID,
      target_slots: [buildTargetSelectionSlot({ legal_targets: legalTargets, optional: true })],
      selection: buildTargetSelectionProgress({ current_legal_targets: legalTargets }),
      description: "Up to one other target Vehicle you control becomes an artifact creature until end of turn.",
    })
    .build();
  setGameStoreForTest({ gameState });
}

function seedPriorityOnly() {
  const gameState = gameStateFactory
    .withPlayers(0, 1)
    .withStack(
      buildStackEntry({
        id: TRIGGER_ENTRY_ID,
        source_id: SOURCE_VEHICLE_ID,
        controller: 0,
        kind: {
          type: "TriggeredAbility",
          data: { source_id: SOURCE_VEHICLE_ID, ability: { targets: [] }, source_name: "Mobilizer Mech" },
        },
      }),
    )
    .build();
  setGameStoreForTest({ gameState });
}

function renderWithPermanent(
  permanentId = OTHER_VEHICLE_ID,
  groupedIds?: string,
) {
  return render(
    <div className="contain-paint">
      <div
        data-permanent-card={permanentId}
        data-object-id={permanentId}
        data-grouped-ids={groupedIds}
      />
      <StackDisplay effectiveMultiplayerBoardLayout="focused" />
    </div>,
  );
}

describe("StackDisplay target overlap helpers", () => {
  it("checks strict rectangle overlap and ignores touching or empty rects", () => {
    expect(boundsOverlap(
      { left: 0, top: 0, right: 100, bottom: 100 },
      { left: 50, top: 50, right: 150, bottom: 150 },
    )).toBe(true);
    expect(boundsOverlap(
      { left: 0, top: 0, right: 100, bottom: 100 },
      { left: 100, top: 0, right: 200, bottom: 100 },
    )).toBe(false);
    expect(boundsOverlap(
      { left: 0, top: 0, right: 0, bottom: 100 },
      { left: 0, top: 0, right: 100, bottom: 100 },
    )).toBe(false);
  });

  it("matches direct and grouped permanent ids while ignoring elements inside the stack panel", () => {
    const scope = document.createElement("div");
    const stackPanel = document.createElement("div");
    const stackCard = document.createElement("div");
    stackCard.setAttribute("data-permanent-card", String(OTHER_VEHICLE_ID));
    stackPanel.appendChild(stackCard);
    scope.appendChild(stackPanel);

    const grouped = document.createElement("div");
    grouped.setAttribute("data-permanent-card", String(SOURCE_VEHICLE_ID));
    grouped.setAttribute("data-grouped-ids", `${SOURCE_VEHICLE_ID} ${OTHER_VEHICLE_ID}`);
    scope.appendChild(grouped);

    vi.spyOn(stackCard, "getBoundingClientRect").mockReturnValue(OVERLAPPING_CARD_RECT);
    vi.spyOn(grouped, "getBoundingClientRect").mockReturnValue(OVERLAPPING_CARD_RECT);

    expect(
      stackRectsCoverEligibleTarget([STACK_RECT], new Set([OTHER_VEHICLE_ID]), scope, stackPanel),
    ).toBe(true);

    grouped.remove();
    expect(
      stackRectsCoverEligibleTarget([STACK_RECT], new Set([OTHER_VEHICLE_ID]), scope, stackPanel),
    ).toBe(false);
  });

  it("unions all clickable object prompt shapes and produces stable prompt keys", () => {
    const triggerPrompt = gameStateFactory
      .withPlayers(0, 1)
      .triggerTargetSelection({
        player: 0,
        source_id: SOURCE_VEHICLE_ID,
        target_slots: [buildTargetSelectionSlot({ legal_targets: [{ Object: OTHER_VEHICLE_ID }, { Player: 1 }] })],
        selection: buildTargetSelectionProgress({ current_legal_targets: [{ Object: OTHER_VEHICLE_ID }, { Player: 1 }] }),
      })
      .build().waiting_for;
    expect(getWaitingForSelectableObjectIds(triggerPrompt)).toEqual([OTHER_VEHICLE_ID]);
    expect(getObjectChoicePromptKey(triggerPrompt, [OTHER_VEHICLE_ID])).toBe(
      `TriggerTargetSelection:${SOURCE_VEHICLE_ID}:0:${OTHER_VEHICLE_ID}`,
    );

    const equipPrompt = {
      type: "EquipTarget" as const,
      data: { player: 0, equipment_id: 55, valid_targets: [12, 13] },
    };
    expect(getWaitingForSelectableObjectIds(equipPrompt)).toEqual([12, 13]);
    expect(getObjectChoicePromptKey(equipPrompt, [13, 12])).toBe("EquipTarget:55:12,13");
  });
});

describe("StackDisplay auto-collapse when covering eligible targets (#12448)", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    usePreferencesStore.setState(usePreferencesStore.getInitialState());
    useTargetingPromptStore.setState(useTargetingPromptStore.getInitialState());
    act(() => {
      useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false, playerNames: new Map() });
    });
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("auto-collapses while an eligible permanent is covered and restores when the prompt ends", () => {
    mockRects({
      "stack-panel-anchor": STACK_RECT,
      [`perm-${OTHER_VEHICLE_ID}`]: OVERLAPPING_CARD_RECT,
    });
    seedTriggerTargeting();
    renderWithPermanent();

    expect(screen.getByTestId("stack-collapsed-tab")).toBeInTheDocument();

    seedPriorityOnly();
    expect(screen.queryByTestId("stack-collapsed-tab")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Collapse stack panel" })).toBeInTheDocument();
  });

  it("stays expanded when no eligible permanent overlaps the stack", () => {
    mockRects({
      "stack-panel-anchor": STACK_RECT,
      [`perm-${OTHER_VEHICLE_ID}`]: CLEAR_CARD_RECT,
    });
    seedTriggerTargeting();
    renderWithPermanent();

    expect(screen.queryByTestId("stack-collapsed-tab")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Collapse stack panel" })).toBeInTheDocument();
  });

  it("stays expanded when an eligible target is on the stack itself", () => {
    mockRects({
      "stack-panel-anchor": STACK_RECT,
      [`perm-${OTHER_VEHICLE_ID}`]: OVERLAPPING_CARD_RECT,
    });
    seedTriggerTargeting({ legalObjectIds: [TRIGGER_ENTRY_ID, OTHER_VEHICLE_ID] });
    renderWithPermanent();

    expect(screen.queryByTestId("stack-collapsed-tab")).not.toBeInTheDocument();
  });

  it("auto-collapses when an eligible target is inside a grouped permanent pile under the stack", () => {
    mockRects({
      "stack-panel-anchor": STACK_RECT,
      [`perm-${SOURCE_VEHICLE_ID}`]: OVERLAPPING_CARD_RECT,
    });
    seedTriggerTargeting();
    renderWithPermanent(SOURCE_VEHICLE_ID, `${SOURCE_VEHICLE_ID} ${OTHER_VEHICLE_ID}`);

    expect(screen.getByTestId("stack-collapsed-tab")).toBeInTheDocument();
  });

  it("respects manual expand during the same prompt without fighting the player", () => {
    mockRects({
      "stack-panel-anchor": STACK_RECT,
      [`perm-${OTHER_VEHICLE_ID}`]: OVERLAPPING_CARD_RECT,
    });
    seedTriggerTargeting();
    renderWithPermanent();

    fireEvent.click(screen.getByTestId("stack-collapsed-tab"));
    expect(screen.queryByTestId("stack-collapsed-tab")).not.toBeInTheDocument();

    // Ending and starting a new prompt clears the per-prompt override.
    seedPriorityOnly();
    seedTriggerTargeting();
    expect(screen.getByTestId("stack-collapsed-tab")).toBeInTheDocument();
  });

  it("preserves a manual collapse after the targeting prompt ends", () => {
    mockRects({
      "stack-panel-anchor": STACK_RECT,
      [`perm-${OTHER_VEHICLE_ID}`]: OVERLAPPING_CARD_RECT,
    });
    seedPriorityOnly();
    renderWithPermanent();

    fireEvent.click(screen.getByRole("button", { name: "Collapse stack panel" }));
    expect(screen.getByTestId("stack-collapsed-tab")).toBeInTheDocument();

    seedTriggerTargeting();
    expect(screen.getByTestId("stack-collapsed-tab")).toBeInTheDocument();

    seedPriorityOnly();
    expect(screen.getByTestId("stack-collapsed-tab")).toBeInTheDocument();
  });

  it("does not auto-collapse while another player is choosing targets", () => {
    mockRects({
      "stack-panel-anchor": STACK_RECT,
      [`perm-${OTHER_VEHICLE_ID}`]: OVERLAPPING_CARD_RECT,
    });
    seedTriggerTargeting({ actingPlayer: 1 });
    renderWithPermanent();

    expect(screen.queryByTestId("stack-collapsed-tab")).not.toBeInTheDocument();
  });

  it("expands on a single click when manually expanding a previously collapsed stack during an overlapping prompt", () => {
    mockRects({
      "stack-panel-anchor": STACK_RECT,
      [`perm-${OTHER_VEHICLE_ID}`]: OVERLAPPING_CARD_RECT,
    });
    seedPriorityOnly();
    renderWithPermanent();

    fireEvent.click(screen.getByRole("button", { name: "Collapse stack panel" }));
    expect(screen.getByTestId("stack-collapsed-tab")).toBeInTheDocument();

    seedTriggerTargeting();
    expect(screen.getByTestId("stack-collapsed-tab")).toBeInTheDocument();

    // Expanding must dismiss this prompt so the overlap effect does not immediately re-collapse it.
    fireEvent.click(screen.getByTestId("stack-collapsed-tab"));
    expect(screen.queryByTestId("stack-collapsed-tab")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Collapse stack panel" })).toBeInTheDocument();
  });

  it("auto-collapses when a portaled callout moves onto an eligible permanent and ignores hidden or inert callouts", async () => {
    let calloutRect = new DOMRect(-9999, 0, 200, 120);
    const callout = document.createElement("div");
    callout.setAttribute("data-stack-callout", "");
    callout.setAttribute("inert", "");
    callout.style.left = "660px";
    callout.style.top = "300px";
    const original = HTMLElement.prototype.getBoundingClientRect;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      if (this.classList.contains("contain-paint")) return BOARD_RECT;
      if (this.getAttribute("data-testid") === "stack-panel-anchor") return STACK_RECT;
      if (this.getAttribute("data-permanent-card") === String(OTHER_VEHICLE_ID)) return new DOMRect(680, 320, 120, 168);
      if (this === callout) return calloutRect;
      return original.call(this);
    });
    seedTriggerTargeting();
    const { container } = renderWithPermanent();
    expect(screen.queryByTestId("stack-collapsed-tab")).not.toBeInTheDocument();

    // Portaled into .contain-paint (sibling of StackDisplay, outside the panel).
    const board = container.querySelector(".contain-paint")!;
    calloutRect = new DOMRect(660, 300, 200, 120);
    await act(async () => {
      board.appendChild(callout);
    });
    expect(screen.queryByTestId("stack-collapsed-tab")).not.toBeInTheDocument();

    // Hidden callout also does not trigger collapse.
    callout.removeAttribute("inert");
    callout.style.visibility = "hidden";
    await act(async () => {
      callout.style.top = "301px";
    });
    expect(screen.queryByTestId("stack-collapsed-tab")).not.toBeInTheDocument();

    // Becoming visible and placed over the target triggers auto-collapse via style MutationObserver.
    await act(async () => {
      callout.style.visibility = "visible";
      callout.style.left = "661px";
    });
    expect(screen.getByTestId("stack-collapsed-tab")).toBeInTheDocument();
  });

  it("re-checks overlap when a nested scroll event moves an eligible permanent beneath the stack", () => {
    let cardRect = CLEAR_CARD_RECT;
    const original = HTMLElement.prototype.getBoundingClientRect;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      if (this.classList.contains("contain-paint")) return BOARD_RECT;
      if (this.getAttribute("data-testid") === "stack-panel-anchor") return STACK_RECT;
      if (this.getAttribute("data-permanent-card") === String(OTHER_VEHICLE_ID)) return cardRect;
      return original.call(this);
    });
    seedTriggerTargeting();
    const { container } = renderWithPermanent();
    expect(screen.queryByTestId("stack-collapsed-tab")).not.toBeInTheDocument();

    // Scroll events from nested containers do not bubble; listener must be capture-phase.
    cardRect = OVERLAPPING_CARD_RECT;
    const scroller = document.createElement("div");
    container.querySelector(".contain-paint")!.appendChild(scroller);
    act(() => {
      scroller.dispatchEvent(new Event("scroll", { bubbles: false }));
    });
    expect(screen.getByTestId("stack-collapsed-tab")).toBeInTheDocument();
  });
});

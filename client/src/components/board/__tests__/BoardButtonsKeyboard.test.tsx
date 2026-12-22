import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameObject } from "../../../adapter/types.ts";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildPlayers,
  buildPriorityWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { toCardProps } from "../../../viewmodel/cardProps.ts";
import type { GroupedPermanent as GroupedPermanentType } from "../../../viewmodel/battlefieldProps.ts";
import { BattlefieldZoneOverflow } from "../BattlefieldZoneOverflow.tsx";
import { getGroupRenderMode } from "../groupRenderMode.ts";
import { GroupedPermanentDisplay } from "../GroupedPermanent.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
const legacyDispatchMock = vi.hoisted(() => vi.fn());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));
vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ query: () => new Promise(() => {}) }),
}));
vi.mock("../../card/CardImage.tsx", () => ({
  CardImage: ({ cardName }: { cardName: string }) => (
    <div aria-label={cardName} style={{ height: "var(--card-h)", width: "var(--card-w)" }} />
  ),
}));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
}));
vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useLocalizedCardName: (name: string | null) => name,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));
vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof import("framer-motion")>();
  return { ...actual, useReducedMotion: () => false };
});

function KeyboardHarness() {
  useKeyboardShortcuts();
  return null;
}

function makeLand(id: number): GameObject {
  return buildGameObject({
    id,
    card_id: id,
    zone: "Battlefield",
    name: `Permanent ${id}`,
    timestamp: id,
    entered_battlefield_turn: null,
    card_types: { supertypes: [], core_types: ["Land"], subtypes: [] },
    available_mana_pips: [{ type: "Color", data: "Green" }],
  });
}

function makeSaproling(id: number): GameObject {
  return buildGameObject({
    id,
    card_id: 100,
    zone: "Battlefield",
    name: "Saproling",
    timestamp: id,
    entered_battlefield_turn: null,
    power: 1,
    toughness: 1,
    base_power: 1,
    base_toughness: 1,
    color: ["Green"],
    base_color: ["Green"],
    card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Saproling"] },
  });
}

function makeLandGroups(count: number): GroupedPermanentType[] {
  return Array.from({ length: count }, (_, index) => {
    const id = index + 1;
    return {
      name: `Permanent ${id}`,
      ids: [id],
      count: 1,
      representative: toCardProps(makeLand(id)),
      isUnboundedPile: false,
    };
  });
}

function makeSaprolingGroup(): GroupedPermanentType {
  const ids = [1, 2, 3, 4, 5];
  return {
    name: "Saproling",
    ids,
    count: ids.length,
    representative: toCardProps(makeSaproling(1)),
    isUnboundedPile: false,
  };
}

function seedPriorityState(objects: GameObject[]) {
  const waitingFor = buildPriorityWaitingFor();
  const gameState = buildGameState({
    players: buildPlayers([0]),
    objects: buildObjectMap(...objects),
    battlefield: objects.map((object) => object.id),
    waiting_for: waitingFor,
  });
  act(() => {
    useGameStore.setState({
      gameState,
      waitingFor,
      gameMode: "ai",
      dispatch: legacyDispatchMock,
      legalActions: [],
      stateHistory: [],
    });
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
    useUiStore.setState({
      helpSheetOpen: false,
      flexEditMode: false,
      pendingAbilityChoice: null,
      abilityChoicePeeked: false,
    });
    usePreferencesStore.setState({
      priorityPassingMode: "Standard",
      collapseLands: "auto",
      battlefieldCardDisplay: "full_card",
      showKeywordStrip: false,
      tapRotation: "classic",
      animationSpeedMultiplier: 1,
      cardPreviewMode: "follow",
      cardPreviewHoverDelayMs: 0,
    });
  });
  return { gameState };
}

function renderRealDrawerWithKeyboard() {
  const objects = Array.from({ length: 9 }, (_, index) => makeLand(index + 1));
  seedPriorityState(objects);
  return render(
    <>
      <KeyboardHarness />
      <BattlefieldZoneOverflow
        groups={makeLandGroups(9)}
        zone="lands"
        side="left"
      />
    </>,
  );
}

function PileHarness({ group }: { group: GroupedPermanentType }) {
  const [expanded, setExpanded] = useState(false);
  const renderMode = getGroupRenderMode(group, {
    manualExpanded: expanded,
    containsBlockableAttackerDuringBlockers: false,
  });
  return (
    <>
      <KeyboardHarness />
      <GroupedPermanentDisplay
        group={group}
        rowType="creatures"
        renderMode={renderMode}
        onExpand={() => setExpanded((open) => !open)}
      />
    </>
  );
}

function renderRealPileWithKeyboard() {
  const objects = [1, 2, 3, 4, 5].map((id) => makeSaproling(id));
  seedPriorityState(objects);
  const group = makeSaprolingGroup();
  return render(<PileHarness group={group} />);
}

describe("real board buttons own Enter and Space reached with the keyboard", () => {
  let restoreEnvironment: () => void;

  beforeEach(() => {
    const game = useGameStore.getState();
    const multiplayer = useMultiplayerStore.getState();
    const preferences = usePreferencesStore.getState();
    const ui = useUiStore.getState();
    const storage = ["phase-preferences", "phase-multiplayer"].map(
      (key) => [key, localStorage.getItem(key)] as const,
    );
    const descriptors = ["innerWidth", "innerHeight", "matchMedia"].map(
      (key) => [key, Object.getOwnPropertyDescriptor(window, key)] as const,
    );
    const observer = Object.getOwnPropertyDescriptor(globalThis, "ResizeObserver");
    restoreEnvironment = () => {
      useGameStore.setState(game, true);
      useMultiplayerStore.setState(multiplayer, true);
      usePreferencesStore.setState(preferences, true);
      useUiStore.setState(ui, true);
      for (const [key, descriptor] of descriptors) {
        if (descriptor) Object.defineProperty(window, key, descriptor);
        else Reflect.deleteProperty(window, key);
      }
      if (observer) Object.defineProperty(globalThis, "ResizeObserver", observer);
      else Reflect.deleteProperty(globalThis, "ResizeObserver");
      for (const [key, value] of storage) {
        if (value === null) localStorage.removeItem(key);
        else localStorage.setItem(key, value);
      }
    };
    globalThis.ResizeObserver = class {
      observe() {}
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver;
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1200 });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
    window.matchMedia = ((query: string) => ({
      matches: query === "(hover: hover)" || query === "(any-hover: hover)",
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(),
    })) as unknown as typeof window.matchMedia;
    legacyDispatchMock.mockReset().mockResolvedValue([]);
    dispatchActionMock.mockReset().mockResolvedValue(undefined);
  });

  afterEach(() => {
    cleanup();
    restoreEnvironment();
    vi.restoreAllMocks();
    vi.clearAllMocks();
  });

  it.each(["{Enter}", " "])(
    "opens the real lands drawer with %s without passing priority",
    async (key) => {
      const user = userEvent.setup();
      renderRealDrawerWithKeyboard();
      const trigger = screen.getByRole("button", { name: /open lands drawer/i });

      await user.tab();
      expect(trigger).toHaveFocus();

      await user.keyboard(key);

      expect(await screen.findByRole("dialog", { name: /lands/i })).toBeInTheDocument();
      expect(dispatchActionMock).not.toHaveBeenCalled();
      expect(legacyDispatchMock).not.toHaveBeenCalled();
    },
  );

  it.each(["{Enter}", " "])(
    "expands the real pile with %s without passing priority",
    async (key) => {
      const user = userEvent.setup();
      const { container } = renderRealPileWithKeyboard();
      const countButton = screen.getByRole("button", { name: "Expand Saproling group" });

      await user.tab();
      expect(countButton).toHaveFocus();

      await user.keyboard(key);

      expect(screen.getByRole("button", { name: "Collapse Saproling group" })).toBeInTheDocument();
      expect(container.querySelectorAll("[data-object-id]")).toHaveLength(5);
      expect(dispatchActionMock).not.toHaveBeenCalled();
      expect(legacyDispatchMock).not.toHaveBeenCalled();
    },
  );

  it.each(["{Enter}", " "])(
    "closes the real drawer with %s on its backdrop, reached by Shift+Tab, without a game action",
    async (key) => {
      const user = userEvent.setup();
      renderRealDrawerWithKeyboard();
      await user.click(screen.getByRole("button", { name: /open lands drawer/i }));
      const dialog = await screen.findByRole("dialog", { name: /lands/i });
      // The backdrop is the dialog's preceding sibling; both dismiss buttons are named "Close".
      const backdrop = dialog.previousElementSibling as HTMLElement;
      act(() => within(dialog).getByRole("button", { name: "Close" }).focus());

      await user.tab({ shift: true });
      expect(backdrop).toHaveFocus();

      await user.keyboard(key);

      expect(screen.queryByRole("dialog", { name: /lands/i })).not.toBeInTheDocument();
      expect(dispatchActionMock).not.toHaveBeenCalled();
      expect(legacyDispatchMock).not.toHaveBeenCalled();
    },
  );

  it("keeps a held Enter's repeats from the game after its backdrop closes the drawer", async () => {
    const user = userEvent.setup();
    renderRealDrawerWithKeyboard();
    await user.click(screen.getByRole("button", { name: /open lands drawer/i }));
    const dialog = await screen.findByRole("dialog", { name: /lands/i });
    act(() => within(dialog).getByRole("button", { name: "Close" }).focus());
    await user.tab({ shift: true });

    await user.keyboard("{Enter>}");
    expect(screen.queryByRole("dialog", { name: /lands/i })).not.toBeInTheDocument();
    const repeatAllowed = fireEvent.keyDown(document.activeElement ?? document.body, { key: "Enter", code: "Enter", repeat: true });
    await user.keyboard("{/Enter}");

    expect(repeatAllowed).toBe(false);
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(legacyDispatchMock).not.toHaveBeenCalled();
  });

  it("passes priority on Space after a mouse click opens and closes the real drawer", async () => {
    const user = userEvent.setup();
    renderRealDrawerWithKeyboard();
    const trigger = screen.getByRole("button", { name: /open lands drawer/i });

    // Establish keyboard mode first, so the pointer click must be what exits it.
    await user.tab();
    expect(trigger).toHaveFocus();

    await user.click(trigger);
    expect(await screen.findByRole("dialog", { name: /lands/i })).toBeInTheDocument();

    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: /lands/i })).not.toBeInTheDocument();

    act(() => trigger.focus());
    expect(trigger).toHaveFocus();
    dispatchActionMock.mockClear();

    await user.keyboard(" ");

    expect(dispatchActionMock).toHaveBeenCalledWith({ type: "PassPriority" });
    expect(legacyDispatchMock).not.toHaveBeenCalled();
    expect(screen.queryByRole("dialog", { name: /lands/i })).not.toBeInTheDocument();
  });

  it("passes priority on Space after a mouse click expands and collapses the real pile", async () => {
    const user = userEvent.setup();
    renderRealPileWithKeyboard();
    const countButton = screen.getByRole("button", { name: "Expand Saproling group" });

    // Establish keyboard mode first, so the pointer click must be what exits it.
    await user.tab();
    expect(countButton).toHaveFocus();

    await user.click(countButton);
    expect(screen.getByRole("button", { name: "Collapse Saproling group" })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Collapse Saproling group" }));
    expect(screen.queryByRole("button", { name: "Collapse Saproling group" })).not.toBeInTheDocument();

    const collapsedCount = screen.getByRole("button", { name: "Expand Saproling group" });
    act(() => collapsedCount.focus());
    expect(collapsedCount).toHaveFocus();
    dispatchActionMock.mockClear();

    await user.keyboard(" ");

    expect(dispatchActionMock).toHaveBeenCalledWith({ type: "PassPriority" });
    expect(legacyDispatchMock).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: "Collapse Saproling group" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Expand Saproling group" })).toBeInTheDocument();
  });
});

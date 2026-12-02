import type { ReactNode } from "react";
import { act, cleanup, render } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router";

import { GamePage } from "../GamePage.tsx";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../test/factories/gameStateFactory.ts";

// Transport and media boundaries only. GamePage, GameBoard, PlayerArea, the row
// hooks and card renderers remain real; there is no hand-authored board wrapper.
vi.mock("../../providers/GameProvider.tsx", () => ({
  GameProvider: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
vi.mock("../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(), dispatchResolveAll: vi.fn(), processRemoteUpdate: vi.fn(),
  restoreGameState: vi.fn(), currentSnapshot: new Map(),
}));
vi.mock("../../audio/useAudioContext.ts", () => ({ useAudioContext: vi.fn() }));
vi.mock("../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: null, isLoading: false }),
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false }),
}));
vi.mock("../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null, useLocalizedCardName: (name: string) => name,
  useCardParseDetails: () => null, useCardRulings: () => [],
}));
vi.mock("../../components/board/BattlefieldBackground.tsx", () => ({ BattlefieldBackground: () => null }));

const game = useGameStore.getState();
const multiplayer = useMultiplayerStore.getState();
const preferences = usePreferencesStore.getState();
const ui = useUiStore.getState();
const stored = localStorage.getItem("phase-preferences");
const width = Object.getOwnPropertyDescriptor(window, "innerWidth");
const height = Object.getOwnPropertyDescriptor(window, "innerHeight");

function size(w: number, h: number) {
  Object.defineProperty(window, "innerWidth", { configurable: true, value: w });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: h });
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  act(() => {
    useGameStore.setState(game, true);
    useMultiplayerStore.setState(multiplayer, true);
    usePreferencesStore.setState(preferences, true);
    useUiStore.setState(ui, true);
  });
  if (width) Object.defineProperty(window, "innerWidth", width);
  else Reflect.deleteProperty(window, "innerWidth");
  if (height) Object.defineProperty(window, "innerHeight", height);
  else Reflect.deleteProperty(window, "innerHeight");
  if (stored === null) localStorage.removeItem("phase-preferences");
  else localStorage.setItem("phase-preferences", stored);
});

it("drives the real board's saved row caps on mount, resize and visible resume, then releases the root", () => {
  size(2560, 1440);
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  const bear = gameObjectFactory.creature(2, 2).named("Grizzly Bears").onBattlefield().ownedBy(0).withId(101).build();
  const opponent = gameObjectFactory.creature(2, 2).named("Grizzly Bears").onBattlefield().ownedBy(1).withId(102).build();
  const state = gameStateFactory.withPlayers(0, 1).withObjects(bear, opponent).priority(0).build();
  act(() => {
    useGameStore.setState({ gameId: "screen-scale", gameMode: "online", gameState: state, waitingFor: state.waiting_for });
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    usePreferencesStore.setState({ multiplayerBoardLayout: "focused", multiplayerSplitLayoutNudgeDismissed: true, animationSpeedMultiplier: 0 });
    usePreferencesStore.getState().resetFlexLayout();
    usePreferencesStore.getState().setFlexBand("top", { pct: 8, pxCap: 60 });
    usePreferencesStore.getState().setFlexBand("bottom", { pct: 30, pxCap: 240 });
  });
  const { container, unmount } = render(
    <MemoryRouter initialEntries={["/game/screen-scale?mode=join"]}>
      <Routes><Route path="/game/:id" element={<GamePage />} /></Routes>
    </MemoryRouter>,
  );
  const board = container.querySelector<HTMLElement>('[data-testid="player-area-0"]');
  expect(board).not.toBeNull();
  expect(board?.querySelector('[data-object-id="101"]')).not.toBeNull();
  const grid = board?.closest<HTMLElement>('[style*="grid-template-rows"]');
  expect(grid?.style.gridTemplateRows).toBe("minmax(0,min(8%,calc(60px * var(--screen-scale, 1)))) 1fr minmax(0,min(30%,calc(240px * var(--screen-scale, 1))))");
  const scale = () => document.documentElement.style.getPropertyValue("--screen-scale");
  expect(Number(scale())).toBeCloseTo(4 / 3);
  act(() => { size(3840, 2160); window.dispatchEvent(new Event("resize")); });
  expect(scale()).toBe("2");
  hidden.mockReturnValue(true);
  act(() => { size(1920, 1080); document.dispatchEvent(new Event("visibilitychange")); });
  expect(scale()).toBe("2");
  hidden.mockReturnValue(false);
  act(() => document.dispatchEvent(new Event("visibilitychange")));
  expect(scale()).toBe("1");
  unmount();
  expect(scale()).toBe("");
  act(() => {
    size(3840, 2160);
    window.dispatchEvent(new Event("resize"));
    document.dispatchEvent(new Event("visibilitychange"));
  });
  expect(scale()).toBe("");
});

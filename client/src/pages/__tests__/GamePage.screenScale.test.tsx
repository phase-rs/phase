import { File as NodeFile } from "node:buffer";
import { webcrypto } from "node:crypto";
import type { ReactNode } from "react";
import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router";

import userEvent from "@testing-library/user-event";

import { deleteCustomSleeve, listCustomSleeves, uploadCustomSleeve } from "../../services/customSleeves";
import { activateGameSleeve } from "../../services/gameSleeves";
import { sleeveAsset } from "../../services/sleeves";
import { installFifoWebLocks, uninstallWebLocks } from "../../test/helpers/webLocks";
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
  // The saved bottom band here is a dragged one (30%, 240px), so it keeps its say above the hand's minimum.
  expect(grid?.style.gridTemplateRows).toBe("minmax(0,min(8%,calc(60px * var(--screen-scale, 1)))) 1fr minmax(0,max(var(--hand-band-floor, 0px),min(30%,calc(240px * var(--screen-scale, 1)))))");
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

it("replaces the active board's custom sleeve when it is deleted in game Settings", async () => {
  const user = userEvent.setup();
  const gameId = "delete-active-sleeve";
  const sleeve = { type: "Pattern", pattern: "Panel", color: "#171e2a" } as const;
  const state = gameStateFactory.withPlayers({ id: 0, library: [101], sleeve }, 1).priority(0).build();
  const revoke = vi.spyOn(URL, "revokeObjectURL");
  vi.stubGlobal("isSecureContext", true);
  vi.stubGlobal("crypto", webcrypto);
  vi.stubGlobal("createImageBitmap", vi.fn().mockResolvedValue({ width: 488, height: 680, close: vi.fn() }));
  installFifoWebLocks();

  try {
    const png = new NodeFile([new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10])], "board-sleeve.png", { type: "image/png" });
    await uploadCustomSleeve(png as unknown as File);
    const [{ hash }] = await listCustomSleeves();
    act(() => {
      activateGameSleeve(gameId, { 0: [hash] });
      useGameStore.setState({ gameId, gameMode: "online", gameState: state, waitingFor: state.waiting_for });
      useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
      usePreferencesStore.setState({ multiplayerBoardLayout: "focused", multiplayerSplitLayoutNudgeDismissed: true, animationSpeedMultiplier: 0 });
    });
    const { container } = render(
      <MemoryRouter initialEntries={[`/game/${gameId}?mode=join`]}>
        <Routes><Route path="/game/:id" element={<GamePage />} /></Routes>
      </MemoryRouter>,
    );
    const cardBack = () => {
      const library = container.querySelector<HTMLElement>('[data-library-pile="0"]');
      if (!library) throw new Error("missing the active player's library");
      return within(library).getByRole("img", { name: "Card back" });
    };
    await waitFor(() => expect(cardBack().getAttribute("src")).toMatch(/^blob:/));
    const oldUrl = cardBack().getAttribute("src");

    await user.click(screen.getByRole("button", { name: "Game menu" }));
    await user.click(screen.getByRole("button", { name: "Settings" }));
    const settings = within(screen.getByRole("dialog", { name: "Settings" }));
    await user.click(settings.getByRole("button", { name: "Data" }));
    await user.click(await settings.findByRole("button", { name: "Delete board-sleeve" }));
    const confirm = within(screen.getByRole("alertdialog", { name: "Delete custom sleeve?" }));
    await user.click(confirm.getByRole("button", { name: "Delete board-sleeve" }));

    await waitFor(() => expect(cardBack()).toHaveAttribute("src", sleeveAsset(sleeve.pattern, sleeve.color)));
    expect(await listCustomSleeves()).toEqual([]);
    expect(revoke).toHaveBeenCalledWith(oldUrl);
  } finally {
    cleanup();
    activateGameSleeve("after-delete-active-sleeve");
    for (const { hash } of await listCustomSleeves()) await deleteCustomSleeve(hash);
    uninstallWebLocks();
    vi.unstubAllGlobals();
    localStorage.removeItem("phase-local-game-sleeves");
  }
});

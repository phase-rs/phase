import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { trackFlight } from "../../../animation/presentationTail.ts";
import { dispatchAction } from "../../../game/dispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { drawAnchors, resolveDrawAim } from "../../animation/cardVfx/cardAnchors.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { isCardGestureHeld, useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory, playerFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { MobileHandDrawer } from "../MobileHandDrawer.tsx";

vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: vi.fn(async () => undefined) }));
vi.mock("../../../hooks/useCardImage.ts", () => ({ useCardImage: () => ({ src: null }) }));

const contact = { pointerId: 1, isPrimary: true, button: 0, clientX: 100, clientY: 100 };

beforeEach(() => {
  vi.clearAllMocks();
  useUiStore.setState(useUiStore.getInitialState());
  useUiStore.getState().setMobileHandOpen(true);
  usePreferencesStore.setState({ handSort: "none" });
  const cards = [
    gameObjectFactory.creature().withId(7).named("First").inHand().build(),
    gameObjectFactory.creature().withId(9).named("Second").inHand().build(),
    gameObjectFactory.creature().withId(11).named("Third").inHand().build(),
  ];
  const player = playerFactory.withId(0).withHand(7, 9, 11).build();
  const gameState = gameStateFactory.withPlayers(player, 1).withObjects(...cards).priority().build();
  setGameStoreForTest({ gameState, gameMode: "local", pendingUndoId: null });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  usePreferencesStore.setState(usePreferencesStore.getInitialState());
});

it("lands on the visible drawer card and keeps it hidden until handoff", () => {
  const release = useAnimationStore.getState().holdDrawVeil(7);
  const { container } = render(<>
    <div data-draw-hand="0"><div data-draw-hand-card="7" /></div>
    <MobileHandDrawer />
  </>);
  try {
    const dialog = screen.getByRole("dialog");
    const grid = dialog.querySelector<HTMLElement>("[data-aim-scroll]")!;
    const card = dialog.querySelector<HTMLElement>('[data-object-id="7"]')!;
    const fan = container.querySelector<HTMLElement>("[data-draw-hand-card]")!;
    for (const [node, box] of [
      [grid, new DOMRect(0, 100, 380, 500)],
      [card, new DOMRect(20, 120, 170, 238)],
      [fan, new DOMRect(0, 400, 90, 126)],
    ] as const) {
      Object.defineProperties(node, { offsetWidth: { value: box.width }, offsetHeight: { value: box.height } });
      node.getBoundingClientRect = () => box;
    }

    // A browser computes the drawer's slide to a matrix; happy-dom keeps the
    // authored percentage, which DOMMatrix rejects.
    for (let node: HTMLElement | null = card; node; node = node.parentElement) node.style.transform = "none";
    const route = { from: "Library", to: "Hand", ownerId: 0 } as const;
    const aim = resolveDrawAim(route, 7, new DOMRect(), true, { x: 50, y: 450, w: 90, h: 126, angleDeg: 0 });
    expect(aim.kind).toBe("own");
    if (aim.kind !== "own") throw new Error("Expected the drawer card's landing pose");
    expect(aim.el).toBe(card);
    expect(aim.pose).toMatchObject({ x: 105, y: 239, w: 170, h: 238 });
    expect(drawAnchors(route, 7, aim.pose).layer).toBe("drawer");
    expect(card).not.toBeVisible();
    act(release);
    expect(card).toBeVisible();
  } finally {
    act(release);
  }
});

it("settles a draw still in flight when the drawer covers or uncovers the fan it aims at", () => {
  const cancel = vi.fn();
  render(<MobileHandDrawer />);
  for (const open of [false, true]) {
    trackFlight(41, cancel);
    expect(cancel).not.toHaveBeenCalled();
    act(() => useUiStore.getState().setMobileHandOpen(open));
    expect(cancel).toHaveBeenCalledTimes(1);
    cancel.mockClear();
  }
});

describe("mobile hand drawer reorder", () => {
  it.each([
    { label: "Move First later", order: [9, 7, 11] },
    { label: "Move Third earlier", order: [7, 11, 9] },
  ])("submits the full hand when tapping $label", ({ label, order }) => {
    render(<MobileHandDrawer />);
    expect(screen.getByRole("button", { name: "Move First earlier" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Move Third later" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: label }));
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "ReorderHand", data: { order } }, 0);
    expect(useUiStore.getState().mobileHandOpen).toBe(true);
  });

  it("uses the handle and drops on the release target rather than the sampled slot", () => {
    render(<MobileHandDrawer />);
    const second = document.querySelector('[data-drawer-slot="9"]');
    const third = document.querySelector('[data-drawer-slot="11"]');
    vi.spyOn(document, "elementFromPoint").mockImplementation((x) => x < 250 ? second : third);
    fireEvent.pointerDown(screen.getByRole("button", { name: "Drag First to reorder" }), contact);
    fireEvent.pointerMove(window, { ...contact, clientX: 200 });
    fireEvent.pointerUp(window, { ...contact, clientX: 300 });
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "ReorderHand", data: { order: [9, 11, 7] } }, 0);
  });

  it("abandons the handle's drop and releases auto-pass if the hand changes", () => {
    render(<MobileHandDrawer />);
    const second = document.querySelector('[data-drawer-slot="9"]');
    vi.spyOn(document, "elementFromPoint").mockReturnValue(second);
    fireEvent.pointerDown(screen.getByRole("button", { name: "Drag First to reorder" }), contact);
    fireEvent.pointerMove(window, { ...contact, clientX: 200 });
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);
    const { gameState } = useGameStore.getState();
    act(() => useGameStore.setState({ gameState: {
      ...gameState!,
      players: gameState!.players.map((p) => p.id === 0 ? { ...p, hand: [7, 11, 9] } : p),
    } }));
    fireEvent.pointerUp(window, { ...contact, clientX: 200 });
    expect(dispatchAction).not.toHaveBeenCalled();
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
  });

  it.each(["sorted", "filtered", "pending cast"])("does not reorder a %s hand", (mode) => {
    if (mode === "sorted") usePreferencesStore.setState({ handSort: "name" });
    if (mode === "filtered") useUiStore.setState({ handFilter: "creatures" });
    if (mode === "pending cast") {
      const { gameState } = useGameStore.getState();
      useGameStore.setState({ gameState: { ...gameState!, has_pending_cast: true } });
    }
    render(<MobileHandDrawer />);
    expect(screen.queryByRole("button", { name: "Move First later" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Drag First to reorder" })).not.toBeInTheDocument();
  });
});

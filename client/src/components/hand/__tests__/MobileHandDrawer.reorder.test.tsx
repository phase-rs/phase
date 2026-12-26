import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { director } from "../../../animation/director.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { trackFlight } from "../../../animation/presentationTail.ts";
import type { AnimationStep } from "../../../animation/types.ts";
import { dispatchAction } from "../../../game/dispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { drawAnchors, measureDrawHand, resolveDrawAim } from "../../animation/cardVfx/cardAnchors.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { isCardGestureHeld, useUiStore } from "../../../stores/uiStore.ts";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildPendingCast, buildStackEntry, gameStateFactory, manaPaymentWaitingForFactory, playerFactory,
} from "../../../test/factories/gameStateFactory.ts";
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
    const stop = trackFlight(41, cancel, true);
    try {
      expect(cancel).not.toHaveBeenCalled();
      act(() => useUiStore.getState().setMobileHandOpen(open));
      expect(cancel).toHaveBeenCalledTimes(1);
      cancel.mockClear();
    } finally {
      stop();
    }
  }
});

it("leaves a non-draw cue running when the drawer opens or closes for a draw in flight", () => {
  const drawCancel = vi.fn();
  const otherCancel = vi.fn();
  render(<MobileHandDrawer />);
  const stopDraw = trackFlight(41, drawCancel, true);
  const stopOther = trackFlight(42, otherCancel);
  try {
    for (const open of [false, true]) {
      act(() => useUiStore.getState().setMobileHandOpen(open));
      expect(drawCancel, `draw when drawer opens=${open}`).toHaveBeenCalledTimes(1);
      expect(otherCancel, `non-draw cue when drawer opens=${open}`).not.toHaveBeenCalled();
      drawCancel.mockClear();
    }
  } finally {
    stopDraw();
    stopOther();
  }
});

/** CR 504.1: the active player draws a Forest at the start of the draw step. */
function forestDraw() {
  const forestLibrary = {
    ...gameObjectFactory.land().withId(41).named("Forest").inLibrary().build(),
    display_visible_to_viewer: false,
  };
  const forestHand = {
    ...gameObjectFactory.land().withId(41).named("Forest").inHand().build(),
    display_visible_to_viewer: true,
  };
  const pre = gameStateFactory
    .withPlayers({ id: 0, hand: [], library: [41] }, 1)
    .withObjects(forestLibrary)
    .priority()
    .build();
  const post = gameStateFactory
    .withPlayers({ id: 0, hand: [41], library: [] }, 1)
    .withObjects(forestHand)
    .priority()
    .build();
  const [step] = normalizeEvents([
    { type: "ZoneChanged", data: { object_id: 41, from: "Library", to: "Hand" } },
    { type: "CardDrawn", data: { object_id: 41, player_id: 0, nth_in_turn: 1, nth_in_step: 1 } },
  ], { preEventState: pre, postEventState: post });
  return { step, post };
}

describe("mobile hand drawer draw cancel", () => {
  const drawerToggle = [
    { label: "opens", before: false, after: true },
    { label: "closes", before: true, after: false },
  ] as const;

  it.each(drawerToggle)("ends the active draw wait at once when the drawer $label while another effect in the step keeps its remaining time", async ({ before, after }) => {
    vi.useFakeTimers({ toFake: ["Date", "performance", "setTimeout", "clearTimeout"] });
    const detach = director.attachPresenter();
    try {
      useUiStore.getState().setMobileHandOpen(before);
      render(<MobileHandDrawer />);
      const { step: draw, post } = forestDraw();
      expect(draw.duration).toBe(450);
      const other = {
        event: { type: "ZoneChanged" as const, data: { object_id: 99, from: "Hand" as const, to: "Graveyard" as const } },
        duration: 300,
      };
      const mixed: AnimationStep = { effects: [...draw.effects, other], duration: draw.duration };
      let run!: Promise<void>;
      act(() => {
        run = director.play({ steps: [mixed], snapshotSeq: 1, state: post });
      });
      const active = useAnimationStore.getState().activeStep!;
      act(() => director.presented(active));
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });

      act(() => { useUiStore.getState().setMobileHandOpen(after); });
      await act(async () => { await vi.advanceTimersByTimeAsync(199); });
      expect(useAnimationStore.getState().activeStep, "still waiting for the other effect").not.toBeNull();
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      expect(useAnimationStore.getState().activeStep, "advances at the other effect's end").toBeNull();
      await act(async () => { await run; });
    } finally {
      detach();
      director.abandon();
      useAnimationStore.getState().clearQueue();
      vi.useRealTimers();
    }
  });

  it.each(drawerToggle)("advances a draw-only step as soon as the drawer $label before the draw starts", async ({ before, after }) => {
    vi.useFakeTimers({ toFake: ["Date", "performance", "setTimeout", "clearTimeout"] });
    const detach = director.attachPresenter();
    try {
      useUiStore.getState().setMobileHandOpen(before);
      render(<MobileHandDrawer />);
      const { step: draw, post } = forestDraw();
      let run!: Promise<void>;
      act(() => {
        run = director.play({ steps: [draw], snapshotSeq: 1, state: post });
      });
      act(() => director.presented(useAnimationStore.getState().activeStep!));
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });
      expect(useAnimationStore.getState().activeStep).not.toBeNull();

      act(() => { useUiStore.getState().setMobileHandOpen(after); });
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      expect(useAnimationStore.getState().activeStep).toBeNull();
      await act(async () => { await run; });
    } finally {
      detach();
      director.abandon();
      useAnimationStore.getState().clearQueue();
      vi.useRealTimers();
    }
  });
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

  it("leaves the targeted card out of the drawer when motion is off, where no held copy stands for it", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    useGameStore.setState({
      waitingFor: { type: "TargetSelection", data: { pending_cast: { object_id: 7 } } } as never,
    });
    render(<MobileHandDrawer />);
    expect(document.querySelector('[data-drawer-slot="7"]')).toBeNull();
    expect(document.querySelector('[data-drawer-slot="9"]')).not.toBeNull();
  });

  const targeting = (pending: { object_id: number; activation_ability_index?: number }, caster: number) => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const waiting = { type: "TargetSelection", data: { player: caster, pending_cast: pending } } as never;
    const activation = pending.activation_ability_index != null;
    const entry = buildStackEntry({
      id: pending.object_id,
      source_id: pending.object_id,
      controller: caster,
      ...(activation
        ? { kind: { type: "ActivatedAbility" as const, data: { source_id: pending.object_id, ability: { targets: [] } } } }
        : {}),
    });
    useGameStore.setState((s) => ({
      waitingFor: waiting,
      gameState: {
        ...s.gameState!,
        waiting_for: waiting,
        stack: [entry],
        derived: {
          stack_entry_details: {
            [String(pending.object_id)]: {
              source_name: "Lightning Bolt",
              kind_label: activation ? "Activated Ability" : "Spell",
              is_pending: true,
            },
          },
        },
      },
    }));
    render(<MobileHandDrawer />);
    // The prompt closes the drawer on mount; the player opens it again.
    act(() => useUiStore.getState().setMobileHandOpen(true));
    expect(useUiStore.getState().mobileHandOpen).toBe(true);
  };

  /** How many children each projected drawer slot has: the card, plus the reorder strip. */
  const projectedSlotSizes = () => {
    useAnimationStore.setState({
      animationNewState: useGameStore.getState().gameState, animationLegalActionsByObject: {},
    });
    const sizes = new Set<number>();
    // happy-dom lays nothing out, and keeps the drawer's slide as a percentage that DOMMatrix rejects.
    for (let node = document.querySelector<HTMLElement>("[data-draw-drawer-hand]"); node; node = node.parentElement) {
      node.style.transform = "none";
    }
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(170);
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(238);
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const slot = this.parentElement;
      if (slot?.className === "min-w-0" && !slot.hasAttribute("data-drawer-slot")) sizes.add(slot.childElementCount);
      return new DOMRect(0, 0, 170, 238);
    });
    measureDrawHand(0);
    useAnimationStore.setState(useAnimationStore.getInitialState());
    return [...sizes];
  };

  // Another seat casting a card out of this hand does not take this seat's own cast lock.
  it("offers no reorder while a card is left out, whoever is casting it", () => {
    targeting({ object_id: 7 }, 1);
    expect(document.querySelector('[data-drawer-slot="7"]')).toBeNull();
    expect(screen.queryByRole("button", { name: "Drag Second to reorder" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Move Second later" })).not.toBeInTheDocument();
    // The draw's landing pose is measured against the same, strip-less slots.
    expect(projectedSlotSizes()).toEqual([1]);
  });

  it("keeps an activation's source in the drawer when motion is off", () => {
    targeting({ object_id: 7, activation_ability_index: 0 }, 0);
    expect(document.querySelector('[data-drawer-slot="7"]')).not.toBeNull();
    expect(screen.getByRole("button", { name: "Drag First to reorder" })).toBeInTheDocument();
    expect(projectedSlotSizes()).toEqual([2]);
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

  describe("Escape during a drag", () => {
    function DrawerWithShortcuts({ withLog = false }: { withLog?: boolean }) {
      useKeyboardShortcuts();
      return (
        <>
          <MobileHandDrawer />
          {withLog && <aside data-game-log-panel=""><input type="search" /></aside>}
        </>
      );
    }
    const escape = { key: "Escape", code: "Escape" };

    /** A drag over the second card with the player's Resolve All armed, which Escape on the board cancels. */
    const startDrag = (withLog = false) => {
      useGameStore.setState((s) => ({
        gameState: { ...s.gameState!, auto_pass: { 0: { type: "UntilStackEmpty" } } } as never,
      }));
      render(<DrawerWithShortcuts withLog={withLog} />);
      vi.spyOn(document, "elementFromPoint").mockReturnValue(document.querySelector('[data-drawer-slot="9"]'));
      const handle = screen.getByRole("button", { name: "Drag First to reorder" });
      fireEvent.pointerDown(handle, contact);
      fireEvent.pointerMove(window, { ...contact, clientX: 200 });
      expect(isCardGestureHeld(useUiStore.getState())).toBe(true);
      return handle;
    };

    it.each([
      { focus: "on the handle", target: (handle: HTMLElement) => handle },
      { focus: "outside the drawer", target: () => document.body },
    ])("drops only the drag while the key is held, with focus $focus", ({ target }) => {
      const at = target(startDrag());
      if (at === document.body) (document.activeElement as HTMLElement | null)?.blur();
      else act(() => at.focus());
      expect(document.activeElement).toBe(at);
      fireEvent.keyDown(at, escape);
      expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
      for (let i = 0; i < 3; i++) fireEvent.keyDown(at, { ...escape, repeat: true });
      expect(useUiStore.getState().mobileHandOpen).toBe(true);
      fireEvent.pointerUp(window, { ...contact, clientX: 200 });
      fireEvent.keyDown(at, { ...escape, repeat: true });
      expect(useUiStore.getState().mobileHandOpen).toBe(true);
      expect(dispatchAction).not.toHaveBeenCalled();

      fireEvent.keyUp(at, escape);
      fireEvent.keyDown(at, escape);
      expect(useUiStore.getState().mobileHandOpen).toBe(false);
    });

    it("cancels the drag before Escape can reach the focused log", () => {
      startDrag(true);
      const search = screen.getByRole("searchbox");
      act(() => search.focus());
      expect(search).toHaveFocus();
      expect(fireEvent.keyDown(search, escape)).toBe(false);
      fireEvent.keyUp(search, escape);
      expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
      expect(useUiStore.getState().mobileHandOpen).toBe(true);
      fireEvent.pointerUp(window, { ...contact, clientX: 200 });
      expect(dispatchAction).not.toHaveBeenCalled();
    });

    it("keeps the first press from a menu opened during the drag", () => {
      const handle = startDrag();
      const menu = vi.fn();
      window.addEventListener("keydown", menu, true);
      try {
        fireEvent.keyDown(handle, escape);
        fireEvent.keyDown(handle, { ...escape, repeat: true });
        expect(menu).not.toHaveBeenCalled();
        fireEvent.keyUp(handle, escape);
        fireEvent.keyDown(handle, escape);
        expect(menu).toHaveBeenCalledTimes(1);
      } finally {
        window.removeEventListener("keydown", menu, true);
      }
    });

    it("gives the key back once it comes up", () => {
      const handle = startDrag();
      fireEvent.keyDown(handle, escape);
      fireEvent.keyDown(handle, { ...escape, repeat: true });
      expect(useUiStore.getState().mobileHandOpen).toBe(true);
      fireEvent.keyUp(handle, escape);
      // Only a listener that is gone lets this one by: a fresh press would end the claim by itself.
      fireEvent.keyDown(handle, { ...escape, repeat: true });
      expect(useUiStore.getState().mobileHandOpen).toBe(false);
    });

    it("leaves the game's own Escape working after the drawer closes", () => {
      const handle = startDrag();
      fireEvent.keyDown(handle, escape);
      fireEvent.keyUp(handle, escape);
      act(() => useUiStore.getState().setMobileHandOpen(false));
      expect(dispatchAction).not.toHaveBeenCalled();
      fireEvent.keyDown(document.body, escape);
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "CancelAutoPass" });
    });

    it("lets a fresh Escape through when the first one's release was never seen", () => {
      const handle = startDrag();
      fireEvent.keyDown(handle, escape);
      fireEvent.keyDown(handle, escape);
      expect(useUiStore.getState().mobileHandOpen).toBe(false);
    });

    it("leaves a new drag alone while the key that ended the last one is still down", () => {
      const handle = startDrag();
      fireEvent.keyDown(handle, escape);
      fireEvent.pointerUp(window, { ...contact, clientX: 200 });
      expect(dispatchAction).not.toHaveBeenCalled();
      fireEvent.pointerDown(handle, contact);
      fireEvent.pointerMove(window, { ...contact, clientX: 200 });
      fireEvent.keyDown(handle, { ...escape, repeat: true });
      expect(isCardGestureHeld(useUiStore.getState())).toBe(true);
      fireEvent.pointerUp(window, { ...contact, clientX: 200 });
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "ReorderHand", data: { order: [9, 7, 11] } }, 0);
      fireEvent.keyUp(handle, escape);
    });
  });

  it.each([
    { seat: 0, owner: 0, locked: true },
    { seat: 1, owner: 1, locked: false },
    { seat: 2, owner: 2, locked: false },
    { seat: 0, owner: 1, locked: true },
  ])("locks sort and drag for seat 0 only when seat 0 is casting (caster $seat, owner $owner)", ({ seat, owner, locked }) => {
    const state = useGameStore.getState().gameState!;
    const spell = gameObjectFactory.creature().withId(21).named("Spell").params({
      zone: "Stack", owner, controller: seat,
    }).build();
    setGameStoreForTest({
      gameState: {
        ...state,
        players: [...state.players, playerFactory.withId(2).build()],
        objects: { ...state.objects, [spell.id]: spell },
        stack: [buildStackEntry({ id: spell.id, source_id: spell.id, controller: seat })],
        has_pending_cast: true,
        pending_cast: buildPendingCast({ object_id: spell.id }),
        derived: {
          stack_entry_details: {
            [String(spell.id)]: { source_name: "Lightning Bolt", kind_label: "Spell", is_pending: true },
          },
        },
        // Another seat answers the prompt: the stack entry's controller still names the caster.
        waiting_for: manaPaymentWaitingForFactory.forPlayer((seat + 1) % 3).build(),
      },
    });
    render(<MobileHandDrawer />);
    const sort = screen.getAllByRole("combobox")[0];
    const handle = screen.queryByRole("button", { name: "Drag First to reorder" });
    if (locked) {
      expect(sort).toBeDisabled();
      expect(handle).not.toBeInTheDocument();
      return;
    }
    expect(sort).not.toBeDisabled();
    const second = document.querySelector('[data-drawer-slot="9"]');
    vi.spyOn(document, "elementFromPoint").mockReturnValue(second);
    fireEvent.pointerDown(screen.getByRole("button", { name: "Drag First to reorder" }), contact);
    fireEvent.pointerMove(window, { ...contact, clientX: 200 });
    fireEvent.pointerUp(window, { ...contact, clientX: 200 });
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "ReorderHand", data: { order: [9, 7, 11] } }, 0);
  });

  it.each(["sorted", "filtered"])("does not reorder a %s hand", (mode) => {
    if (mode === "sorted") usePreferencesStore.setState({ handSort: "name" });
    if (mode === "filtered") useUiStore.setState({ handFilter: "creatures" });
    render(<MobileHandDrawer />);
    expect(screen.queryByRole("button", { name: "Move First later" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Drag First to reorder" })).not.toBeInTheDocument();
  });
});

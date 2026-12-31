import type { CSSProperties, ComponentProps, ReactNode, RefObject } from "react";
import { act } from "react";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within, type RenderResult } from "@testing-library/react";

// Motion caches the media-query listener and captures RAF. Install both browser
// controls before imports; keep the real JS driver rather than Happy DOM's WAAPI.
const browser = vi.hoisted(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance", "requestAnimationFrame", "cancelAnimationFrame"] });
  const preference = { matches: false };
  const listeners = new Set<() => void>();
  const matchMedia = Object.getOwnPropertyDescriptor(window, "matchMedia");
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: vi.fn((query: string) => ({
      get matches() { return query === "(prefers-reduced-motion)" && preference.matches; },
      media: query,
      addEventListener: (_type: string, listener: () => void) => { listeners.add(listener); },
      removeEventListener: (_type: string, listener: () => void) => { listeners.delete(listener); },
      addListener: (listener: () => void) => { listeners.add(listener); },
      removeListener: (listener: () => void) => { listeners.delete(listener); },
    })),
  });
  const animate = Object.getOwnPropertyDescriptor(Element.prototype, "animate");
  const htmlAnimate = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "animate");
  Reflect.deleteProperty(Element.prototype, "animate");
  Reflect.deleteProperty(HTMLElement.prototype, "animate");
  return { animate, htmlAnimate, matchMedia, preference, listeners, passthrough: true };
});

import { StackDisplay } from "../StackDisplay.tsx";
import { AnimationOverlay } from "../../animation/AnimationOverlay.tsx";
import { GraveyardPile } from "../../zone/GraveyardPile.tsx";
import { stackSlideWaitMs } from "../../../animation/boardMotion.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import type { StepEffect } from "../../../animation/types.ts";
import {
  clearTargetsIllegalCues,
  endTargetsIllegalHolds,
  holdTargetsIllegal,
  resetTargetsIllegalCues,
  targetsIllegalHoldFor,
  type TargetsIllegalHold,
} from "../../../animation/targetsIllegalCues.ts";
import { flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import type { GameEvent, GameState, GameObject, StackDisplayGroup, StackEntry as StackEntryType, StackEntryDisplay } from "../../../adapter/types.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPlayers, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";

vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof import("framer-motion")>();
  type PresenceProps = ComponentProps<typeof actual.AnimatePresence>;
  const PreservedPresence = (props: PresenceProps) => (
    browser.passthrough ? <>{props.children}</> : <actual.AnimatePresence {...props} />
  );
  return { ...actual, AnimatePresence: PreservedPresence };
});

vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children, style }: { children: ReactNode; style?: CSSProperties }) => (
    <div data-testid="stack-widget" data-flex-zone="stackPanel" style={style}>{children}</div>
  ),
}));

vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: vi.fn() }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));
vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));
vi.mock("../../animation/CastArcAnimation.tsx", () => ({
  CastArcAnimation: () => null,
  BoardFlightStill: () => null,
}));
vi.mock("../../animation/MillRevealAnimation.tsx", () => ({ MillRevealAnimation: () => null }));
vi.mock("../../animation/RippleRevealAnimation.tsx", () => ({ RippleRevealAnimation: () => null }));
vi.mock("../../animation/ParticleCanvas.tsx", async () => {
  const { forwardRef } = await import("react");
  return { ParticleCanvas: forwardRef(() => null) };
});

const BOLT = 70;
// A spell is its own stack entry: the engine gives both the same id.
const BOLT_OBJECT = BOLT;
const KAVU = 80;
const KAVU_OBJECT = 8;
const SORC = 90;
const SORC_OBJECT = 9;

const boltObject = buildGameObject({
  id: BOLT_OBJECT, card_id: 70, name: "Lightning Bolt", zone: "Stack",
  owner: 0, controller: 0, display_visible_to_viewer: true,
});
const kavuObject = buildGameObject({
  id: KAVU_OBJECT, card_id: 71, name: "Flametongue Kavu", zone: "Battlefield",
  owner: 0, controller: 0, display_visible_to_viewer: true,
});
const sorcObject = buildGameObject({
  id: SORC_OBJECT, card_id: 72, name: "Prodigal Sorcerer", zone: "Battlefield",
  owner: 0, controller: 0, display_visible_to_viewer: true,
});
const allObjects = [boltObject, kavuObject, sorcObject];

const boltEntry = buildStackEntry({
  id: BOLT,
  source_id: BOLT_OBJECT,
  controller: 0,
  kind: { type: "Spell", data: { card_id: 70, ability: { targets: [{ Object: 150 }] } } },
});
const kavuEntry = buildStackEntry({
  id: KAVU,
  source_id: KAVU_OBJECT,
  controller: 0,
  kind: {
    type: "TriggeredAbility",
    data: {
      source_id: KAVU_OBJECT,
      source_name: "Flametongue Kavu",
      description: "When Flametongue Kavu enters, it deals 4 damage to target creature.",
      ability: { targets: [{ Object: 150 }] },
    },
  },
});
const sorcEntry = buildStackEntry({
  id: SORC,
  source_id: SORC_OBJECT,
  controller: 0,
  kind: {
    type: "TriggeredAbility",
    data: {
      source_id: SORC_OBJECT,
      source_name: "Prodigal Sorcerer",
      description: "{T}: Prodigal Sorcerer deals 1 damage to any target.",
      ability: { targets: [{ Object: 150 }] },
    },
  },
});

const kavuTargetDetails: Record<string, StackEntryDisplay> = {
  [String(KAVU)]: {
    source_name: "Flametongue Kavu",
    kind_label: "Triggered",
    controller: 0,
    targets: [
      { target: { Player: 1 }, label: "Opponent" },
      { target: { Object: 90 }, label: "Target creature" },
      { target: { Object: 91 }, label: "Target creature" },
    ],
  },
};

function makeState({
  stack,
  objects = allObjects,
  groups,
  details,
  revealed,
}: {
  stack: StackEntryType[];
  objects?: GameObject[];
  groups?: StackDisplayGroup[];
  details?: Record<string, StackEntryDisplay>;
  revealed?: Record<string, string[]>;
}): GameState {
  return buildGameState({
    objects: buildObjectMap(...objects),
    stack,
    derived: {
      ...(groups ? { stack_display_groups: groups } : {}),
      ...(details ? { stack_entry_details: details } : {}),
      ...(revealed ? { stack_revealed_cards: revealed } : {}),
    },
  });
}

function commit(state: GameState): void {
  act(() => {
    useGameStore.setState({ gameState: state, waitingFor: state.waiting_for });
  });
}

function panel() {
  return screen.getByTestId("stack-panel");
}

function row(id: number) {
  return document.querySelector<HTMLElement>(`[data-stack-entry="${id}"]`);
}

function cardWrapper(id: number) {
  return row(id)!.querySelector<HTMLElement>("div.overflow-hidden")!;
}

function shownCount(): string | null | undefined {
  const title = screen.getByText("Stack").parentElement!;
  return title.querySelectorAll("span")[1]?.textContent;
}

function resetStores(): void {
  useGameStore.getState().reset();
  usePreferencesStore.setState({
    ...usePreferencesStore.getInitialState(),
    animationSpeedMultiplier: 1,
    showOwnerPrintings: false,
  });
  useUiStore.setState(useUiStore.getInitialState());
  act(() => {
    cancelPresentationTails();
    useAnimationStore.getState().clearQueue();
    useAnimationStore.setState({ abandonedSnapshotSeq: 0, presentationSnapshotSeq: 0 });
  });
  resetTargetsIllegalCues();
  browser.passthrough = true;
  browser.preference.matches = false;
  act(() => { for (const listener of browser.listeners) listener(); });
}

beforeEach(() => {
  resetStores();
});

afterEach(() => {
  cleanup();
  cancelPresentationTails();
  resetTargetsIllegalCues();
  act(() => useAnimationStore.getState().clearQueue());
  useGameStore.getState().reset();
  browser.passthrough = true;
});

afterAll(() => {
  vi.useRealTimers();
  if (browser.matchMedia) Object.defineProperty(window, "matchMedia", browser.matchMedia);
  else Reflect.deleteProperty(window, "matchMedia");
  if (browser.animate) Object.defineProperty(Element.prototype, "animate", browser.animate);
  if (browser.htmlAnimate) Object.defineProperty(HTMLElement.prototype, "animate", browser.htmlAnimate);
});

describe("StackDisplay all-targets-illegal hold", () => {
  it("holds one grey card in a panel of the same size, with a count of 0 and no Next badge, for 449 ms", async () => {
    setGameStoreForTest({ gameState: makeState({ stack: [boltEntry] }) });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const width = panel().style.width;
    const height = panel().style.height;
    const widget = screen.getByTestId("stack-widget");
    const anchorTop = widget.style.top;
    const anchorWidth = widget.style.width;
    expect(shownCount()).toBe("1");

    let hold!: TargetsIllegalHold;
    act(() => {
      hold = holdTargetsIllegal(BOLT, 1)!;
    });
    commit(makeState({ stack: [], objects: [] }));

    const held = row(BOLT)!;
    expect(shownCount()).toBe("0");
    expect(panel().style.width).toBe(width);
    expect(panel().style.height).toBe(height);
    expect(widget.style.top).toBe(anchorTop);
    expect(widget.style.width).toBe(anchorWidth);
    expect(cardWrapper(BOLT).style.filter).toBe("grayscale(1) brightness(0.72)");
    expect(screen.getByText("All targets illegal")).toBeInTheDocument();
    expect(screen.queryByTestId("stack-next-badge")).toBeNull();
    expect(held).toHaveAttribute("inert");
    expect(held).toHaveAttribute("aria-hidden", "true");
    expect(held).toHaveAttribute("data-stack-departing", "");
    expect(held).not.toHaveAttribute("data-card-hover");
    expect(held.style.pointerEvents).toBe("none");
    expect(panel().closest("[inert]")).not.toBeNull();
    expect(panel().firstElementChild).toHaveClass("pointer-events-none");

    await act(async () => { await vi.advanceTimersByTimeAsync(449); });
    expect(row(BOLT)).not.toBeNull();
    expect(shownCount()).toBe("0");
    expect(screen.getByText("All targets illegal")).toBeInTheDocument();

    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
    expect(row(BOLT)).toBeNull();
    expect(screen.queryByTestId("stack-panel")).toBeNull();
    hold.cancel();
  });

  it("makes the grey card a picture from its first frame, before the board that removes it commits", () => {
    const before = makeState({ stack: [boltEntry, sorcEntry] });
    setGameStoreForTest({ gameState: before });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const node = row(SORC)!;
    const places = [row(BOLT)!.style.top, node.style.top, panel().style.width, panel().style.height];
    node.focus();
    expect(document.activeElement).toBe(node);
    expect(shownCount()).toBe("2");

    let hold!: TargetsIllegalHold;
    act(() => { hold = holdTargetsIllegal(SORC, 1)!; });

    const expectPicture = () => {
      expect(row(SORC)).toBe(node);
      expect(cardWrapper(SORC).style.filter).toBe("grayscale(1) brightness(0.72)");
      expect(node).toHaveAttribute("inert");
      expect(node.style.pointerEvents).toBe("none");
      expect(node.contains(document.activeElement)).toBe(false);
      expect(node.querySelector('[data-testid="stack-next-badge"]')).toBeNull();
      expect(row(BOLT)!.querySelector('[data-testid="stack-next-badge"]')).not.toBeNull();
      expect(row(BOLT)).not.toHaveAttribute("inert");
      expect(shownCount()).toBe("1");
      expect([row(BOLT)!.style.top, node.style.top, panel().style.width, panel().style.height]).toEqual(places);
    };
    // The committed board still lists the failed entry.
    expect(useGameStore.getState().gameState).toBe(before);
    expectPicture();
    commit(makeState({ stack: [boltEntry] }));
    expectPicture();
    hold.cancel();
  });

  it("shows no live entry and no Next card from the first grey frame of the last entry", () => {
    setGameStoreForTest({ gameState: makeState({ stack: [boltEntry] }) });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    let hold!: TargetsIllegalHold;
    act(() => { hold = holdTargetsIllegal(BOLT, 1)!; });

    expect(useGameStore.getState().gameState!.stack).toHaveLength(1);
    expect(shownCount()).toBe("0");
    expect(screen.queryByTestId("stack-next-badge")).toBeNull();
    expect(row(BOLT)).toHaveAttribute("inert");
    expect(panel().closest("[inert]")).not.toBeNull();
    hold.cancel();
  });

  describe("with owner printings", () => {
    // Lightning Bolt: "Lightning Bolt deals 3 damage to any target." The second
    // copy has another printing, so owner printings unfold the pairs it is in.
    const [FIRST, SECOND, THIRD, FAILED] = [171, 172, 173, 174];
    const ids = [FIRST, SECOND, THIRD, FAILED];
    const bolt = (id: number) => buildStackEntry({
      id, source_id: id, controller: 0,
      kind: { type: "Spell", data: { card_id: 70, ability: { targets: [{ Object: 150 }] } } },
    });
    const printing = (set: string): StackEntryDisplay => ({
      source_name: "Lightning Bolt", kind_label: "Spell", controller: 0,
      printing: { set_code: set, collector_number: "1" },
      printed_ref: { oracle_id: "lightning-bolt", face_name: "Lightning Bolt" },
    });
    const details = { [FIRST]: printing("lea"), [SECOND]: printing("m10"), [THIRD]: printing("lea"), [FAILED]: printing("lea") };
    const objects = ids.map((id) => buildGameObject({
      id, card_id: 70, name: "Lightning Bolt", zone: "Stack", owner: 0, controller: 0, display_visible_to_viewer: true,
    }));
    const boltState = (...members: number[][]) => makeState({
      stack: members.flat().map(bolt), objects, details,
      groups: members.map((group) => ({ representative: group[0], member_ids: group, count: group.length })),
    });
    const showPrintings = (showOwnerPrintings: boolean) => act(() => { usePreferencesStore.setState({ showOwnerPrintings }); });
    const places = (drawn: number[]) => drawn.map((id) => [parseFloat(row(id)!.style.top), Number(row(id)!.style.zIndex)]);
    const expectOrder = (drawn: number[]) => {
      const drawnPlaces = places(drawn);
      for (let index = 1; index < drawn.length; index += 1) {
        expect(drawnPlaces[index][0]).toBeGreaterThan(drawnPlaces[index - 1][0]);
        expect(drawnPlaces[index][1]).toBeGreaterThan(drawnPlaces[index - 1][1]);
      }
    };
    const expectOnlyGrey = (id: number, live: number[]) => {
      expect(cardWrapper(id).style.filter).toBe("grayscale(1) brightness(0.72)");
      expect(row(id)).toHaveAttribute("inert");
      expect(screen.getAllByText("All targets illegal")).toHaveLength(1);
      expect(row(id)).toContainElement(screen.getByText("All targets illegal"));
      for (const other of live) {
        expect(cardWrapper(other).style.filter).toBe("");
        expect(row(other)).not.toHaveAttribute("inert");
      }
    };

    it("counts a folded group's failed member out before the board commits and keeps the group playable", () => {
      setGameStoreForTest({ gameState: boltState([FIRST, SECOND, THIRD]) });
      render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
      expect(screen.getByTestId("stack-group-count")).toHaveTextContent("×3");
      let hold!: TargetsIllegalHold;
      act(() => { hold = holdTargetsIllegal(THIRD, 1)!; });

      expect(shownCount()).toBe("2");
      expect(screen.getByTestId("stack-group-count")).toHaveTextContent("×2");
      expect(row(FIRST)).not.toHaveAttribute("inert");
      expect(cardWrapper(FIRST).style.filter).toBe("");
      expect(screen.getAllByText("All targets illegal")).toHaveLength(1);
      hold.cancel();
    });

    it("keeps the engine's order when a folded group splits during a hold", () => {
      setGameStoreForTest({ gameState: boltState([FIRST, SECOND], [THIRD], [FAILED]) });
      render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
      let hold!: TargetsIllegalHold;
      act(() => { hold = holdTargetsIllegal(FAILED, 1)!; });
      commit(boltState([FIRST, SECOND], [THIRD]));
      expect(row(SECOND)).toBeNull();

      showPrintings(true);
      expectOrder(ids);
      const split = places(ids);
      act(() => { useGameStore.setState((state) => ({ gameState: { ...state.gameState! } })); });
      expect(places(ids)).toEqual(split);
      expect(row(THIRD)!.querySelector('[data-testid="stack-next-badge"]')).not.toBeNull();
      showPrintings(false);
      expectOrder([FIRST, THIRD, FAILED]);
      hold.cancel();
    });

    it("gives a failed member its own grey card when its group splits before the commit", () => {
      setGameStoreForTest({ gameState: boltState([FIRST, SECOND], [THIRD]) });
      render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
      let hold!: TargetsIllegalHold;
      act(() => { hold = holdTargetsIllegal(SECOND, 1)!; });
      expect(row(SECOND)).toBeNull();

      showPrintings(true);
      expectOnlyGrey(SECOND, [FIRST, THIRD]);
      expectOrder([FIRST, SECOND, THIRD]);
      expect(shownCount()).toBe("2");
      hold.cancel();
    });

    it("keeps the failed card's own picture when its group folds before the commit", () => {
      usePreferencesStore.setState({ showOwnerPrintings: true });
      setGameStoreForTest({ gameState: boltState([FIRST, SECOND], [THIRD]) });
      render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
      let hold!: TargetsIllegalHold;
      act(() => { hold = holdTargetsIllegal(SECOND, 1)!; });
      expectOnlyGrey(SECOND, [FIRST, THIRD]);

      showPrintings(false);
      expectOnlyGrey(SECOND, [FIRST, THIRD]);
      expectOrder([FIRST, SECOND, THIRD]);
      expect(shownCount()).toBe("2");
      hold.cancel();
    });

    it("counts a failed member out once when it is still arriving and its group folds", () => {
      usePreferencesStore.setState({ showOwnerPrintings: true });
      setGameStoreForTest({ gameState: boltState([FIRST, SECOND, THIRD]) });
      useAnimationStore.getState().veilFlight(SECOND);
      render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
      let hold!: TargetsIllegalHold;
      act(() => { hold = holdTargetsIllegal(SECOND, 1)!; });
      showPrintings(false);
      expect(within(row(FIRST)!).getByTestId("stack-group-count")).toHaveTextContent("×2");
      hold.cancel();
      act(() => useAnimationStore.getState().unveilFlight(SECOND));
    });
  });

  it("keeps the pile's order when it first draws with a card already failed", () => {
    setGameStoreForTest({ gameState: makeState({ stack: [boltEntry, sorcEntry] }) });
    const hold = holdTargetsIllegal(SORC, 1)!;
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(row(SORC)).toHaveAttribute("inert");
    expect(parseFloat(row(BOLT)!.style.top)).toBe(0);
    expect(parseFloat(row(SORC)!.style.top)).toBeGreaterThan(0);
    act(() => hold.cancel());
  });

  it("ends a hold for good when animation is turned off", () => {
    setGameStoreForTest({ gameState: makeState({ stack: [boltEntry, sorcEntry] }) });
    render(
      <>
        <StackDisplay effectiveMultiplayerBoardLayout="focused" />
        <AnimationOverlay containerRef={{ current: null }} />
      </>,
    );
    act(() => { holdTargetsIllegal(SORC, 1); });
    expect(cardWrapper(SORC).style.filter).toBe("grayscale(1) brightness(0.72)");

    for (const speed of [0, 1]) {
      act(() => { usePreferencesStore.setState({ animationSpeedMultiplier: speed }); });
      expect(targetsIllegalHoldFor(SORC)).toBeUndefined();
      expect(cardWrapper(SORC).style.filter).toBe("");
      expect(row(SORC)).not.toHaveAttribute("inert");
      expect(shownCount()).toBe("2");
    }
  });

  it("keeps live positions and play state while the top card is held", () => {
    setGameStoreForTest({
      gameState: makeState({ stack: [boltEntry, kavuEntry, sorcEntry] }),
    });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const boltTop = row(BOLT)!.style.top;
    const kavuTop = row(KAVU)!.style.top;
    const sorcTop = row(SORC)!.style.top;

    let hold!: TargetsIllegalHold;
    act(() => {
      hold = holdTargetsIllegal(SORC, 1)!;
    });
    commit(makeState({ stack: [boltEntry, kavuEntry] }));

    const held = row(SORC)!;
    expect(shownCount()).toBe("2");
    expect(row(BOLT)!.style.top).toBe(boltTop);
    expect(row(KAVU)!.style.top).toBe(kavuTop);
    expect(held.style.top).toBe(sorcTop);
    expect(held.querySelector('[data-testid="stack-next-badge"]')).toBeNull();
    expect(row(KAVU)!.querySelector('[data-testid="stack-next-badge"]')).not.toBeNull();
    expect(screen.getAllByTestId("stack-callout")).toHaveLength(1);
    expect(screen.getByTestId("stack-callout")).toHaveTextContent("Flametongue Kavu");
    expect(row(KAVU)!.getAttribute("aria-describedby")).not.toBeNull();
    expect(held.getAttribute("aria-describedby")).toBeNull();

    expect(held.style.pointerEvents).toBe("none");
    expect(held).toHaveAttribute("inert");
    expect(row(BOLT)!.style.pointerEvents).toBe("");
    expect(row(BOLT)).not.toHaveAttribute("inert");
    expect(panel().closest("[inert]")).toBeNull();
    expect(panel().firstElementChild).toHaveClass("pointer-events-auto");

    act(() => useUiStore.getState().dismissPreview());
    fireEvent.click(row(BOLT)!);
    expect(useUiStore.getState().inspectedObjectId).toBe(BOLT_OBJECT);
    hold.cancel();
  });

  it("shows exactly the live top's callout when the top of two entries is held", () => {
    setGameStoreForTest({
      gameState: makeState({ stack: [kavuEntry, sorcEntry] }),
    });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

    let hold!: TargetsIllegalHold;
    act(() => {
      hold = holdTargetsIllegal(SORC, 1)!;
    });
    commit(makeState({ stack: [kavuEntry] }));

    expect(screen.getAllByTestId("stack-callout")).toHaveLength(1);
    expect(screen.getByTestId("stack-callout")).toHaveTextContent("Flametongue Kavu");
    expect(row(KAVU)!.getAttribute("aria-describedby")).not.toBeNull();
    expect(row(SORC)!.getAttribute("aria-describedby")).toBeNull();
    hold.cancel();
  });

  it("keeps Flametongue Kavu's open callout as the same node through the hold and lets it leave with the panel", async () => {
    browser.passthrough = false;
    setGameStoreForTest({ gameState: makeState({ stack: [kavuEntry] }) });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    const callout = screen.getByTestId("stack-callout");
    const text = callout.textContent;
    const opener = within(callout).getByRole("button", { name: /auto-pass/i });

    let hold!: TargetsIllegalHold;
    act(() => {
      hold = holdTargetsIllegal(KAVU, 1)!;
    });
    commit(makeState({ stack: [] }));

    expect(screen.getByTestId("stack-callout")).toBe(callout);
    expect(callout.textContent).toBe(text);
    expect(callout).toHaveAttribute("inert");
    expect(callout).toHaveAttribute("aria-hidden", "true");

    // The portaled bubble is outside the panel's inert wrapper: its own attributes make it inert.
    expect(opener.closest("[inert]")).toBe(callout);
    expect(callout).toHaveClass("pointer-events-none");

    await act(async () => { await vi.advanceTimersByTimeAsync(449); });
    expect(screen.getByTestId("stack-callout")).toBe(callout);

    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    expect(document.querySelector("[data-stack-callout]")).toBeNull();
    await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
    expect(screen.queryByTestId("stack-panel")).toBeNull();
    hold.cancel();
  });

  it("keeps a callout the player closed closed through the hold", async () => {
    setGameStoreForTest({ gameState: makeState({ stack: [kavuEntry] }) });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await act(async () => { await vi.advanceTimersByTimeAsync(50); });
    expect(screen.getByTestId("stack-callout")).toBeInTheDocument();

    fireEvent.keyDown(row(KAVU)!, { key: "Escape" });
    expect(screen.queryByTestId("stack-callout")).toBeNull();

    let hold!: TargetsIllegalHold;
    act(() => {
      hold = holdTargetsIllegal(KAVU, 1)!;
    });
    commit(makeState({ stack: [] }));
    expect(row(KAVU)).not.toBeNull();
    expect(screen.queryByTestId("stack-callout")).toBeNull();
    hold.cancel();
  });

  it("keeps a dialog opened from the only entry open through a hold and closable", async () => {
    setGameStoreForTest({
      gameState: makeState({ stack: [kavuEntry], details: kavuTargetDetails }),
    });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await act(async () => { await vi.advanceTimersByTimeAsync(100); });

    fireEvent.click(screen.getByRole("button", { name: "+1 more" }));
    const dialog = screen.getByRole("dialog", { name: "All targets" });

    let hold!: TargetsIllegalHold;
    act(() => {
      hold = holdTargetsIllegal(KAVU, 1)!;
    });
    commit(makeState({ stack: [] }));

    expect(dialog).toBeInTheDocument();
    expect(dialog.closest("[inert]")).toBeNull();
    expect(screen.getByTestId("stack-callout")).toHaveAttribute("inert");
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(screen.queryByRole("dialog", { name: "All targets" })).not.toBeInTheDocument();
    hold.cancel();
  });

  it("draws a second entry held during the first hold, each on its own clock", async () => {
    setGameStoreForTest({
      gameState: makeState({ stack: [boltEntry, kavuEntry] }),
    });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

    let kavuHold!: TargetsIllegalHold;
    act(() => {
      kavuHold = holdTargetsIllegal(KAVU, 1)!;
    });
    commit(makeState({ stack: [boltEntry] }));
    expect(row(KAVU)).not.toBeNull();

    await act(async () => { await vi.advanceTimersByTimeAsync(100); });
    let boltHold!: TargetsIllegalHold;
    act(() => {
      boltHold = holdTargetsIllegal(BOLT, 1)!;
    });
    commit(makeState({ stack: [] }));
    expect(row(KAVU)).not.toBeNull();
    expect(row(BOLT)).not.toBeNull();
    expect(parseFloat(row(KAVU)!.style.top)).toBeGreaterThan(parseFloat(row(BOLT)!.style.top));

    await act(async () => { await vi.advanceTimersByTimeAsync(349); });
    expect(row(KAVU)).not.toBeNull();
    expect(row(BOLT)).not.toBeNull();

    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
    expect(row(KAVU)).toBeNull();
    expect(row(BOLT)).not.toBeNull();

    await act(async () => { await vi.advanceTimersByTimeAsync(99); });
    expect(row(BOLT)).not.toBeNull();
    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
    expect(row(BOLT)).toBeNull();
    kavuHold.cancel();
    boltHold.cancel();
  });

  it("draws a newly pushed entry above the held card", () => {
    setGameStoreForTest({ gameState: makeState({ stack: [boltEntry] }) });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

    let hold!: TargetsIllegalHold;
    act(() => {
      hold = holdTargetsIllegal(BOLT, 1)!;
    });
    commit(makeState({ stack: [] }));
    const heldTop = parseFloat(row(BOLT)!.style.top);
    const heldZ = Number(row(BOLT)!.style.zIndex);

    commit(makeState({ stack: [kavuEntry] }));
    const live = row(KAVU)!;
    expect(parseFloat(live.style.top)).toBeGreaterThan(heldTop);
    expect(Number(live.style.zIndex)).toBeGreaterThan(heldZ);
    expect(shownCount()).toBe("1");
    expect(live.querySelector('[data-testid="stack-next-badge"]')).not.toBeNull();
    expect(row(BOLT)!.querySelector('[data-testid="stack-next-badge"]')).toBeNull();
    hold.cancel();
  });

  it("records the same stack-slide wait with and without a hold", () => {
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    const measure = (withHold: boolean): number => {
      const rectSpy = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
        return this.getAttribute("data-testid") === "stack-panel"
          ? new DOMRect(200, 100, 240, 400)
          : originalRect.call(this);
      });
      try {
        setGameStoreForTest({
          gameState: makeState({ stack: withHold ? [boltEntry, kavuEntry] : [kavuEntry] }),
        });
        const { unmount } = render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
        let hold: TargetsIllegalHold | null = null;
        if (withHold) {
          act(() => { hold = holdTargetsIllegal(BOLT, 1); });
          commit(makeState({ stack: [kavuEntry] }));
        }
        const next = makeState({ stack: [kavuEntry, sorcEntry] });
        const cast = { type: "SpellCast", data: { card_id: 99, controller: 0, object_id: 99 } } as const;
        act(() => {
          useGameStore.setState({ lastCommittedSeq: 0 });
          const animation = useAnimationStore.getState();
          animation.clearQueue();
          animation.setAnimationNewState(next);
          animation.enqueueSteps([
            { effects: [{ event: cast, duration: 0, boardFlightPacing: 1 }], duration: 0 },
          ], 1);
        });
        const step = useAnimationStore.getState().activeStep!;
        const wait = stackSlideWaitMs(step)!;
        act(() => {
          useAnimationStore.getState().clearQueue();
          hold?.cancel();
        });
        unmount();
        resetTargetsIllegalCues();
        return wait;
      } finally {
        rectSpy.mockRestore();
      }
    };

    expect(measure(true)).toBe(340);
    expect(measure(false)).toBe(340);
  });

  it("hides the held card when its flight veil starts, also through the panel's exit", async () => {
    browser.passthrough = false;
    setGameStoreForTest({ gameState: makeState({ stack: [boltEntry] }) });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });

    let hold!: TargetsIllegalHold;
    act(() => {
      hold = holdTargetsIllegal(BOLT, 1)!;
      useAnimationStore.getState().veilFlight(BOLT, "Stack");
      useGameStore.setState({
        gameState: makeState({ stack: [], objects: [] }),
        waitingFor: buildGameState().waiting_for,
      });
    });

    const held = row(BOLT)!;
    expect(held).not.toBeNull();
    expect(held.style.visibility).not.toBe("hidden");
    expect(screen.getByText("All targets illegal")).toBeInTheDocument();

    await act(async () => { await vi.advanceTimersByTimeAsync(450); });
    const exiting = row(BOLT);
    expect(exiting).not.toBeNull();
    expect(exiting!.style.visibility).toBe("hidden");

    await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
    expect(row(BOLT)).toBeNull();
    hold.cancel();
  });

  it("reads a held card's face and revealed cards from its remembered state", () => {
    const initial = makeState({
      stack: [boltEntry],
      revealed: { [String(BOLT)]: ["Grizzly Bears"] },
    });
    setGameStoreForTest({ gameState: initial });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

    let hold!: TargetsIllegalHold;
    act(() => {
      hold = holdTargetsIllegal(BOLT, 1)!;
    });
    commit(makeState({ stack: [], objects: [] }));

    expect(row(BOLT)!.getAttribute("aria-label")).toContain("Lightning Bolt");
    expect(screen.getByTestId("stack-revealed-cards")).toHaveTextContent("Grizzly Bears");
    hold.cancel();
  });

  it("marks the live group entry when a non-representative member fails", () => {
    const grouped = (stack: StackEntryType[], representative: number, memberIds: number[], count: number) =>
      makeState({
        stack,
        groups: [{ representative, member_ids: memberIds, count }],
      });
    setGameStoreForTest({
      gameState: grouped([boltEntry, kavuEntry, sorcEntry], BOLT, [BOLT, KAVU, SORC], 3),
    });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

    let hold!: TargetsIllegalHold;
    act(() => {
      hold = holdTargetsIllegal(KAVU, 1)!;
    });
    commit(grouped([boltEntry, sorcEntry], BOLT, [BOLT, SORC], 2));

    expect(row(KAVU)).toBeNull();
    expect(row(SORC)).toBeNull();
    const live = row(BOLT)!;
    expect(live).toHaveAttribute("data-grouped-ids", "70 90");
    expect(cardWrapper(BOLT).style.filter).toBe("");
    expect(screen.getAllByText("All targets illegal")).toHaveLength(1);
    hold.cancel();
  });

  it("marks the new representative's live group entry when the representative fails", () => {
    const grouped = (stack: StackEntryType[], representative: number, memberIds: number[], count: number) =>
      makeState({
        stack,
        groups: [{ representative, member_ids: memberIds, count }],
      });
    setGameStoreForTest({
      gameState: grouped([boltEntry, kavuEntry, sorcEntry], BOLT, [BOLT, KAVU, SORC], 3),
    });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

    let hold!: TargetsIllegalHold;
    act(() => {
      hold = holdTargetsIllegal(BOLT, 1)!;
    });
    commit(grouped([kavuEntry, sorcEntry], KAVU, [KAVU, SORC], 2));

    expect(row(BOLT)).toBeNull();
    const live = row(KAVU)!;
    expect(live).toHaveAttribute("data-grouped-ids", "80 90");
    expect(parseFloat(live.style.top)).toBe(0);
    expect(cardWrapper(KAVU).style.filter).toBe("");
    expect(screen.getAllByText("All targets illegal")).toHaveLength(1);
    hold.cancel();
  });

  it("drops the held card at once on an undo or rewind", () => {
    setGameStoreForTest({ gameState: makeState({ stack: [boltEntry] }) });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

    let hold!: TargetsIllegalHold;
    act(() => {
      hold = holdTargetsIllegal(BOLT, 1)!;
    });
    commit(makeState({ stack: [] }));
    expect(row(BOLT)).not.toBeNull();

    act(() => {
      useGameStore.setState((state) => ({ rewindCount: state.rewindCount + 1 }));
    });
    expect(row(BOLT)).toBeNull();
    hold.cancel();
  });

  it("drops the held card at once on a new game session", () => {
    setGameStoreForTest({ gameState: makeState({ stack: [boltEntry] }) });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

    let hold!: TargetsIllegalHold;
    act(() => {
      hold = holdTargetsIllegal(BOLT, 1)!;
    });
    commit(makeState({ stack: [] }));
    expect(row(BOLT)).not.toBeNull();

    act(() => {
      useGameStore.setState((state) => ({ gameSessionGeneration: state.gameSessionGeneration + 1 }));
    });
    expect(row(BOLT)).toBeNull();
    hold.cancel();
  });

  it("drops a held card when the object is back on the live stack", () => {
    setGameStoreForTest({ gameState: makeState({ stack: [boltEntry] }) });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

    let hold!: TargetsIllegalHold;
    act(() => {
      hold = holdTargetsIllegal(BOLT, 1)!;
    });
    commit(makeState({ stack: [] }));
    expect(row(BOLT)).toHaveAttribute("inert");

    commit(makeState({ stack: [boltEntry] }));
    const live = row(BOLT)!;
    expect(live).not.toHaveAttribute("inert");
    expect(live.style.pointerEvents).toBe("");
    expect(cardWrapper(BOLT).style.filter).toBe("");
    expect(screen.queryByText("All targets illegal")).toBeNull();
    expect(panel().closest("[inert]")).toBeNull();
    expect(panel().firstElementChild).toHaveClass("pointer-events-auto");
    hold.cancel();
  });

  it("hides the held card while the panel is collapsed", () => {
    setGameStoreForTest({ gameState: makeState({ stack: [boltEntry, kavuEntry] }) });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

    let hold!: TargetsIllegalHold;
    act(() => {
      hold = holdTargetsIllegal(KAVU, 1)!;
    });
    commit(makeState({ stack: [boltEntry] }));
    expect(row(KAVU)).not.toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Collapse stack panel" }));
    expect(row(KAVU)).toBeNull();
    expect(screen.getByTestId("stack-collapsed-tab")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("stack-collapsed-tab"));
    expect(row(KAVU)).not.toBeNull();
    hold.cancel();
  });
});

describe("all-targets-illegal hold veil with the real stack and graveyard", () => {
  const HELD = 170;
  const containerRef = { current: null } as RefObject<HTMLDivElement | null>;
  const heldStackObject = buildGameObject({
    id: HELD, card_id: 170, name: "Lightning Bolt", zone: "Stack",
    owner: 0, controller: 0, display_visible_to_viewer: true,
  });
  const heldGraveyardObject = { ...heldStackObject, zone: "Graveyard" as const };
  const heldEntry = buildStackEntry({
    id: HELD,
    source_id: HELD,
    controller: 0,
    kind: { type: "Spell", data: { card_id: 170, ability: { targets: [{ Object: 150 }] } } },
  });
  const reportEvent: GameEvent = {
    type: "StackResolved",
    data: { object_id: HELD, outcome: "AllTargetsIllegal" },
  };
  const exitEvent: GameEvent = {
    type: "ZoneChanged",
    data: { object_id: HELD, from: "Stack", to: "Graveyard" },
  };
  const reportEffect: StepEffect = {
    event: reportEvent, duration: 0, displayOnly: true, targetsIllegalPacing: 1,
  };
  const exitEffect: StepEffect = {
    event: exitEvent, duration: 500, boardFlightPacing: 1,
  };

  function holdStates(): { pre: GameState; post: GameState } {
    return {
      pre: buildGameState({
        objects: buildObjectMap(heldStackObject),
        stack: [heldEntry],
        players: buildPlayers([{ id: 0, graveyard: [] }, 1]),
      }),
      post: buildGameState({
        objects: buildObjectMap(heldGraveyardObject),
        stack: [],
        players: buildPlayers([{ id: 0, graveyard: [HELD] }, 1]),
      }),
    };
  }

  function heldRow(): HTMLElement | null {
    return document.querySelector<HTMLElement>(`[data-stack-entry="${HELD}"]`);
  }

  function graveyardPile(): HTMLElement | null {
    return document.querySelector<HTMLElement>('[data-graveyard-pile="0"]');
  }

  function graveyardShowsCard(): boolean {
    const pile = graveyardPile();
    return pile !== null && Array.from(pile.querySelectorAll<HTMLImageElement>("img"))
      .some((img) => img.alt.includes("Lightning Bolt"));
  }

  function renderScene(): { view: RenderResult; post: GameState } {
    const { pre, post } = holdStates();
    usePreferencesStore.setState({
      vfxQuality: "minimal",
      cardAnimationStyle: "classic",
      animationSpeedMultiplier: 1,
      showOwnerPrintings: false,
    });
    setGameStoreForTest({ gameState: pre, lastCommittedSeq: 0 });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1000 });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
    const view = render(
      <>
        <StackDisplay effectiveMultiplayerBoardLayout="focused" />
        <GraveyardPile playerId={0} onClick={vi.fn()} />
        <AnimationOverlay containerRef={containerRef} />
      </>,
    );
    const entry = heldRow();
    if (entry === null) throw new Error("the live stack entry did not render");
    entry.getBoundingClientRect = () => new DOMRect(100, 100, 80, 120);
    act(() => {
      const animation = useAnimationStore.getState();
      animation.clearQueue();
      animation.setAnimationNewState(post);
      animation.enqueueSteps([{ effects: [reportEffect, exitEffect], duration: 500 }], 1);
    });
    return { view, post };
  }

  function commitPost(post: GameState): void {
    act(() => {
      useGameStore.setState({ gameState: post, waitingFor: post.waiting_for, lastCommittedSeq: 1 });
    });
  }

  function expectHeldOnly(): void {
    expect(heldRow()).not.toBeNull();
    expect(heldRow()!.style.visibility).not.toBe("hidden");
    expect(screen.getByText("All targets illegal")).toBeInTheDocument();
    expect(graveyardPile()).not.toBeNull();
    expect(graveyardShowsCard()).toBe(false);
    expect(flightVeilCovers(useAnimationStore.getState(), HELD, "Graveyard")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), HELD, "Stack")).toBe(false);
  }

  function expectReleasedTogether(): void {
    expect(heldRow()).toBeNull();
    expect(screen.queryByText("All targets illegal")).toBeNull();
    expect(graveyardShowsCard()).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), HELD, "Graveyard")).toBe(false);
    expect(useAnimationStore.getState().flightVeilScopes.has(HELD)).toBe(false);
  }

  it("hides the committed graveyard copy through 449 ms and shows it as the grey card leaves at 450 ms", async () => {
    const { view, post } = renderScene();
    commitPost(post);

    expectHeldOnly();
    await act(async () => { await vi.advanceTimersByTimeAsync(449); });
    expectHeldOnly();
    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
    expectReleasedTogether();
    view.unmount();
  });

  it("shows the graveyard copy as the grey card leaves on an early end", () => {
    const { view, post } = renderScene();
    commitPost(post);
    expectHeldOnly();

    act(() => { targetsIllegalHoldFor(HELD)?.cancel(); });
    expectReleasedTogether();
    view.unmount();
  });

  it("shows the graveyard copy as the grey card leaves when all holds end early", () => {
    const { view, post } = renderScene();
    commitPost(post);
    expectHeldOnly();

    act(() => { endTargetsIllegalHolds(); });
    expectReleasedTogether();
    view.unmount();
  });

  it("shows the graveyard copy as the grey card leaves on a clear", () => {
    const { view, post } = renderScene();
    commitPost(post);
    expectHeldOnly();

    act(() => { clearTargetsIllegalCues(); });
    expectReleasedTogether();
    view.unmount();
  });
});

import { act, cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore, type MobileHandGesture } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { GameCardPreview } from "../../card/GameCardPreview.tsx";
import { clearPromptOverlayState } from "../../../game/sessionCleanup.ts";
import type { GameAction } from "../../../adapter/types.ts";
import { MobileHeldHandCard } from "../MobileHeldHandCard.tsx";
import { PlayerHand } from "../PlayerHand.tsx";
import { UNPLAYABLE_ROSE_EDGE } from "../../../animation/unplayableCard.ts";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: "card-back.png", isLoading: false }),
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
}));

// The test DOM cannot drive framer-motion's pan session, so the hand card's own
// `onDragStart` handler is captured per object id and invoked directly. The
// handler under test is production code; only the gesture that calls it is stubbed.
const dragStarts = vi.hoisted(() => new Map<number, (event: Event, info: unknown) => void>());
// Reduced motion, and the zoom layer's own completion callback (the test DOM
// does not run framer-motion's animation clock, so the end of the zoom's fade
// is signalled by calling the callback production code passes to it).
const motionPrefs = vi.hoisted(() => ({ reduced: false }));
// What the card database knows about a card's parsed abilities; the Alt panel needs it.
const parseDetails = vi.hoisted(() => ({ current: null as null | [] }));
const previewFade = vi.hoisted(() => ({ complete: null as null | (() => void) }));
vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof import("framer-motion")>();
  const React = await import("react");
  const Div = React.forwardRef<HTMLDivElement, Record<string, unknown>>((props, ref) => {
    const id = props["data-object-id"];
    const onDragStart = props.onDragStart;
    if (props["data-card-preview"] !== undefined && typeof props.onAnimationComplete === "function") {
      previewFade.complete = props.onAnimationComplete as () => void;
    }
    if (props["data-hand-card"] !== undefined && typeof id === "number" && typeof onDragStart === "function") {
      dragStarts.set(id, onDragStart as (event: Event, info: unknown) => void);
    }
    return React.createElement(actual.motion.div as React.ElementType, { ...props, ref });
  });
  const motion = new Proxy(actual.motion, {
    get: (target, key, receiver) => (key === "div" ? Div : Reflect.get(target, key, receiver)),
  });
  return { ...actual, motion, useReducedMotion: () => motionPrefs.reduced };
});

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: () => parseDetails.current,
  useCardRulings: () => [],
}));

const HAND = [401, 402, 403];
const session = () => useGameStore.getState().gameSessionGeneration;

/** `seats` real players: seat 0 holds the hand, every other seat holds one card of its own. */
function setHand(seats: number) {
  const mine = HAND.map((id) => gameObjectFactory.withId(id).inHand().named(`Card ${id}`).build());
  const theirs = Array.from({ length: seats - 1 }, (_, i) =>
    gameObjectFactory.withId(500 + i).inHand().named(`Theirs ${i}`).build(),
  );
  const players = [
    { id: 0, hand: HAND },
    ...theirs.map((card, i) => ({ id: i + 1, hand: [card.id] })),
  ];
  useGameStore.setState({
    gameState: gameStateFactory
      .withPlayers(...players)
      .withObjects(...mine, ...theirs)
      .build(),
    spellCosts: {},
    legalActionsByObject: {},
  });
}

/** Priority for seat 0 with `actions` legal for hand card 402, as the double-click path reads them. */
function giveHandPriority(actions: GameAction[]) {
  const state = useGameStore.getState().gameState!;
  const withPriority = gameStateFactory
    .withPlayers(...state.players.map((p) => ({ id: p.id, hand: p.hand })))
    .withObjects(...Object.values(state.objects))
    .activePlayer(0)
    .inPhase("PreCombatMain")
    .priority(0)
    .build();
  useGameStore.setState({
    gameMode: "local",
    gameState: withPriority,
    waitingFor: withPriority.waiting_for,
    legalActions: actions,
    legalActionsByObject: { "402": actions },
  });
}

/** Swap one hand card's object for `card`. */
function patchCard(id: number, card: ReturnType<typeof gameObjectFactory.build>) {
  const state = useGameStore.getState().gameState!;
  useGameStore.setState({ gameState: { ...state, objects: { ...state.objects, [id]: card } } });
}

function outer(container: HTMLElement, id: number) {
  return container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${id}"]`)!;
}

/** The card face: the only part the zoom hides. */
function face(container: HTMLElement, id: number) {
  return outer(container, id).querySelector<HTMLElement>("[data-hand-card-face]")!;
}

/** Whether the zoom has taken the card's face. */
const faceHidden = (container: HTMLElement, id: number) => face(container, id).classList.contains("opacity-0");

const ringOf = (container: HTMLElement, id: number) =>
  outer(container, id).querySelector<HTMLElement>('[data-ability-choice-ring="true"]');

it("keeps a resting neighbour below the bar while the selected or reordered card crosses it", () => {
  setHand(4);
  giveHandPriority([{ type: "CastSpell", data: { object_id: 402, card_id: 1, targets: [] } }]);
  const { container } = render(<PlayerHand slimBar />);
  const draggedLayer = outer(container, 402).closest<HTMLElement>("[data-hand-peek]")!;
  const neighbourLayer = outer(container, 403).closest<HTMLElement>("[data-hand-peek]")!;
  expect(draggedLayer).toHaveAttribute("data-hand-peek", "resting");

  fireEvent.click(outer(container, 402));
  expect(draggedLayer).toHaveAttribute("data-hand-peek", "active");
  expect(neighbourLayer).toHaveAttribute("data-hand-peek", "resting");

  fireEvent.mouseLeave(container.querySelector("[data-player-hand]")!);
  expect(draggedLayer).toHaveAttribute("data-hand-peek", "resting");
  const zero = { x: 0, y: 0 };
  act(() => dragStarts.get(402)!(new MouseEvent("pointerdown"), { point: zero, delta: zero, offset: zero, velocity: zero }));

  expect(draggedLayer).toHaveAttribute("data-hand-peek", "active");
  expect(neighbourLayer).toHaveAttribute("data-hand-peek", "resting");
  expect(Number(draggedLayer.style.zIndex)).toBeGreaterThan(Number(neighbourLayer.style.zIndex));
});

/** The pieces jsdom lacks: the hovered hand card reports `:hover` and a rect. */
function hoverCard(container: HTMLElement, id: number) {
  const source = outer(container, id);
  vi.spyOn(source, "matches").mockImplementation((selector) => selector === ":hover");
  vi.spyOn(source, "getBoundingClientRect").mockReturnValue({
    bottom: 700, height: 140, left: 400, right: 500, top: 560, width: 100, x: 400, y: 560,
    toJSON: () => ({}),
  });
  Object.defineProperty(source, "offsetWidth", { configurable: true, value: 100 });
  fireEvent.mouseEnter(source);
}


afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  motionPrefs.reduced = false;
  previewFade.complete = null;
  parseDetails.current = null;
  useUiStore.setState({
    handZoomSourceId: null,
    handZoomOwner: null,
    handZoomGeneration: null,
    altHeld: false,
    mobileHandGesture: null,
    inspectedObjectId: null,
    previewSource: null,
    isDragging: false,
  });
  useGameStore.setState({
    gameMode: null,
    gameState: null,
    waitingFor: null,
    spellCosts: {},
    legalActions: [],
    legalActionsByObject: {},
  });
  useUiStore.setState({ pendingAbilityChoice: null });
});

it("keeps the battlefield anchored while a hand preview lifts and returns", async () => {
  setHand(2);
  const demand = vi.fn();
  const { container } = render(<PlayerHand slimBar onDemand={demand} />);
  const source = container.querySelector<HTMLElement>('[data-hand-card][data-object-id="402"]')!;
  const surface = source.closest<HTMLElement>("[data-hand-peek]")!;
  const layer = Number(surface.style.zIndex);
  const resting = demand.mock.lastCall?.[0].reach;
  const peek = demand.mock.lastCall?.[0].peekHeight;
  expect(resting).toBeLessThan(0);
  fireEvent.pointerOver(source, { pointerType: "mouse", buttons: 0 });
  await waitFor(() => expect(Number(surface.style.zIndex)).toBeGreaterThan(layer));
  expect(demand.mock.lastCall?.[0].reach).toBe(resting);
  expect(demand.mock.lastCall?.[0].peekHeight).toBe(peek);
  act(() => useUiStore.getState().dismissPreview());
  expect(demand.mock.lastCall?.[0].reach).toBe(resting);
  expect(demand.mock.lastCall?.[0].peekHeight).toBe(peek);
  fireEvent.pointerOut(source, { pointerType: "mouse" });
  await waitFor(() => expect(Number(surface.style.zIndex)).toBe(layer));
  expect(demand.mock.lastCall?.[0].reach).toBe(resting);
  expect(demand.mock.lastCall?.[0].peekHeight).toBe(peek);
});

// The hand fan stays visible around a hand zoom, but the one card the zoom grew
// out of must not draw a second copy behind it.
describe.each([2, 3, 4, 6])("PlayerHand zoom source, %i seats", (seats) => {
  it("hides only the zoomed card's face and keeps its neighbours", () => {
    setHand(seats);
    expect(useGameStore.getState().gameState?.players).toHaveLength(seats);
    const { container } = render(<PlayerHand />);
    for (const id of HAND) expect(face(container, id)).not.toHaveClass("opacity-0");

    act(() => useUiStore.setState({ handZoomSourceId: 402, handZoomGeneration: session() }));

    expect(face(container, 402)).toHaveClass("opacity-0");
    expect(face(container, 401)).not.toHaveClass("opacity-0");
    expect(face(container, 403)).not.toHaveClass("opacity-0");

    // The outer element stays in layout and hit-testable: the zoom measures it
    // and its hover keeps the zoom alive. One assertion per "gone" class, since
    // `.not.toHaveClass(a, b)` passes when any one of them is missing.
    const kept = outer(container, 402);
    for (const gone of ["hidden", "invisible", "w-0", "opacity-0", "pointer-events-none"]) {
      expect(kept).not.toHaveClass(gone);
    }
    // No stylesheet is loaded here, so computed style cannot show "gone"; the
    // class and inline-style checks above are the real ones. That the zoom still
    // measures this element is proved by the integration tests below, where the
    // zoom (which needs the source's rect and :hover) stays up while it is hidden.
    expect(kept.style.display).toBe("");
    expect(kept.style.visibility).toBe("");
    expect(kept.style.pointerEvents).toBe("");
    expect(kept.getAttribute("data-hand-held-source")).toBeNull();

    act(() => useUiStore.setState({ handZoomSourceId: 403, handZoomGeneration: session() }));
    expect(face(container, 402)).not.toHaveClass("opacity-0");
    expect(face(container, 403)).toHaveClass("opacity-0");

    act(() => useUiStore.setState({ handZoomSourceId: null }));
    for (const id of HAND) expect(face(container, id)).not.toHaveClass("opacity-0");
  });

  it("puts no rose edge around a zoomed card whose face the zoom has hidden", () => {
    setHand(seats);
    const { container } = render(<PlayerHand />);
    const rose = (id: number) => outer(container, id).querySelector(`[class~="${UNPLAYABLE_ROSE_EDGE}"]`);

    // Control: an unplayable card clicked with no zoom shows the cue.
    fireEvent.click(outer(container, 403));
    expect(rose(403)).not.toBeNull();

    // Same click on the card the zoom owns: its face is hidden, so a rose edge
    // would be an empty frame. The zoom stays up as the cue.
    act(() => useUiStore.setState({ handZoomSourceId: 402, handZoomGeneration: session() }));
    expect(face(container, 402)).toHaveClass("opacity-0");
    fireEvent.click(outer(container, 402));
    expect(rose(402)).toBeNull();
  });
});

/** Motion's drag start, as the gesture hook receives it from the pan session. */
function startDrag(id: number) {
  const zero = { x: 0, y: 0 };
  dragStarts.get(id)!(new MouseEvent("pointerdown"), { point: zero, delta: zero, offset: zero, velocity: zero });
}
/** The drag ended: its hold on the board goes with it. */
function endDragHolds() {
  useUiStore.setState({
    isDragging: false,
    cardGestureHoldOwners: new Set(),
    draggingGestureOwners: new Set(),
    cardCarrySettleOwners: new Set(),
    cardReturnPreviewOwners: new Set(),
  });
}

describe("PlayerHand zoom source with the real preview", () => {
  it("stays hidden through the zoom's exit and is released after it", async () => {
    setHand(3);
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );

    hoverCard(container, 402);
    await waitFor(() => expect(face(container, 402)).toHaveClass("opacity-0"));
    expect(face(container, 401)).not.toHaveClass("opacity-0");
    expect(face(container, 403)).not.toHaveClass("opacity-0");

    // Future-regression guard, not a red proof of a hunk in this diff (the old
    // code also held the id through the exit). Dismiss synchronously
    // (inspectObject(null) is deferred 50 ms): the zoom starts its exit, still
    // owns the id, and the card stays hidden until it ends.
    act(() => useUiStore.getState().dismissPreview());
    expect(container.querySelector("[data-card-preview]")).not.toBeNull();
    expect(useUiStore.getState().handZoomSourceId).toBe(402);
    expect(face(container, 402)).toHaveClass("opacity-0");

    await waitFor(() => expect(container.querySelector("[data-card-preview]")).toBeNull());
    expect(useUiStore.getState().handZoomSourceId).toBeNull();
    expect(face(container, 402)).not.toHaveClass("opacity-0");
  });

  it("shows, hides and restores the card's real mana pips with its face", async () => {
    setHand(2);
    patchCard(402, gameObjectFactory.withId(402).inHand().named("Serra Angel").withCost(["White", "White"], 3).build());
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    // The backdrop plus one badge each for the cost's three symbols.
    const pips = () => outer(container, 402).querySelector<HTMLElement>("[data-mana-cost-backdrop]")?.parentElement;
    // The symbols the fan draws, read from each badge's glyph label ("3", "W", "W").
    const symbols = () => Array.from(pips()?.children ?? [])
      .filter((badge) => !badge.hasAttribute("data-mana-cost-backdrop"))
      .map((badge) => badge.querySelector("img")?.getAttribute("alt") ?? badge.textContent);
    const reduced = () => Array.from(pips()?.children ?? []).some((badge) => badge.className.includes("ring-green-400"));
    // Serra Angel's printed cost, with no reduction styling.
    expect(symbols()).toEqual(["3", "W", "W"]);
    expect(reduced()).toBe(false);
    // The engine's live cost for the card has the same number of symbols as its printed
    // cost ({1}{W}{W} against {3}{W}{W}), so only the symbols themselves tell them apart.
    act(() => useGameStore.setState({ spellCosts: { "402": { type: "Cost", generic: 1, shards: ["White", "White"] } } }));
    const expectPips = (hidden: boolean) => {
      expect(symbols()).toEqual(["1", "W", "W"]);
      expect(reduced()).toBe(true);
      expect(pips()!.closest(".opacity-0") !== null).toBe(hidden);
    };
    expectPips(false);

    hoverCard(container, 402);
    await waitFor(() => expect(face(container, 402)).toHaveClass("opacity-0"));
    expectPips(true);
    // The selection ring layer and the edge highlights are not inside the face.
    const inner = face(container, 402).parentElement!;
    expect(inner.className).toContain("rounded-lg");
    expect(inner.className).not.toContain("opacity-0");

    act(() => useUiStore.getState().dismissPreview());
    await waitFor(() => expect(container.querySelector("[data-card-preview]")).toBeNull());
    expectPips(false);
  });

  it("gives the face and pips back while Alt shows the parsed abilities, and takes them again", async () => {
    parseDetails.current = [];
    setHand(2);
    patchCard(402, gameObjectFactory.withId(402).inHand().named("Serra Angel").withCost(["White", "White"], 3).build());
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    const pips = () => outer(container, 402).querySelector<HTMLElement>("[data-mana-cost-backdrop]")!;
    hoverCard(container, 402);
    await waitFor(() => expect(face(container, 402)).toHaveClass("opacity-0"));

    act(() => useUiStore.setState({ altHeld: true }));
    expect(faceHidden(container, 402)).toBe(false);
    expect(pips().closest(".opacity-0")).toBeNull();

    act(() => useUiStore.setState({ altHeld: false }));
    expect(faceHidden(container, 402)).toBe(true);
    expect(pips().closest(".opacity-0")).not.toBeNull();
  });

  it("keeps the unsupported-mechanics warning on the card and shows it on the zoom", async () => {
    setHand(2);
    // Devoid / "Exile target nonland permanent. ... you may spend colorless mana as though it
    // were mana of any color to cast that spell." The card database marks that last clause.
    patchCard(402, gameObjectFactory.withId(402).inHand().named("Abstruse Appropriation")
      .withCost(["White", "Black"], 2)
      .build({ unimplemented_mechanics: ["Effect: unrepresentable_mana_spend_concession"] }));
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    const badge = () => outer(container, 402).querySelector<HTMLElement>('[data-testid="unimplemented-mechanics-badge"]');
    expect(badge()).not.toBeNull();

    hoverCard(container, 402);
    await waitFor(() => expect(face(container, 402)).toHaveClass("opacity-0"));
    expect(badge()).not.toBeNull();
    expect(badge()!.closest(".opacity-0, [aria-hidden]")).toBeNull();
    // Only the paint is handed over: the face stays readable to assistive technology.
    expect(face(container, 402).closest("[aria-hidden]")).toBeNull();
    const zoom = container.querySelector("[data-card-preview]")!;
    expect(zoom.querySelector('[data-testid="unimplemented-mechanics-badge"]')).not.toBeNull();
  });

  it.each(["Card 402", "Counterspell"])("does not carry the zoom's claim into a replacement game that reuses the id for %s", async (name) => {
    setHand(2);
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    hoverCard(container, 402);
    await waitFor(() => expect(face(container, 402)).toHaveClass("opacity-0"));

    // An in-place import: a new session whose hand reuses the same ids, zoom still open.
    const replacement = structuredClone(useGameStore.getState().gameState!);
    replacement.objects[402].name = name;
    act(() => useGameStore.setState({ gameSessionGeneration: session() + 1, gameState: replacement }));
    expect(faceHidden(container, 402)).toBe(false);

    // The inspection ends with its game, so looking again in the new one,
    // without moving away first, takes the card as usual.
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    await waitFor(() => expect(container.querySelector("[data-card-preview]")).toBeNull());
    hoverCard(container, 402);
    await waitFor(() => expect(face(container, 402)).toHaveClass("opacity-0"));
  });

  it("keeps a closing zoom on the card it was opened for when the game is replaced under it", async () => {
    setHand(2);
    patchCard(402, gameObjectFactory.withId(402).inHand().named("Serra Angel").withCost(["White", "White"], 3).build());
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    const zoomedName = () => container.querySelector("[data-card-preview] img")?.getAttribute("alt");
    const zoomedPips = () =>
      container.querySelector("[data-card-preview] [data-mana-cost-backdrop]")?.parentElement?.children.length;
    hoverCard(container, 402);
    await waitFor(() => expect(zoomedName()).toBe("Serra Angel"));
    const pipsBefore = zoomedPips();
    expect(pipsBefore).toBeGreaterThan(0);

    // The same id now belongs to another card, with another cost. Whatever is still on
    // screen while the zoom closes must be the card it was opened for, never the new one.
    const replacement = structuredClone(useGameStore.getState().gameState!);
    replacement.objects[402] = gameObjectFactory.withId(402).inHand().named("Counterspell").withCost(["Blue"], 0).build();
    act(() => useGameStore.setState({ gameSessionGeneration: session() + 1, gameState: replacement }));
    expect(zoomedName()).toBe("Serra Angel");
    expect(zoomedPips()).toBe(pipsBefore);

    await waitFor(() => expect(container.querySelector("[data-card-preview]")).toBeNull());
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("keeps a closing zoom's live cost when a replacement game publishes another cost for the same id", async () => {
    setHand(2);
    patchCard(402, gameObjectFactory.withId(402).inHand().named("Serra Angel").withCost(["White", "White"], 3).build());
    // The engine's live cost for the card in hand, apart from its printed cost.
    useGameStore.setState({ spellCosts: { "402": { type: "Cost", generic: 1, shards: ["White", "White"] } } });
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    const zoomedPips = () =>
      container.querySelector("[data-card-preview] [data-mana-cost-backdrop]")?.parentElement?.innerHTML;
    hoverCard(container, 402);
    await waitFor(() => expect(zoomedPips()).toBeTruthy());
    const pipsBefore = zoomedPips();
    expect(container.querySelector("[data-card-preview] [data-mana-cost-backdrop]")?.parentElement?.children).toHaveLength(4); // the backdrop and three pips: {1}{W}{W}

    const replacement = structuredClone(useGameStore.getState().gameState!);
    replacement.objects[402] = gameObjectFactory.withId(402).inHand().named("Counterspell").withCost(["Blue"], 0).build();
    act(() =>
      useGameStore.setState({
        gameSessionGeneration: session() + 1,
        gameState: replacement,
        spellCosts: { "402": { type: "Cost", generic: 0, shards: ["Blue", "Blue"] } },
      }),
    );
    expect(zoomedPips()).toBe(pipsBefore);
  });

  it("keeps a closing zoom's live cost when the game is replaced while Alt shows the parsed abilities", async () => {
    parseDetails.current = [];
    setHand(2);
    patchCard(402, gameObjectFactory.withId(402).inHand().named("Serra Angel").withCost(["White", "White"], 3).build());
    // A live cost apart from the printed {3}{W}{W}, so falling back to the printed cost on exit fails too.
    useGameStore.setState({ spellCosts: { "402": { type: "Cost", generic: 1, shards: ["White", "White"] } } });
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    const zoomedPips = () =>
      container.querySelector("[data-card-preview] [data-mana-cost-backdrop]")?.parentElement?.innerHTML;
    hoverCard(container, 402);
    await waitFor(() => expect(zoomedPips()).toBeTruthy());
    const pipsBefore = zoomedPips();
    expect(container.querySelector("[data-card-preview] [data-mana-cost-backdrop]")?.parentElement?.children).toHaveLength(4); // the backdrop and three pips: {1}{W}{W}
    // Alt replaces the image, so no cost is on screen while the game is replaced.
    act(() => useUiStore.setState({ altHeld: true }));
    expect(zoomedPips()).toBeUndefined();

    const replacement = structuredClone(useGameStore.getState().gameState!);
    replacement.objects[402] = gameObjectFactory.withId(402).inHand().named("Counterspell").withCost(["Blue"], 0).build();
    act(() =>
      useGameStore.setState({
        gameSessionGeneration: session() + 1,
        gameState: replacement,
        spellCosts: { "402": { type: "Cost", generic: 0, shards: ["Blue", "Blue"] } },
      }),
    );
    // Closing: Alt is cleared, the image is back, and it shows the card's own last cost.
    expect(zoomedPips()).toBe(pipsBefore);
  });

  it("a replaced game cancels a hover that is still waiting out its delay", () => {
    vi.useFakeTimers();
    const matchMedia = window.matchMedia;
    window.matchMedia = ((query: string) => ({ matches: true, media: query })) as unknown as typeof window.matchMedia;
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 300 });
    try {
      setHand(2);
      render(<GameCardPreview />);
      // Two replacements with nothing open, then a hover queued before the second one.
      act(() => useGameStore.setState({ gameSessionGeneration: session() + 1 }));
      act(() => useUiStore.getState().inspectObject(402, undefined, "hover", "cursor", "playerHand"));
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
      act(() => useGameStore.setState({ gameSessionGeneration: session() + 1 }));
      act(() => vi.advanceTimersByTime(300));
      expect(useUiStore.getState().inspectedObjectId).toBeNull();

      // Looking again in the new game is a fresh inspection.
      act(() => useUiStore.getState().inspectObject(402, undefined, "hover", "cursor", "playerHand"));
      act(() => vi.advanceTimersByTime(300));
      expect(useUiStore.getState().inspectedObjectId).toBe(402);
    } finally {
      window.matchMedia = matchMedia;
      usePreferencesStore.setState({ cardPreviewHoverDelayMs: 0 });
      vi.useRealTimers();
    }
  });

  it("leaves a live touch gesture alone when the game is replaced", () => {
    setHand(2);
    function HeldCard() {
      const gesture = useUiStore((state) => state.mobileHandGesture);
      const object = useGameStore((state) => state.gameState?.objects[402] ?? null);
      return <MobileHeldHandCard gesture={gesture} object={object} />;
    }
    render(
      <>
        <HeldCard />
        <GameCardPreview />
      </>,
    );
    // A drag held in the cast range: letting go now would play the card.
    const gesture: MobileHandGesture = {
      objectId: 402, phase: "drag", playable: true, castReady: true, offsetX: 0, offsetY: -200,
      sourceOrigin: { bottom: 700, centerX: 450, height: 140, rotation: 0, top: 560, width: 100 },
    };
    act(() => useUiStore.setState({ inspectedObjectId: 402, previewSource: "playerHand", mobileHandGesture: gesture }));
    const lifted = () => document.querySelector('[data-mobile-held-card-state="cast-ready"]');
    expect(lifted()).not.toBeNull();

    act(() => useGameStore.setState({ gameSessionGeneration: session() + 1 }));

    expect(lifted()).not.toBeNull();
    expect(useUiStore.getState().mobileHandGesture).toBe(gesture);
  });

  it("double-clicking the hovered card with several actions closes the zoom so the chooser ring shows", async () => {
    setHand(2);
    const actions: GameAction[] = [
      { type: "CastSpell", data: { object_id: 402, card_id: 1, targets: [] } },
      { type: "CastSpell", data: { object_id: 402, card_id: 2, targets: [] } },
    ];
    giveHandPriority(actions);
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    hoverCard(container, 402);
    await waitFor(() => expect(face(container, 402)).toHaveClass("opacity-0"));

    // The real gesture: no store action is called from the test.
    fireEvent.doubleClick(outer(container, 402));

    expect(useUiStore.getState().pendingAbilityChoice?.objectId).toBe(402);
    // Synchronous: playCard's own inspectObject(null) is deferred 50 ms and is
    // suppressed while the pointer rests on the card, so only the explicit
    // dismissPreview() can have cleared the inspection by now.
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    await waitFor(() => expect(container.querySelector("[data-card-preview]")).toBeNull());
    expect(face(container, 402)).not.toHaveClass("opacity-0");
    const ring = ringOf(container, 402);
    expect(ring).not.toBeNull();
    expect(ring!.closest(".opacity-0")).toBeNull();
    act(() => useUiStore.getState().setPendingAbilityChoice(null));
  });

  it("does not keep the hand card hidden when another source inspects the same object", async () => {
    setHand(2);
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    hoverCard(container, 402);
    await waitFor(() => expect(face(container, 402)).toHaveClass("opacity-0"));

    // A log link (no hand source) asks for the same object's preview, sticky.
    act(() => useUiStore.getState().inspectObjectSticky(402, 0, "cursor"));

    await waitFor(() => expect(useUiStore.getState().handZoomSourceId).toBeNull());
    expect(face(container, 402)).not.toHaveClass("opacity-0");
  });

  it("releases the card the moment a drag of it starts, while the zoom is still exiting", async () => {
    setHand(2);
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    hoverCard(container, 402);
    await waitFor(() => expect(face(container, 402)).toHaveClass("opacity-0"));

    // The zoom is up and owns the id; the hand card's drag start fires.
    expect(useUiStore.getState().handZoomSourceId).toBe(402);
    act(() => startDrag(402));

    expect(useUiStore.getState().isDragging).toBe(true);
    // The zoom is still on screen (exiting), the id is already released.
    expect(container.querySelector("[data-card-preview]")).not.toBeNull();
    expect(useUiStore.getState().handZoomSourceId).toBeNull();
    expect(face(container, 402)).not.toHaveClass("opacity-0");
  });

  it("a game boundary dismisses a live zoom and the owner then releases the card", async () => {
    setHand(2);
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    hoverCard(container, 402);
    await waitFor(() => expect(face(container, 402)).toHaveClass("opacity-0"));
    useUiStore.setState({ previewSticky: true });

    act(() => clearPromptOverlayState());

    // The boundary did not write the id: the zoom is exiting and still owns it.
    expect(container.querySelector("[data-card-preview]")).not.toBeNull();
    expect(useUiStore.getState().handZoomSourceId).toBe(402);
    await waitFor(() => expect(container.querySelector("[data-card-preview]")).toBeNull());
    expect(useUiStore.getState().handZoomSourceId).toBeNull();
    expect(face(container, 402)).not.toHaveClass("opacity-0");
  });

  it("re-claims the card when the same zoom is brought back after a drag-start release", async () => {
    setHand(2);
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    hoverCard(container, 402);
    await waitFor(() => expect(face(container, 402)).toHaveClass("opacity-0"));
    const firstOwner = useUiStore.getState().handZoomOwner;
    expect(firstOwner).not.toBeNull();

    act(() => {
      startDrag(402);
      useUiStore.getState().dismissPreview();
    });
    expect(useUiStore.getState().handZoomSourceId).toBeNull();

    // Drag ends and the pointer is on the same card again before the old zoom
    // has finished leaving: the zoom comes back and must claim the card anew.
    act(() => {
      endDragHolds();
      useUiStore.setState({ inspectedObjectId: 402, previewSource: "playerHand" });
    });
    await waitFor(() => expect(useUiStore.getState().handZoomSourceId).toBe(402));
    expect(face(container, 402)).toHaveClass("opacity-0");
  });
});

describe("PlayerHand zoom source under reduced motion", () => {
  it("hides the card only once the zoom has faded in, and shows it again as the zoom starts to fade out", async () => {
    motionPrefs.reduced = true;
    setHand(2);
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    hoverCard(container, 402);
    await waitFor(() => expect(container.querySelector("[data-card-preview]")).not.toBeNull());

    // The zoom is still fading in from nothing: the card must stay readable.
    expect(face(container, 402)).not.toHaveClass("opacity-0");
    expect(useUiStore.getState().handZoomSourceId).toBeNull();

    act(() => previewFade.complete!());
    expect(face(container, 402)).toHaveClass("opacity-0");
    expect(useUiStore.getState().handZoomSourceId).toBe(402);

    // The zoom begins to fade out: the card comes back under it, not after it.
    act(() => useUiStore.getState().dismissPreview());
    expect(container.querySelector("[data-card-preview]")).not.toBeNull();
    expect(face(container, 402)).not.toHaveClass("opacity-0");
  });
});

describe("PlayerHand zoom source under reduced motion, interrupted exit", () => {
  it("waits for a fresh fade-in when the same zoom is brought back mid-exit", async () => {
    motionPrefs.reduced = true;
    setHand(2);
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    hoverCard(container, 402);
    await waitFor(() => expect(container.querySelector("[data-card-preview]")).not.toBeNull());
    act(() => previewFade.complete!());
    expect(face(container, 402)).toHaveClass("opacity-0");

    // Leave: the exit starts and the card comes back.
    act(() => useUiStore.getState().dismissPreview());
    expect(container.querySelector("[data-card-preview]")).not.toBeNull();
    expect(face(container, 402)).not.toHaveClass("opacity-0");

    // Re-enter the same card before the exit ends: same key, same zoom layer, now
    // part-transparent again. The earlier fade-in must not count.
    hoverCard(container, 402);
    await waitFor(() => expect(useUiStore.getState().inspectedObjectId).toBe(402));
    expect(container.querySelectorAll("[data-card-preview]")).toHaveLength(1);
    expect(face(container, 402)).not.toHaveClass("opacity-0");

    act(() => previewFade.complete!());
    expect(face(container, 402)).toHaveClass("opacity-0");

    act(() => useUiStore.getState().dismissPreview());
    expect(face(container, 402)).not.toHaveClass("opacity-0");
    await waitFor(() => expect(container.querySelector("[data-card-preview]")).toBeNull());
    expect(face(container, 402)).not.toHaveClass("opacity-0");
  });
});

describe("hand zoom claim tokens", () => {
  it("an old owner's release never clears a newer owner's claim (ABA)", () => {
    const ui = useUiStore.getState();
    ui.claimHandZoomSource(7, 1, 0);
    ui.setHandZoomSourceId(null); // drag-start release
    ui.claimHandZoomSource(7, 2, 0); // same card, new zoom
    ui.releaseHandZoomSource(1); // the old zoom finally unmounts
    expect(useUiStore.getState().handZoomSourceId).toBe(7);
    expect(useUiStore.getState().handZoomOwner).toBe(2);
    useUiStore.getState().releaseHandZoomSource(2);
    expect(useUiStore.getState().handZoomSourceId).toBeNull();
  });
});

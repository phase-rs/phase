import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { CLASSIC_DRAW_FLIGHT_MS } from "../../../animation/cardFlightTiming.ts";
import { drawFlightDurationMs, resetDrawApproachEstimate } from "../../../animation/drawApproach.ts";
import type { ActiveHandDraw } from "../../../animation/presenters/types.ts";
import { commitPresentationTail, discardPresentationTail, presentationCancelEpoch, trackFlight } from "../../../animation/presentationTail.ts";
import { GAME_Z } from "../../../constants/ui.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { SLIM_HAND_RAISE_PX } from "../../hand/handFanPresentation.ts";
import { HandDrawAnimation } from "../HandDrawAnimation.tsx";

vi.mock("../../card/CardBackFallback.tsx", () => ({ CardBackFallback: () => <span>Card back</span> }));
vi.mock("../ResolvedAnimationImage.tsx", () => ({
  ResolvedAnimationImage: ({ snapshot }: { snapshot: { cardName: string } }) => <span>{snapshot.cardName}</span>,
}));

afterEach(() => vi.restoreAllMocks());
beforeEach(() => resetDrawApproachEstimate());

function drawFixture(overrides: Partial<ActiveHandDraw> = {}): ActiveHandDraw {
  const { engineCommitEpoch, lastCommittedSeq } = useGameStore.getState();
  return {
    id: 1, objectId: 32, ownerId: 4, snapshotSeq: lastCommittedSeq + 1, projectionEpoch: engineCommitEpoch,
    from: { x: 600, y: 100, w: 40, h: 56, angleDeg: 0 },
    layer: "board",
    to: { x: 400, y: 100, w: 60, h: 84, angleDeg: 180 },
    snapshot: null, startsFaceUp: false, pace: 1, delayMs: 0, cancelEpoch: presentationCancelEpoch(),
    release: vi.fn(), complete: vi.fn(),
    ...overrides,
  };
}

function drawFrames() {
  let pending: FrameRequestCallback | undefined;
  let clock = 0;
  const request = vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
    pending = callback;
    return 1;
  });
  vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => { pending = undefined; });
  vi.spyOn(performance, "now").mockImplementation(() => clock);
  return {
    request,
    advance: (now: number) => {
      clock = now;
      return act(() => { pending?.(now); });
    },
  };
}

it("lands on the committed hand slot and releases its tail", () => {
  const previousSeq = useGameStore.getState().lastCommittedSeq;
  const seq = previousSeq + 1;
  const cancel = vi.fn();
  const finish = trackFlight(seq, cancel);
  const { advance } = drawFrames();
  const complete = vi.fn(finish);
  const draw = drawFixture({ snapshotSeq: seq, complete });
  const { unmount, container } = render(<>
    <div data-draw-hand="4" data-player-hand>
      <div data-draw-hand-card="32" />
    </div>
    <HandDrawAnimation draw={draw} />
  </>);
  try {
    const card = container.querySelector<HTMLElement>("[data-draw-hand-card]")!;
    Object.defineProperty(card, "offsetWidth", { value: 60 });
    Object.defineProperty(card, "offsetHeight", { value: 84 });
    card.getBoundingClientRect = () => new DOMRect(460, 60, 60, 84);
    const flight = screen.getByText("Card back").closest("[data-hand-draw-flight]");
    advance(500);
    expect(draw.release).not.toHaveBeenCalled();
    expect(flight).toHaveStyle({ visibility: "visible" });

    useGameStore.setState({ lastCommittedSeq: seq });
    commitPresentationTail(seq);
    advance(520);
    advance(680);
    expect(flight).toHaveStyle({ transform: "translate(460px, 60px) rotate(0deg)" });
    // The first fan sample is never at rest; the next frame confirms it.
    expect(draw.release).not.toHaveBeenCalled();
    advance(700);
    expect(draw.release).toHaveBeenCalledTimes(1);
    expect(complete).not.toHaveBeenCalled();
    advance(720);
    expect(complete).toHaveBeenCalledTimes(1);
    expect(cancel).not.toHaveBeenCalled();
  } finally {
    unmount();
    discardPresentationTail(seq);
    useGameStore.setState({ lastCommittedSeq: previousSeq });
  }
});

it("replaces a captured face with a back when a newer projection hides it", () => {
  const { advance } = drawFrames();
  const { engineCommitEpoch, gameState } = useGameStore.getState();
  const draw = drawFixture({
    snapshot: { objectId: 32, cardName: "Disclosed card", isToken: false, faceIndex: 0 },
  });
  const { unmount } = render(<HandDrawAnimation draw={draw} />);
  try {
    advance(360);
    const flight = screen.getByText("Disclosed card").closest("[data-hand-draw-flight]");
    const hidden = gameObjectFactory.inHand().build({ id: 32, owner: 4, display_visible_to_viewer: false });
    act(() => useGameStore.setState({
      gameState: buildGameState({ objects: { 32: hidden } }),
      engineCommitEpoch: engineCommitEpoch + 1,
    }));
    expect(screen.queryByText("Disclosed card")).not.toBeInTheDocument();
    expect(screen.getByText("Card back").closest("[data-hand-draw-flight]")).toBe(flight);
    expect(flight).toHaveStyle({ visibility: "visible" });
  } finally {
    unmount();
    act(() => useGameStore.setState({ gameState, engineCommitEpoch }));
  }
});

it.each(["review", "board"] as const)("a %s landing releases its card even while the art is still pending", (layer) => {
  const seq = 993;
  const previousSeq = useGameStore.getState().lastCommittedSeq;
  useGameStore.setState({ lastCommittedSeq: seq });
  const { advance } = drawFrames();
  const draw = drawFixture({ snapshotSeq: seq, layer });
  const { unmount, container } = render(<>
    <div data-mulligan-panel="open"><div data-draw-review-hand="4" data-draw-hand="4">
      <div data-draw-hand-card="32"><span data-card-image-pending="" /></div>
    </div></div>
    <HandDrawAnimation draw={draw} />
  </>);
  try {
    const card = container.querySelector<HTMLElement>("[data-draw-hand-card]")!;
    Object.defineProperties(card, { offsetWidth: { value: 60 }, offsetHeight: { value: 84 } });
    card.getBoundingClientRect = () => new DOMRect(460, 60, 60, 84);
    advance(500);
    advance(700);
    expect(draw.release).not.toHaveBeenCalled();
    advance(716);
    expect(draw.release).toHaveBeenCalledTimes(1);
  } finally {
    unmount();
    useGameStore.setState({ lastCommittedSeq: previousSeq });
  }
});

it("paints a main hand draw in the viewport stacking context, offset from the flight shell's own corner", () => {
  const { advance } = drawFrames();
  const rect = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(new DOMRect(320, 12, 0, 0));
  const { unmount, container } = render(<>
    <div data-flex-zone="player-row"><div data-player-hand data-draw-hand="4" /></div>
    <HandDrawAnimation draw={drawFixture({ layer: "board", from: null, to: { x: 400, y: 100, w: 60, h: 84, angleDeg: 0 } })} />
  </>);
  try {
    advance(500);
    const flight = screen.getByText("Card back").closest<HTMLElement>("[data-hand-draw-flight]")!;
    expect(container.querySelector("[data-hand-draw-flight]")).toBeNull();
    expect(Number(flight.style.zIndex)).toBe(GAME_Z.handDrag);
    expect(flight).toHaveStyle({ transform: "translate(50px, 46px) rotate(0deg)" });
  } finally {
    unmount();
    rect.mockRestore();
  }
});

it("keeps the other flights moving when one cannot be painted", () => {
  const seq = 994;
  const previousSeq = useGameStore.getState().lastCommittedSeq;
  useGameStore.setState({ lastCommittedSeq: seq });
  const { advance, request } = drawFrames();
  const { unmount, container } = render(<>
    <div data-draw-hand="4"><div data-draw-hand-card="99" /></div>
    <HandDrawAnimation draw={drawFixture({ id: 1, objectId: 99, snapshotSeq: seq })} />
    <HandDrawAnimation draw={drawFixture({ id: 2, snapshotSeq: seq + 1 })} />
  </>);
  try {
    const card = container.querySelector<HTMLElement>("[data-draw-hand-card]")!;
    Object.defineProperty(card, "offsetWidth", { value: 60 });
    card.getBoundingClientRect = () => { throw new Error("unmeasurable"); };
    const frames = request.mock.calls.length;
    // Its travel is over, so this frame measures the committed card.
    expect(() => advance(500)).toThrow("unmeasurable");
    expect(request.mock.calls.length).toBe(frames + 1);
    advance(520);
    const flights = [...document.querySelectorAll<HTMLElement>("[data-hand-draw-flight]")];
    expect(flights.map(({ style }) => style.visibility)).toContain("visible");
  } finally {
    unmount();
    useGameStore.setState({ lastCommittedSeq: previousSeq });
  }
});

it("paints simultaneous Classic flights with one frame callback", () => {
  const { advance, request } = drawFrames();
  const { unmount } = render(<>
    <HandDrawAnimation draw={drawFixture()} />
    <HandDrawAnimation draw={drawFixture({ id: 2, objectId: 33 })} />
  </>);
  try {
    expect(request).toHaveBeenCalledOnce();
    advance(150);
    for (const back of screen.getAllByText("Card back")) {
      expect(back.closest("[data-hand-draw-flight]")).toHaveStyle({ visibility: "visible" });
    }
    expect(request).toHaveBeenCalledTimes(2);
  } finally {
    unmount();
  }
});

function plateBoxes() {
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    return this.hasAttribute("data-player-hud") ? new DOMRect(100, 20, 200, 60) : new DOMRect(0, 0, 0, 0);
  });
}

it("passes a flight into an opponent's row under their life plate and turns it as their resting cards are", () => {
  const { advance } = drawFrames();
  plateBoxes();
  const { unmount } = render(<>
    <div data-player-hud="4" />
    <HandDrawAnimation draw={drawFixture({ ownerId: 4, opponentRow: true })} />
  </>);
  try {
    advance(500);
    const shell = screen.getByText("Card back").closest("[data-hand-draw-flight]")!;
    // The plate's box is cut out of the layer the card paints in.
    const layer = shell.parentElement!;
    expect(layer.style.clipPath).toContain("100px 20px");
    expect(layer.style.clipPath).toContain("300px 80px");
    // The art sits the way up the resting card shows it (`OpponentHand`), so a sleeve that is not
    // symmetric does not flip as the card lands.
    expect((shell.firstElementChild as HTMLElement).style.transform).toBe("rotate(180deg)");
  } finally {
    unmount();
  }
});

// A split-board seat shows only a strip of its fan, so a card landing there is cut at the strip's
// edge: the pixels it paints just before the resting card takes over are the ones that card shows.
it("cuts a flight into a split seat's strip at the strip's edge as it lands", () => {
  const { advance } = drawFrames();
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    return this.hasAttribute("data-opponent-hand-clip") ? new DOMRect(0, 500, 400, 40) : new DOMRect(0, 0, 0, 0);
  });
  const { unmount } = render(<>
    <div data-opponent-hand-clip="4" />
    <HandDrawAnimation draw={drawFixture({ ownerId: 4, opponentRow: true })} />
  </>);
  try {
    advance(5000);
    const shell = screen.getByText("Card back").closest("[data-hand-draw-flight]")!;
    const strip = shell.parentElement!.parentElement!;
    expect(strip.style.clipPath).toBe(
      `inset(500px ${window.innerWidth - 400}px ${window.innerHeight - 540}px 0px)`,
    );
  } finally {
    unmount();
  }
});

it("does not cut a flight where the seat has no strip", () => {
  const { advance } = drawFrames();
  const { unmount } = render(<HandDrawAnimation draw={drawFixture({ ownerId: 4, opponentRow: true })} />);
  try {
    advance(5000);
    const shell = screen.getByText("Card back").closest("[data-hand-draw-flight]")!;
    expect(shell.parentElement!.parentElement!.style.clipPath).toBe("");
  } finally {
    unmount();
  }
});

// A seat that is not the viewer's can still be the one whose hand is at the bottom: a spectator's
// seat 0, or the player whose turn you control (Mindslaver). Its row is the player's own, so no clip, no turn.
it("leaves a flight into the bottom hand alone, whichever seat the viewer is", () => {
  const { advance } = drawFrames();
  plateBoxes();
  const { unmount } = render(<>
    <div data-player-hud="4" />
    <HandDrawAnimation draw={drawFixture({ ownerId: 4 })} />
  </>);
  try {
    advance(500);
    const shell = screen.getByText("Card back").closest("[data-hand-draw-flight]")!;
    expect(shell.parentElement!.style.clipPath).toBe("");
    expect((shell.firstElementChild as HTMLElement).style.transform).toBe("");
  } finally {
    unmount();
  }
});

it("holds a Classic landing until the hand fan stops moving, then releases on the next sample", () => {
  const seq = 995;
  const previousSeq = useGameStore.getState().lastCommittedSeq;
  useGameStore.setState({ lastCommittedSeq: seq });
  const { advance } = drawFrames();
  const draw = drawFixture({ snapshotSeq: seq });
  const { unmount, container } = render(<>
    <div data-draw-hand="4">
      <div data-draw-hand-card="32" />
      <div data-draw-hand-card="33" />
    </div>
    <HandDrawAnimation draw={draw} />
  </>);
  try {
    const [own, neighbour] = [...container.querySelectorAll<HTMLElement>("[data-draw-hand-card]")];
    for (const el of [own, neighbour]) {
      Object.defineProperties(el, {
        offsetWidth: { configurable: true, value: 60 },
        offsetHeight: { configurable: true, value: 84 },
      });
    }
    own.getBoundingClientRect = () => new DOMRect(200, 60, 60, 84);
    let neighbourLeft = 260;
    const setNeighbour = () => {
      neighbour.getBoundingClientRect = () => new DOMRect(neighbourLeft, 60, 60, 84);
    };
    setNeighbour();

    // Launch at 0, leg ends at 450, landing settle completes at 590.
    advance(450);
    advance(594);
    expect(draw.release).not.toHaveBeenCalled();
    for (let now = 610; now <= 810; now += 16) {
      neighbourLeft += 6;
      setNeighbour();
      advance(now);
      expect(draw.release).not.toHaveBeenCalled();
    }
    // The neighbours stop: the next sample confirms the fan is at rest.
    advance(826);
    expect(draw.release).toHaveBeenCalledTimes(1);
  } finally {
    unmount();
    useGameStore.setState({ lastCommittedSeq: previousSeq });
  }
});

it("keeps moving before commit instead of parking at the slot", () => {
  const previousSeq = useGameStore.getState().lastCommittedSeq;
  const { advance } = drawFrames();
  const draw = drawFixture();
  const { unmount } = render(<HandDrawAnimation draw={draw} />);
  try {
    const flight = screen.getByText("Card back").closest<HTMLElement>("[data-hand-draw-flight]")!;
    let previous: string | null = null;
    let run = 0;
    for (let now = 0; now <= 1000; now += 16) {
      advance(now);
      if (now < 464) continue;
      if (flight.style.transform === previous) run += 1;
      else {
        previous = flight.style.transform;
        run = 1;
      }
      expect(run).toBeLessThan(3);
    }
    expect(draw.release).not.toHaveBeenCalled();
  } finally {
    unmount();
    useGameStore.setState({ lastCommittedSeq: previousSeq });
  }
});

it("releases a Classic landing at the fan-settle cap while the neighbours keep moving", () => {
  const seq = 996;
  const previousSeq = useGameStore.getState().lastCommittedSeq;
  useGameStore.setState({ lastCommittedSeq: seq });
  const { advance } = drawFrames();
  const draw = drawFixture({ snapshotSeq: seq });
  const { unmount, container } = render(<>
    <div data-draw-hand="4">
      <div data-draw-hand-card="32" />
      <div data-draw-hand-card="33" />
    </div>
    <HandDrawAnimation draw={draw} />
  </>);
  try {
    const [own, neighbour] = [...container.querySelectorAll<HTMLElement>("[data-draw-hand-card]")];
    for (const el of [own, neighbour]) {
      Object.defineProperties(el, {
        offsetWidth: { configurable: true, value: 60 },
        offsetHeight: { configurable: true, value: 84 },
      });
    }
    own.getBoundingClientRect = () => new DOMRect(200, 60, 60, 84);
    let neighbourLeft = 260;
    const moveNeighbour = () => {
      neighbourLeft += 6;
      neighbour.getBoundingClientRect = () => new DOMRect(neighbourLeft, 60, 60, 84);
    };
    moveNeighbour();

    // Landing starts at 450; the cap is 450 + 140 + 300 = 890.
    advance(450);
    for (let now = 466; now <= 882; now += 16) {
      moveNeighbour();
      advance(now);
    }
    expect(draw.release).not.toHaveBeenCalled();
    moveNeighbour();
    advance(898);
    expect(draw.release).toHaveBeenCalledTimes(1);
  } finally {
    unmount();
    useGameStore.setState({ lastCommittedSeq: previousSeq });
  }
});

it("learns the release lag from a draw and lengthens the next flight past the nominal end", () => {
  const previousSeq = useGameStore.getState().lastCommittedSeq;
  const seq = previousSeq + 1;
  const { advance } = drawFrames();
  let firstReleases = 0;
  const first = drawFixture({ snapshotSeq: seq, release: () => { firstReleases += 1; } });
  const firstRender = render(<HandDrawAnimation draw={first} />);
  let base = 0;
  try {
    for (let now = 0; now <= 896; now += 16) advance(now);
    expect(firstReleases).toBe(0);
    useGameStore.setState({ lastCommittedSeq: seq });
    for (let now = 912; now <= 2000 && firstReleases === 0; now += 16) {
      advance(now);
      if (firstReleases > 0) base = now;
    }
    expect(firstReleases).toBe(1);
    // The ~960 ms (unpaced) release is recorded and lengthens the next flight.
    expect(drawFlightDurationMs(CLASSIC_DRAW_FLIGHT_MS)).toBeGreaterThan(CLASSIC_DRAW_FLIGHT_MS);
  } finally {
    firstRender.unmount();
  }

  const second = drawFixture();
  const secondRender = render(<HandDrawAnimation draw={second} />);
  try {
    const flight = screen.getByText("Card back").closest<HTMLElement>("[data-hand-draw-flight]")!;
    const position = () => {
      const match = /translate\((-?[\d.]+)px, (-?[\d.]+)px\)/.exec(flight.style.transform);
      return { x: Number(match?.[1]), y: Number(match?.[2]) };
    };
    const learned = drawFlightDurationMs(CLASSIC_DRAW_FLIGHT_MS);
    const nominalEnd = 0.8 * CLASSIC_DRAW_FLIGHT_MS;
    const target = 0.8 * learned;
    expect(target).toBeGreaterThan(nominalEnd);
    let previous: { x: number; y: number } | null = null;
    let motionAtTarget = 0;
    for (let elapsed = 0; ; elapsed += 16) {
      advance(base + elapsed);
      const current = position();
      if (previous) {
        const motion = Math.hypot(current.x - previous.x, current.y - previous.y);
        if (elapsed >= target) {
          motionAtTarget = motion;
          break;
        }
      }
      previous = current;
    }
    // The learned duration keeps the card visibly moving past the nominal 450 ms
    // end, at 0.8 of the learned duration (still approaching before commit).
    expect(motionAtTarget).toBeGreaterThan(0.5);
    expect(second.release).not.toHaveBeenCalled();
  } finally {
    secondRender.unmount();
    useGameStore.setState({ lastCommittedSeq: previousSeq });
  }
});

it("cancels only the rejected snapshot's projections", () => {
  const first = vi.fn();
  const second = vi.fn();
  const retireFirst = trackFlight(100, first);
  const retireSecond = trackFlight(101, second);
  try {
    discardPresentationTail(100);
    retireFirst();
    expect(first).toHaveBeenCalledTimes(1);
    expect(second).not.toHaveBeenCalled();
    discardPresentationTail(101);
    expect(second).toHaveBeenCalledTimes(1);
  } finally {
    retireSecond();
  }
});

it("aims an uncommitted Classic flight's first frame at a hand raised since it mounted", () => {
  const { advance } = drawFrames();
  const draw = drawFixture({ from: null });
  const { unmount, container } = render(<>
    <div data-player-hand data-draw-hand="4" />
    <HandDrawAnimation draw={draw} />
  </>);
  try {
    const hand = container.querySelector<HTMLElement>("[data-draw-hand]")!;
    Object.defineProperty(hand, "offsetWidth", { configurable: true, value: 1000 });
    const flight = screen.getByText("Card back").closest<HTMLElement>("[data-hand-draw-flight]")!;

    hand.setAttribute("data-hand-raised", "");
    advance(16);
    // The whole raise at once: following it over several frames starts with this one.
    const y = Number(/translate\(-?[\d.]+px, (-?[\d.]+)px\)/.exec(flight.style.transform)?.[1]);
    expect(y).toBeCloseTo(100 - 84 / 2 - SLIM_HAND_RAISE_PX, 5);
  } finally {
    unmount();
  }
});

it("bends an uncommitted Classic flight toward the hand raise and lower as they change", () => {
  const { advance } = drawFrames();
  const draw = drawFixture({ from: null });
  const { unmount, container } = render(<>
    <div data-player-hand data-draw-hand="4" />
    <HandDrawAnimation draw={draw} />
  </>);
  try {
    const hand = container.querySelector<HTMLElement>("[data-draw-hand]")!;
    Object.defineProperty(hand, "offsetWidth", { configurable: true, value: 1000 });
    const flight = screen.getByText("Card back").closest<HTMLElement>("[data-hand-draw-flight]")!;
    const translateY = () => {
      const match = /translate\((-?[\d.]+)px, (-?[\d.]+)px\)/.exec(flight.style.transform);
      return Number(match?.[2]);
    };

    // No arc without a departure pose: to.y minus half the card height, origin at (0, 0).
    advance(0);
    const base = translateY();
    expect(base).toBeCloseTo(100 - 84 / 2, 5);

    hand.setAttribute("data-hand-raised", "");
    let previous = base;
    let now = 0;
    for (let elapsed = 16; elapsed <= 320; elapsed += 16) {
      now = elapsed;
      advance(now);
      const y = translateY();
      // Several smooth frames upward toward the raise, never past it.
      expect(y).toBeLessThan(previous);
      expect(y).toBeGreaterThanOrEqual(base - SLIM_HAND_RAISE_PX);
      previous = y;
    }
    expect(Math.abs(previous - (base - SLIM_HAND_RAISE_PX))).toBeLessThanOrEqual(SLIM_HAND_RAISE_PX * 0.05);

    hand.removeAttribute("data-hand-raised");
    for (let elapsed = 16; elapsed <= 320; elapsed += 16) {
      now += 16;
      advance(now);
      const y = translateY();
      expect(y).toBeGreaterThan(previous);
      expect(y).toBeLessThanOrEqual(base);
      previous = y;
    }
    expect(Math.abs(previous - base)).toBeLessThanOrEqual(SLIM_HAND_RAISE_PX * 0.05);
    expect(draw.release).not.toHaveBeenCalled();
  } finally {
    unmount();
  }
});

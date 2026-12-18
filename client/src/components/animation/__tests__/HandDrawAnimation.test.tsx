import { act, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { anonymousDrawKey } from "../../../animation/cardDrawFlights.ts";
import type { ActiveHandDraw } from "../../../animation/presenters/types.ts";
import { commitPresentationTail, discardPresentationTail, trackFlight } from "../../../animation/presentationTail.ts";
import { GAME_Z } from "../../../constants/ui.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { HandDrawAnimation } from "../HandDrawAnimation.tsx";

vi.mock("../../card/CardBackFallback.tsx", () => ({ CardBackFallback: () => <span>Card back</span> }));
vi.mock("../ResolvedAnimationImage.tsx", () => ({
  ResolvedAnimationImage: ({ snapshot }: { snapshot: { cardName: string } }) => <span>{snapshot.cardName}</span>,
}));

afterEach(() => vi.restoreAllMocks());

function drawFixture(overrides: Partial<ActiveHandDraw> = {}): ActiveHandDraw {
  const { engineCommitEpoch, lastCommittedSeq } = useGameStore.getState();
  return {
    id: 1, objectId: 32, ownerId: 4, snapshotSeq: lastCommittedSeq + 1, projectionEpoch: engineCommitEpoch,
    from: { x: 600, y: 100, w: 40, h: 56, angleDeg: 0 },
    layer: "board",
    to: { x: 400, y: 100, w: 60, h: 84, angleDeg: 180 },
    snapshot: null, startsFaceUp: false, pace: 1, delayMs: 0,
    release: vi.fn(), complete: vi.fn(),
    ...overrides,
  };
}

function drawFrames() {
  let pending: FrameRequestCallback | undefined;
  const request = vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
    pending = callback;
    return 1;
  });
  vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => { pending = undefined; });
  vi.spyOn(performance, "now").mockReturnValue(0);
  return { request, advance: (now: number) => act(() => { pending?.(now); }) };
}

it.each([false, true])("lands on the committed seat slot and releases its tail (anonymous=%s)", (anonymous) => {
  const previousSeq = useGameStore.getState().lastCommittedSeq;
  const seq = previousSeq + 1;
  const cancel = vi.fn();
  const finish = trackFlight(seq, cancel);
  const { advance } = drawFrames();
  const complete = vi.fn(finish);
  const draw = drawFixture({
    snapshotSeq: seq, complete,
    ...(anonymous && { objectId: anonymousDrawKey(4, 1), handIndex: 1 }),
  });
  const { unmount, container } = render(<>
    <div data-draw-hand="4" data-opponent-hand="4">
      <div data-draw-hand-card="32" data-opponent-hand-card="32" data-draw-hand-slot="1" />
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
    expect(flight).toHaveStyle({ transform: "translate(370px, 58px) rotate(-180deg)" });

    useGameStore.setState({ lastCommittedSeq: seq });
    commitPresentationTail(seq);
    advance(520);
    advance(680);
    expect(flight).toHaveStyle({ transform: "translate(460px, 60px) rotate(180deg)" });
    expect(draw.release).toHaveBeenCalledTimes(1);
    expect(complete).not.toHaveBeenCalled();
    advance(700);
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

it.each([
  { layer: "review" as const, releases: 1 },
  { layer: "board" as const, releases: 0 },
])("a $layer landing whose card art is still loading releases $releases time(s)", ({ layer, releases }) => {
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
    expect(draw.release).toHaveBeenCalledTimes(releases);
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
    <HandDrawAnimation draw={drawFixture({ layer: "board" })} />
  </>);
  try {
    advance(500);
    const flight = screen.getByText("Card back").closest<HTMLElement>("[data-hand-draw-flight]")!;
    expect(container.querySelector("[data-hand-draw-flight]")).toBeNull();
    expect(Number(flight.style.zIndex)).toBe(GAME_Z.handDrag);
    expect(flight).toHaveStyle({ transform: "translate(50px, 46px) rotate(-180deg)" });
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

it("keeps the same painted flight when switching from a focused to a split seat host", () => {
  const { advance } = drawFrames();
  const draw = drawFixture({ layer: "opponent" });
  const view = (split: boolean) => <>
    {split
      ? <div key="split"><div data-opponent-draw-host="4" /><div data-opponent-hand="4" /></div>
      : <div key="focus" data-flex-zone="opp-row"><div data-opponent-hand="4" /></div>}
    <HandDrawAnimation draw={draw} />
  </>;
  const { rerender, unmount, container } = render(view(false));
  try {
    advance(150);
    const flight = container.querySelector("[data-hand-draw-flight]");
    expect(flight).toHaveStyle({ visibility: "visible" });
    rerender(view(true));
    advance(250);
    expect(document.body.querySelector("[data-hand-draw-flight]")).toBe(flight);
    expect(container.querySelector("[data-opponent-draw-host] [data-hand-draw-flight]")).toBeNull();
    expect(flight).toHaveStyle({ visibility: "visible" });
  } finally {
    unmount();
  }
});

it("parks a split-seat draw inside the fan's peek clip without moving its viewport pose", () => {
  const { advance } = drawFrames();
  const draw = drawFixture({ layer: "opponent" });
  const { unmount, container } = render(<>
    <section>
      <div data-opponent-draw-host="4" />
      <div data-opponent-draw-landing="4"><div data-opponent-hand="4" /></div>
    </section>
    <HandDrawAnimation draw={draw} />
  </>);
  try {
    advance(150);
    const flight = container.querySelector("[data-opponent-draw-host] [data-hand-draw-flight]");
    expect(flight).toBeVisible();
    advance(500);
    expect(container.querySelector("[data-opponent-draw-landing] [data-hand-draw-flight]")).toBe(flight);
    expect(flight).toHaveStyle({ transform: "translate(370px, 58px) rotate(-180deg)" });
  } finally {
    unmount();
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

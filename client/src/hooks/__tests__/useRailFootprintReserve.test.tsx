import { cleanup, render } from "@testing-library/react";
import { useLayoutEffect, useRef, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useAnimationStore } from "../../stores/animationStore.ts";
import { addRailSolver, railSolversIn } from "../railSolvers.ts";
import { useRailFootprintReserve } from "../useRailFootprintReserve.ts";

const rect = (left: number, top: number, width: number, height: number) =>
  ({ left, top, width, height, right: left + width, bottom: top + height, x: left, y: top, toJSON: () => ({}) }) as DOMRect;

/** Where the board stands: a test moves it and then lets the hook look again. */
let board: {
  area: DOMRect; row: DOMRect; line: DOMRect; card: DOMRect; second: DOMRect; rail: DOMRect[]; lower?: DOMRect;
  /** The row's box while it has room, and its card as sized beside the rail. */
  roomed?: DOMRect; small?: DOMRect;
};
let frames: FrameRequestCallback[] = [];
let resized: () => void = () => undefined;
/** Every size the row's own sizer was told to take: true is beside the rail. */
let sized: boolean[] = [];

interface SeatProps {
  /** Sizing the row another way draws its cards anew, as the fitted creature row does. */
  redraws?: boolean;
  permanents: string;
  settings?: string;
  /** The object ids the row draws. */
  cards?: string;
  opened?: number;
  rail?: boolean;
  lower?: boolean;
  held?: boolean;
  transform?: string;
  /** The row draws a pile whose wrapper steps. */
  pile?: boolean;
  /** A card is being chosen on the board. */
  choosing?: boolean;
  /** The objects the first card's pile stands for. */
  covers?: string;
}

function Seat({ permanents, settings = "medium", cards = "1,2", opened, rail = true, lower = false, held = false, transform, redraws = false, pile = false, choosing = false, covers }: SeatProps) {
  const area = useRef<HTMLDivElement>(null);
  const line = useRef<HTMLDivElement>(null);
  const [beside, setBeside] = useState(false);
  useLayoutEffect(() => addRailSolver(line.current!, (besideRail) => () => {
    sized.push(besideRail);
    line.current!.dataset.beside = besideRail ? "yes" : "no";
    if (redraws) setBeside(besideRail);
  }, { redraws }), [redraws]);
  useRailFootprintReserve(area, true, 0, permanents, settings);
  const [first, second] = cards.split(",");
  return (
    <>
      <div ref={area} data-part="area" data-seat-held={held ? "" : undefined} data-rail-wait={choosing ? "" : undefined}>
        <div data-rail-yield="" data-part="row">
          <div ref={line} data-battlefield-row="" data-part="line" data-expanded-groups={opened}>
            <div key={String(beside)} data-permanent-card="" data-object-id={first} data-covered-ids={covers} data-part="card" data-tap-angle={transform ? 8 : undefined} style={{ transform }} />
            <div data-permanent-card="" data-object-id={second} data-part="second" />
            {pile && <div data-group-visual="" data-part="visual" />}
          </div>
        </div>
        {lower && (
          <div data-rail-yield="" data-part="lower">
            <div data-permanent-card="" data-part="lowercard" />
          </div>
        )}
      </div>
      {rail && (
        <div data-flex-zone="actionRail" data-part="rail">
          <button type="button" data-part="0">Resolve</button>
          <button type="button" data-part="1">End turn</button>
        </div>
      )}
    </>
  );
}

/** Lets the hook decide again, as it does when something it watches changes size. */
function look() {
  resized();
  for (const frame of frames.splice(0)) frame(0);
}

/** The looks the hook asked for itself, without anything having changed size. */
async function askedFor() {
  // Observers report in a microtask.
  await Promise.resolve();
  for (const frame of frames.splice(0)) frame(0);
}

const element = (part: string) => document.querySelector<HTMLElement>(`[data-part='${part}']`)!;
const padding = () => element("row").style.paddingRight;

/** The board stands still long enough for what was put off to be measured. */
function rest() {
  vi.advanceTimersByTime(450);
  for (const frame of frames.splice(0)) frame(0);
}

/** A row whose cards are clear of the rail at the size they take beside it, and under it at full size. */
function shrinking() {
  board = { ...board, small: rect(600, 450, 100, 90), roomed: rect(0, 300, 1000, 250) };
}

beforeEach(() => {
  // A row with its card under the rail's lower button; the upper one reaches further left, above the row.
  board = {
    area: rect(0, 0, 1000, 600), row: rect(0, 300, 1000, 250), line: rect(0, 300, 1000, 250), card: rect(850, 450, 120, 90), second: rect(100, 450, 100, 90),
    rail: [rect(500, 100, 500, 40), rect(800, 500, 200, 40)],
  };
  frames = [];
  sized = [];
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  vi.stubGlobal("ResizeObserver", class {
    constructor(callback: () => void) { resized = callback; }
    observe() {}
    disconnect() {}
  });
  vi.stubGlobal("DOMMatrixReadOnly", class {
    readonly e: number;
    readonly f: number;
    constructor(transform?: string) {
      const values = /^matrix\((.*)\)$/.exec(transform ?? "")?.[1]?.split(",").map(Number);
      this.e = values?.[4] ?? 0;
      this.f = values?.[5] ?? 0;
    }
  });
  vi.stubGlobal("requestAnimationFrame", (frame: FrameRequestCallback) => frames.push(frame));
  vi.stubGlobal("cancelAnimationFrame", () => undefined);
  vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
    if (this.dataset.part === "rail") return 200;
    // The row lays out at the width its box has: a narrower window narrows both.
    if (this.dataset.part === "row") return board.row.width;
    return 1000;
  });
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    const part = (this as HTMLElement).dataset.part;
    if (part === "area") return board.area;
    if (part === "row") return (this as HTMLElement).style.paddingRight ? board.roomed ?? board.row : board.row;
    if (part === "line") return board.line;
    if (part === "card") return this.closest("[data-beside='yes']") ? board.small ?? board.card : board.card;
    if (part === "lower") return board.lower!;
    if (part === "lowercard") return rect(850, 500, 120, 70);
    if (part === "second") return board.second;
    if (part === "rail") {
      const { e, f } = new DOMMatrixReadOnly((this as HTMLElement).style.transform || undefined);
      return rect(500 + e, 100 + f, 500, 440);
    }
    return board.rail[Number(part)] ?? rect(0, 0, 0, 0);
  });
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("useRailFootprintReserve", () => {
  it("keeps the room it made when only the layout that room made has changed", () => {
    // The narrower row is lower and shorter, and its card now stands clear of the rail.
    board = { ...board, roomed: rect(0, 420, 1000, 130), small: rect(600, 450, 100, 90) };
    render(<Seat permanents="1" />);
    look();
    expect(padding()).toBe("208px");
    look();
    look();
    expect(padding()).toBe("208px");
    // Sized once without the room and once beside the rail, then left alone.
    expect(sized).toEqual([false, true]);
  });

  it("judges cards at full size when something else in the seat changes", async () => {
    shrinking();
    const view = render(<Seat permanents="1" />);
    look();
    expect(padding()).toBe("208px");

    // A land is tapped or played: nothing this row holds or its box changes.
    view.rerender(<Seat permanents="1,2" />);
    await askedFor();
    expect(padding()).toBe("208px");
    expect(sized).toEqual([false, true]);
  });

  it("sizes the row without its room, once the board is still, to judge what it newly holds", () => {
    shrinking();
    const view = render(<Seat permanents="1" />);
    look();
    view.rerender(<Seat permanents="1" cards="1,3" />);
    look();
    // Nothing is sized in the change's own look.
    expect(sized).toEqual([false, true]);
    rest();
    expect(padding()).toBe("208px");
    expect(sized).toEqual([false, true, false, true]);
  });

  it("gives the room back, once the board is still, when what the row newly holds is clear at full size", () => {
    const view = render(<Seat permanents="1" />);
    look();
    expect(padding()).toBe("208px");

    board = { ...board, card: rect(600, 450, 100, 90) };
    view.rerender(<Seat permanents="1" cards="1,3" />);
    look();
    expect(padding()).toBe("208px");
    expect(sized).toEqual([false, true]);
    rest();
    expect(padding()).toBe("");
  });

  it.each([false, true])("fits a departure like a fresh board after the quiet moment (redraws: %s)", (redraws) => {
    shrinking();
    const view = render(<Seat permanents="1" redraws={redraws} />);
    look();
    board = { ...board, card: rect(600, 450, 110, 90) };
    view.rerender(<Seat permanents="1" cards="1," redraws={redraws} />);
    look();
    expect(padding()).toBe("208px");
    expect(element("card").getBoundingClientRect().width).toBe(100);
    expect(sized).toEqual([false, true]);

    rest();
    expect(sized).toEqual([false, true, false, false]);
    const settled = [padding(), element("card").getBoundingClientRect().width];
    expect(settled).toEqual(["", 110]);

    view.unmount();
    render(<Seat permanents="1" cards="1," redraws={redraws} />);
    look();
    expect([padding(), element("card").getBoundingClientRect().width]).toEqual(settled);
  });

  it.each(["contents", "height"])("waits again when the row's %s changes before the timer's look", (change) => {
    const view = render(<Seat permanents="1" />);
    look();
    board = { ...board, card: rect(600, 450, 100, 90) };
    view.rerender(<Seat permanents="1" cards="1,3" />);
    look();

    vi.advanceTimersByTime(449);
    if (change === "contents") view.rerender(<Seat permanents="1" cards="1,4" />);
    else board = { ...board, roomed: rect(0, 300, 1000, 260) };
    vi.advanceTimersByTime(1);
    look();
    expect(padding()).toBe("208px");
    expect(sized).toEqual([false, true]);

    rest();
    expect(padding()).toBe("");
    expect(sized).toEqual([false, true, false, false]);
  });

  it.each(["data-slamming", "data-card-swing-surface", "data-card-lunging"])(
    "keeps the swinging card mounted until %s ends, then looks without a resize",
    async (marker) => {
      render(<Seat permanents="1" redraws />);
      look();
      const card = element("card");
      const lifted = marker === "data-card-swing-surface";
      const surface = lifted ? document.createElement("div") : card;
      surface.setAttribute(marker, "");
      if (lifted) {
        element("line").setAttribute("data-card-swing-clip", "");
        document.body.append(surface);
      }
      try {
        board = { ...board, row: rect(0, 300, 1000, 200), card: rect(600, 400, 100, 90) };
        look();
        rest();
        // What the mount and the redraw left queued is asked for now, so that only the marker's end can wake the hook.
        await askedFor();
        rest();
        expect(padding()).toBe("208px");
        expect(sized).toEqual([false, true]);
        expect(element("card")).toBe(card);

        if (lifted) surface.remove();
        else surface.removeAttribute(marker);
        await askedFor();
        expect(padding()).toBe("");
        expect(sized).toEqual([false, true, false, false]);
        expect(element("card")).not.toBe(card);
      } finally {
        if (lifted) surface.remove();
      }
    },
  );

  it("does not remeasure an unpadded row just because a lunge starts or ends", async () => {
    board = { ...board, card: rect(600, 450, 100, 90) };
    render(<Seat permanents="1,2" />);
    await askedFor();
    expect(padding()).toBe("");
    const card = element("card");
    const other = element("second");
    const boxes = vi.mocked(Element.prototype.getBoundingClientRect);
    const otherReads = () => boxes.mock.contexts.filter((node) => node === other).length;
    boxes.mockClear();

    card.setAttribute("data-card-lunging", "");
    card.style.transform = "translateY(-40px) scale(1.1)";
    await askedFor();
    const onStart = otherReads();
    boxes.mockClear();

    card.removeAttribute("data-card-lunging");
    card.style.transform = "translateY(-8px)";
    await askedFor();
    expect({ onStart, onEnd: otherReads() }).toEqual({ onStart: 0, onEnd: 0 });
    expect(card.style.transform).toBe("translateY(-8px)");
    expect(padding()).toBe("");
  });

  it("moves the plate clear of a returning card even when the padded row kept its fit", async () => {
    shrinking();
    const resting = board.small!;
    const plate = document.createElement("div");
    plate.setAttribute("data-player-hud-anchor", "");
    const chip = document.createElement("span");
    plate.append(chip);
    plate.getBoundingClientRect = chip.getBoundingClientRect = () => {
      const shift = Number.parseFloat(plate.style.getPropertyValue("--rail-shift")) || 0;
      return rect(620 + shift, 460, 45, 20);
    };

    render(<Seat permanents="1,2" />);
    element("area").append(plate);
    look();
    look();
    await askedFor();
    expect(padding()).toBe("208px");
    expect(chip.getBoundingClientRect().left).toBeGreaterThanOrEqual(resting.right);

    const card = element("card");
    card.dispatchEvent(new Event("pointerdown", { bubbles: true }));
    card.setAttribute("data-card-lunging", "");
    board.small = rect(resting.left, 330, resting.width, resting.height);
    window.dispatchEvent(new Event("pointerup"));
    await askedFor();
    expect(chip.getBoundingClientRect().left).toBe(620);
    expect(padding()).toBe("208px");

    board.small = resting;
    card.removeAttribute("data-card-lunging");
    await askedFor();
    expect(chip.getBoundingClientRect().left).toBeGreaterThanOrEqual(resting.right);
    expect(sized).toEqual([false, true]);
  });

  it("pads at once for a card that reaches further mid-flight, and measures once the flight is over", async () => {
    board = { ...board, rail: [rect(800, 500, 200, 40), rect(600, 560, 400, 30)] };
    const view = render(<Seat permanents="1" />);
    look();
    const { veilFlight, unveilFlight } = useAnimationStore.getState();
    veilFlight(3, "Battlefield");
    try {
      board = { ...board, card: rect(850, 450, 120, 150) };
      view.rerender(<Seat permanents="1" cards="1,3" />);
      look();
      expect(padding()).toBe("408px");
      rest();
      expect(sized).toEqual([false, true, true]);

      unveilFlight(3, "Battlefield");
      await askedFor();
      rest();
      expect(padding()).toBe("408px");
      expect(sized).toEqual([false, true, true, false, true]);
    } finally {
      unveilFlight(3, "Battlefield");
    }
  });

  it("leaves a row in room that moves mid-swing, and measures it once the swing is over", async () => {
    render(<Seat permanents="1" redraws />);
    look();
    const card = element("card");
    card.setAttribute("data-slamming", "");
    await askedFor();
    board = { ...board, row: rect(0, 340, 1000, 250) };
    look();
    rest();
    expect(sized).toEqual([false, true]);
    expect(element("card")).toBe(card);

    card.removeAttribute("data-slamming");
    await askedFor();
    expect(sized).toEqual([false, true, false, true]);
    expect(padding()).toBe("208px");
  });

  it("gives a moved fitted row more room mid-swing without remounting its card", async () => {
    board = { ...board, rail: [rect(800, 500, 200, 40), rect(600, 560, 400, 30)] };
    const resting = board;
    render(<Seat permanents="1" redraws />);
    look();
    expect(padding()).toBe("208px");
    const card = element("card");
    card.setAttribute("data-slamming", "");
    await askedFor();

    board = { ...board, row: rect(0, 340, 1000, 250), card: rect(850, 490, 120, 90) };
    look();
    expect(padding()).toBe("408px");
    expect(sized).toEqual([false, true]);
    expect(element("card")).toBe(card);

    // The cached geometry is valid again, but the extra padding still needs a full fit.
    board = resting;
    look();
    expect(padding()).toBe("408px");
    card.removeAttribute("data-slamming");
    await askedFor();
    expect(sized).toEqual([false, true, false, true]);
    expect(padding()).toBe("208px");
  });

  it("fits a deferred row when a lifted swing is removed, without a resize", async () => {
    board = { ...board, rail: [rect(800, 500, 200, 40), rect(600, 560, 400, 30)] };
    const resting = board;
    render(<Seat permanents="1" redraws />);
    look();
    const layer = document.createElement("div");
    const surface = document.createElement("div");
    surface.setAttribute("data-card-swing-surface", "");
    layer.append(surface);
    document.body.append(layer);
    try {
      await askedFor();
      board = { ...board, row: rect(0, 340, 1000, 250), card: rect(850, 490, 120, 90) };
      look();
      expect(padding()).toBe("408px");
      expect(sized).toEqual([false, true]);

      board = resting;
      look();
      expect(padding()).toBe("408px");
      layer.remove();
      await askedFor();
      expect(sized).toEqual([false, true, false, true]);
    } finally {
      layer.remove();
    }
  });

  it("lets an overflowing middle row wrap as soon as it takes more room mid-swing", () => {
    board = { ...board, rail: [rect(800, 500, 200, 40), rect(600, 560, 400, 30)] };
    render(<Seat permanents="1" redraws />);
    const row = element("row");
    const middle = element("line");
    middle.dataset.debugLabel = "Middle Row";
    vi.spyOn(middle, "clientWidth", "get").mockImplementation(() => board.row.width - Number.parseFloat(padding()));
    vi.spyOn(middle, "scrollWidth", "get").mockReturnValue(700);
    look();
    expect(padding()).toBe("208px");
    expect(row.dataset.railCrowded).toBeUndefined();

    element("card").setAttribute("data-slamming", "");
    board = { ...board, row: rect(0, 340, 1000, 250), card: rect(850, 490, 120, 90) };
    look();
    expect(padding()).toBe("408px");
    expect(row.dataset.railCrowded).toBe("");
    expect(sized).toEqual([false, true]);
  });

  it("keeps a fit deferred by a swing pending until the board choice closes", async () => {
    board = { ...board, rail: [rect(800, 500, 200, 40), rect(600, 560, 400, 30)] };
    const view = render(<Seat permanents="1" redraws choosing />);
    look();
    const card = element("card");
    card.setAttribute("data-slamming", "");
    board = { ...board, row: rect(0, 340, 1000, 250), card: rect(850, 490, 120, 90) };
    look();
    await askedFor();
    expect(padding()).toBe("408px");
    expect(sized).toEqual([false, true]);

    card.removeAttribute("data-slamming");
    await askedFor();
    expect(sized).toEqual([false, true]);
    expect(element("card")).toBe(card);

    board = { ...board, rail: [board.rail[0], rect(500, 560, 500, 30)] };
    look();
    await askedFor();
    expect(padding()).toBe("508px");
    expect(sized).toEqual([false, true]);
    expect(element("card")).toBe(card);

    view.rerender(<Seat permanents="1" redraws />);
    await askedFor();
    expect(padding()).toBe("508px");
    expect(sized).toEqual([false, true, false, true]);
  });

  it("looks again when the last card flight ends, without a resize", async () => {
    const view = render(<Seat permanents="1" />);
    look();
    const { veilFlight, unveilFlight } = useAnimationStore.getState();
    veilFlight(3, "Battlefield");
    veilFlight(4, "Battlefield");
    try {
      board = { ...board, card: rect(600, 450, 100, 90) };
      view.rerender(<Seat permanents="1" cards="1,3" />);
      look();
      rest();
      expect(padding()).toBe("208px");
      expect(sized).toEqual([false, true]);

      unveilFlight(3, "Battlefield");
      await askedFor();
      expect(padding()).toBe("208px");
      unveilFlight(4, "Battlefield");
      await askedFor();
      expect(padding()).toBe("");
      expect(sized).toEqual([false, true, false, false]);
    } finally {
      unveilFlight(3, "Battlefield");
      unveilFlight(4, "Battlefield");
    }
  });

  it.each([
    ["a press", () => element("card").dispatchEvent(new Event("pointerdown", { bubbles: true })), () => window.dispatchEvent(new Event("pointerup"))],
    ["a press outside the seat", () => document.body.dispatchEvent(new Event("pointerdown", { bubbles: true })), () => window.dispatchEvent(new Event("pointerup"))],
    ["a press lost on blur", () => document.body.dispatchEvent(new Event("pointerdown", { bubbles: true })), () => window.dispatchEvent(new Event("blur"))],
    ["a press lost when the tab hides", () => document.body.dispatchEvent(new Event("pointerdown", { bubbles: true })), () => {
      const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
      document.dispatchEvent(new Event("visibilitychange"));
      visibility.mockRestore();
    }],
  ])("sizes late only when %s is over", async (_, begin, end) => {
    const view = render(<Seat permanents="1" />);
    look();
    board = { ...board, card: rect(600, 450, 100, 90) };
    view.rerender(<Seat permanents="1" cards="1,3" />);
    look();
    begin();
    rest();
    // What the changes left queued is asked for now, so that only the press's end can wake the hook.
    await askedFor();
    rest();
    expect(padding()).toBe("208px");
    expect(sized).toEqual([false, true]);
    end();
    await askedFor();
    rest();
    expect(padding()).toBe("");
  });

  it("sizes late only when nothing is being chosen", async () => {
    const view = render(<Seat permanents="1" />);
    look();
    board = { ...board, card: rect(600, 450, 100, 90) };
    view.rerender(<Seat permanents="1" cards="1,3" choosing />);
    look();
    rest();
    expect(padding()).toBe("208px");
    expect(sized).toEqual([false, true]);

    view.rerender(<Seat permanents="1" cards="1,3" />);
    await askedFor();
    rest();
    expect(padding()).toBe("");
  });

  it("fits a pile again after a member leaves and its next card takes over", () => {
    const view = render(<Seat permanents="1" cards="1,2" covers="1 3" />);
    look();
    board = { ...board, card: rect(600, 450, 100, 90) };
    view.rerender(<Seat permanents="1" cards="3,2" covers="3" />);
    look();
    expect(padding()).toBe("208px");
    expect(sized).toEqual([false, true]);
    rest();
    expect(padding()).toBe("");
    expect(sized).toEqual([false, true, false, false]);
  });

  it("does not touch a row again while nothing it depends on has changed", () => {
    const view = render(<Seat permanents="1" />);
    look();
    view.rerender(<Seat permanents="2" />);
    look();
    const observer = new MutationObserver(() => undefined);
    for (const part of ["row", "card"]) observer.observe(element(part), { attributes: true, attributeFilter: ["style"] });
    view.rerender(<Seat permanents="3" />);
    look();
    expect(observer.takeRecords()).toEqual([]);
    observer.disconnect();
    expect(padding()).toBe("208px");
  });

  it("sizes once, after the last of a quick series", () => {
    const view = render(<Seat permanents="1" />);
    look();
    for (const cards of ["1,3", "1,4", "1,5"]) {
      view.rerender(<Seat permanents="1" cards={cards} />);
      look();
      vi.advanceTimersByTime(300);
    }
    expect(sized).toEqual([false, true]);
    rest();
    expect(sized).toEqual([false, true, false, true]);
  });

  it("answers a moved rail from the full-size cards: the room follows the parts, goes and comes back", () => {
    shrinking();
    render(<Seat permanents="1" />);
    look();
    expect(padding()).toBe("208px");

    // The lower button drops below the card: nothing is under the rail any more.
    board = { ...board, rail: [board.rail[0], rect(800, 560, 200, 40)] };
    look();
    expect(padding()).toBe("");

    board = { ...board, rail: [board.rail[0], rect(700, 500, 300, 40)] };
    look();
    expect(padding()).toBe("308px");
    board = { ...board, rail: [board.rail[0], rect(800, 500, 200, 40)] };
    look();
    expect(padding()).toBe("208px");
  });

  it("does not size the row again when a card in it turns", () => {
    shrinking();
    const view = render(<Seat permanents="1" />);
    look();
    view.rerender(<Seat permanents="1" transform="rotate(8deg)" />);
    look();
    expect(padding()).toBe("208px");
    expect(sized).toEqual([false, true]);
  });

  it("sizes the row afresh before it believes a remembered card that would give room back", () => {
    shrinking();
    render(<Seat permanents="1" />);
    look();
    // The rail moves clear of the remembered card, but the card has since grown under it.
    board = { ...board, rail: [board.rail[0], rect(800, 560, 200, 40)], card: rect(850, 500, 120, 90) };
    look();
    expect(padding()).toBe("208px");
  });

  it("puts a row's scroll back after reading its box without its room", () => {
    shrinking();
    const view = render(<Seat permanents="1" />);
    look();
    const line = element("line");
    line.className = "overflow-y-auto";
    line.scrollTop = 40;
    const boxes = vi.mocked(Element.prototype.getBoundingClientRect);
    const base = boxes.getMockImplementation()!;
    /** The position at each measure of a card while the row had no room. */
    const measured: number[] = [];
    boxes.mockImplementation(function (this: Element) {
      const part = (this as HTMLElement).dataset.part;
      // Without its room the row is shorter, and the browser cuts the position.
      if (part === "row" && !(this as HTMLElement).style.paddingRight) line.scrollTop = 0;
      if (part === "card" && !element("row").style.paddingRight) measured.push(line.scrollTop);
      return base.call(this);
    });
    view.rerender(<Seat permanents="1" cards="1,3" />);
    look();
    rest();
    expect(line.scrollTop).toBe(40);
    // Measured where the player has scrolled to.
    expect(measured.at(-1)).toBe(40);
  });

  it("gives room at once to a row without any, when what it newly holds lies under the rail", () => {
    const clear = rect(600, 450, 100, 90);
    const under = board.card;
    board = { ...board, card: clear };
    const view = render(<Seat permanents="1" />);
    look();
    expect(padding()).toBe("");

    board = { ...board, card: under };
    view.rerender(<Seat permanents="1" cards="1,3" />);
    look();
    expect(padding()).toBe("208px");
  });

  it.each([false, true])("measures again a row padded while it was drawn taller, when its cards rise clear (redraws: %s)", (redraws) => {
    // The row stands taller for a frame, and only then does its card reach the rail's part.
    board = { ...board, rail: [rect(800, 545, 200, 40)], row: rect(0, 300, 1000, 267), card: rect(850, 470, 120, 90) };
    render(<Seat permanents="1" redraws={redraws} />);
    look();
    expect(padding()).toBe("208px");

    board = { ...board, row: rect(0, 300, 1000, 250), card: rect(850, 453, 120, 90) };
    look();
    expect(padding()).toBe("208px");
    rest();
    expect(padding()).toBe("");
  });

  it("fits arrivals in a fitted row after the quiet moment", () => {
    const view = render(<Seat permanents="1" redraws />);
    look();
    expect(padding()).toBe("208px");

    board = { ...board, card: rect(600, 450, 100, 90) };
    view.rerender(<Seat permanents="1" cards="1,3" redraws />);
    look();
    expect(padding()).toBe("208px");
    expect(sized).toEqual([false, true]);
    rest();
    expect(padding()).toBe("");
    expect(sized).toEqual([false, true, false, false]);
  });

  it("gives such a row more room when what it newly holds reaches a further part of the rail", () => {
    // The second part lies below the row, so it is not level with it until a card reaches down to it.
    board = { ...board, rail: [rect(800, 500, 200, 40), rect(600, 560, 400, 30)] };
    const view = render(<Seat permanents="1" redraws />);
    look();
    expect(padding()).toBe("208px");

    board = { ...board, card: rect(850, 450, 120, 150) };
    view.rerender(<Seat permanents="1" cards="1,3" redraws />);
    look();
    expect(padding()).toBe("408px");
    look();
    expect(padding()).toBe("408px");
    expect(sized).toEqual([false, true, false, true]);
    rest();
    expect(padding()).toBe("408px");
    expect(sized).toEqual([false, true, false, true]);
  });

  it("answers from what it remembers when the row is a few pixels taller or shorter", () => {
    render(<Seat permanents="1" />);
    look();
    expect(sized).toEqual([false, true]);

    // The row below drawn short for a frame, then settled again.
    for (const height of [267, 250]) {
      board = { ...board, row: rect(0, 300, 1000, height) };
      look();
    }
    expect(padding()).toBe("208px");
    expect(sized).toEqual([false, true]);

    board = { ...board, row: rect(0, 300, 1000, 300) };
    look();
    expect(sized).toEqual([false, true, false, true]);
  });

  it("keeps what it remembers when the row turns into one that draws its cards anew", () => {
    const view = render(<Seat permanents="1" />);
    look();
    expect(padding()).toBe("208px");

    view.rerender(<Seat permanents="1" cards="1,3" redraws />);
    look();
    expect(padding()).toBe("208px");
    expect(sized).toEqual([false, true]);
  });

  it("measures a stepping pile where its step ends, and puts it back", () => {
    const step = { currentTime: 60 as number | null, effect: { getComputedTiming: () => ({ endTime: 220 }) } };
    const seen: (number | null)[] = [];
    Object.defineProperty(HTMLElement.prototype, "getAnimations", {
      configurable: true,
      value(this: HTMLElement) { return this.dataset.part === "visual" ? [step] : []; },
    });
    const boxes = vi.mocked(Element.prototype.getBoundingClientRect);
    const base = boxes.getMockImplementation()!;
    boxes.mockImplementation(function (this: Element) {
      if ((this as HTMLElement).dataset.part === "card") seen.push(step.currentTime);
      return base.call(this);
    });
    render(<Seat permanents="1" pile />);
    look();
    expect(seen.length).toBeGreaterThan(0);
    expect(seen.every((at) => at === 220)).toBe(true);
    expect(step.currentTime).toBe(60);
    delete (HTMLElement.prototype as { getAnimations?: unknown }).getAnimations;
  });

  it("keeps the newer solver when the older one of the same element is removed", () => {
    const row = document.createElement("div");
    const older = () => () => undefined;
    const newer = () => () => undefined;
    const removeOlder = addRailSolver(row, older);
    addRailSolver(row, newer);
    removeOlder();
    expect(railSolversIn(row)).toEqual([newer]);
  });

  it("makes room when the player drags the rail left, then gives it back when the rail leaves", async () => {
    shrinking();
    render(<Seat permanents="1" />);
    look();
    expect(padding()).toBe("208px");

    const rail = element("rail");
    // The left card overlaps the dragged button, which the docked rail would ignore.
    board = { ...board, rail: [rect(-200, 100, 500, 40), rect(100, 500, 200, 40)], second: rect(150, 470, 100, 70) };
    rail.style.transform = "matrix(1, 0, 0, 1, -700, 0)";
    await askedFor();
    expect(element("row").style.paddingLeft).toBe("308px");
    expect(padding()).toBe("");

    board = { ...board, rail: [rect(-200, -360, 500, 40), rect(100, 40, 200, 40)] };
    rail.style.transform = "matrix(1, 0, 0, 1, -700, -460)";
    await askedFor();
    expect(element("row").style.paddingLeft).toBe("");
  });

  it("changes nothing while a press is on the board, and looks again when it lifts", async () => {
    const view = render(<Seat permanents="1" />);
    look();
    element("card").dispatchEvent(new Event("pointerdown", { bubbles: true }));
    board = { ...board, card: rect(600, 450, 100, 90) };
    view.rerender(<Seat permanents="1" cards="1,3" />);
    look();
    expect(padding()).toBe("208px");

    window.dispatchEvent(new Event("pointerup"));
    await askedFor();
    rest();
    expect(padding()).toBe("");
  });

  it("changes nothing while the seat is held still", () => {
    const view = render(<Seat permanents="1" />);
    look();
    board = { ...board, card: rect(600, 450, 100, 90) };
    view.rerender(<Seat permanents="1" cards="1,3" held />);
    look();
    expect(padding()).toBe("208px");

    view.rerender(<Seat permanents="1" cards="1,3" />);
    look();
    rest();
    expect(padding()).toBe("");
  });

  it("gives the room back when the player closes a pile", () => {
    const view = render(<Seat permanents="1,2" opened={1} />);
    look();
    expect(padding()).toBe("208px");

    board = { ...board, card: rect(600, 450, 100, 90) };
    view.rerender(<Seat permanents="1,2" />);
    look();
    expect(padding()).toBe("");
  });

  it("judges a gliding card where it comes to rest, turn and all, and writes nothing to one already there", () => {
    const gliding = "translate3d(0px, 200px, 0px) scale(1.2, 1.2) rotate(8deg)";
    const read: string[] = [];
    const boxes = vi.mocked(Element.prototype.getBoundingClientRect);
    const base = boxes.getMockImplementation()!;
    boxes.mockImplementation(function (this: Element) {
      if ((this as HTMLElement).dataset.part !== "card") return base.call(this);
      const { transform } = (this as HTMLElement).style;
      read.push(transform);
      // On its way it is drawn clear of the rail; where it comes to rest it lies under it.
      return transform.includes("translate3d") ? rect(600, 450, 100, 90) : board.card;
    });

    const view = render(<Seat permanents="1" transform={gliding} />);
    look();
    const card = element("card");
    expect(padding()).toBe("208px");
    expect(read).toContain("rotate(8deg)");
    expect(card.style.transform).toBe(gliding);

    card.style.transform = "rotate(8deg)";
    const written = vi.spyOn(card.style, "setProperty");
    read.length = 0;
    view.rerender(<Seat permanents="1,2" cards="1,3" transform="rotate(8deg)" />);
    look();
    expect(read).not.toHaveLength(0);
    expect(written).not.toHaveBeenCalledWith("transform", expect.anything(), "important");
  });

  it("asks a row without room on every pass, so cards that grow under the rail get it", () => {
    board = { ...board, card: rect(600, 450, 100, 90) };
    render(<Seat permanents="1,2" />);
    look();
    expect(padding()).toBe("");

    board = { ...board, card: rect(850, 450, 120, 90) };
    look();
    expect(padding()).toBe("208px");
  });

  it("decides again when the seat's area and the row get their final place", () => {
    // Half laid out: the area still reaches below the rail's lower button, and the card hangs under it.
    board = { ...board, area: rect(0, 0, 1000, 700) };
    render(<Seat permanents="1,2" />);
    look();
    expect(padding()).toBe("208px");

    board = { ...board, area: rect(0, 0, 1000, 600), row: rect(0, 300, 1000, 200), card: rect(600, 450, 100, 90) };
    look();
    expect(padding()).toBe("");
  });

  it("sees a rail that mounts after the board, though nothing changes size", async () => {
    const view = render(<Seat permanents="1" rail={false} />);
    await askedFor();
    expect(padding()).toBe("");

    view.rerender(<Seat permanents="1" />);
    await askedFor();
    expect(padding()).toBe("208px");
  });

  it("judges every row afresh when a card setting changes, though nothing changes size", async () => {
    const view = render(<Seat permanents="1" />);
    await askedFor();
    expect(padding()).toBe("208px");

    // Smaller cards, clear of the rail.
    board = { ...board, card: rect(600, 450, 100, 90) };
    view.rerender(<Seat permanents="1" settings="small" />);
    await askedFor();
    expect(padding()).toBe("");
  });

  it("judges a row where the row below leaves it once that one has made room", () => {
    board = { ...board, lower: rect(0, 450, 1000, 130) };
    render(<Seat permanents="1" lower />);
    look();
    expect(element("lower").style.paddingRight).toBe("208px");
    expect(padding()).toBe("208px");

    // The row below grew with its room and lifted this one, with its cards, off the rail.
    board = { ...board, row: rect(0, 200, 1000, 250), card: rect(850, 300, 120, 90) };
    look();
    expect(padding()).toBe("");
    expect(element("lower").style.paddingRight).toBe("208px");
  });

  it("gives the row less room when the window narrows and its box gets narrower", () => {
    render(<Seat permanents="1" />);
    look();
    look();
    look();
    expect(padding()).toBe("208px");
    expect(sized).toEqual([false, true]);

    // The window narrowed: the row's box is 100px narrower and its cards moved with it, unchanged.
    board = { ...board, row: rect(0, 300, 900, 250), card: rect(750, 450, 120, 90) };
    look();
    expect(padding()).toBe("108px");
    expect(sized).toEqual([false, true, false, true]);
  });

  it("moves the room with the row's left edge when a side panel opens", () => {
    render(<Seat permanents="1" />);
    look();
    look();
    look();
    expect(padding()).toBe("208px");
    expect(sized).toEqual([false, true]);

    // A left side panel opens: the row and its cards stand 100px further right, unchanged.
    board = { ...board, row: rect(100, 300, 1000, 250), card: rect(950, 450, 120, 90), second: rect(200, 450, 100, 90) };
    look();
    expect(padding()).toBe("308px");
    expect(sized).toEqual([false, true, false, true]);
  });

  it("gives the room back when the hand grows and moves the row up", () => {
    render(<Seat permanents="1" />);
    look();
    look();
    look();
    expect(padding()).toBe("208px");
    expect(sized).toEqual([false, true]);

    // The hand grows: the row and its cards stand 100px higher, clear of the rail's lower part.
    board = { ...board, row: rect(0, 200, 1000, 250), card: rect(850, 350, 120, 90), second: rect(100, 350, 100, 90) };
    look();
    expect(padding()).toBe("");
    expect(sized).toEqual([false, true, false, false]);
  });

  it("measures again when a neighbor row grows and shrinks this row by more than 24px", () => {
    render(<Seat permanents="1" />);
    look();
    look();
    look();
    expect(padding()).toBe("208px");
    expect(sized).toEqual([false, true]);

    // The row below grows: this row is 50px shorter and its cards stand 50px higher, clear of the rail.
    board = { ...board, row: rect(0, 300, 1000, 200), card: rect(850, 400, 120, 90), second: rect(100, 400, 100, 90) };
    look();
    expect(padding()).toBe("");
    expect(sized).toEqual([false, true, false, false]);
  });

  it("measures a much shorter fitted row only once the board is still, while its cards are clear", () => {
    render(<Seat permanents="1" redraws />);
    look();
    look();
    look();
    expect(padding()).toBe("208px");
    const before = sized.length;

    board = { ...board, row: rect(0, 300, 1000, 200), card: rect(600, 400, 100, 90), second: rect(100, 400, 100, 90) };
    look();
    expect(sized.length).toBe(before);
    expect(padding()).toBe("208px");
    rest();
    expect(sized.length).toBeGreaterThan(before);
    expect(padding()).toBe("");
  });

  it("measures a much shorter fitted row at once while one of its cards is under the rail", () => {
    render(<Seat permanents="1" redraws />);
    look();
    look();
    look();
    const before = sized.length;

    board = { ...board, row: rect(0, 300, 1000, 200), card: rect(850, 430, 120, 90), second: rect(100, 400, 100, 90) };
    look();
    expect(sized.length).toBeGreaterThan(before);
  });

  it("takes more room when a rail part grows taller into the row's band", () => {
    render(<Seat permanents="1" />);
    look();
    look();
    look();
    expect(padding()).toBe("208px");
    expect(sized).toEqual([false, true]);

    // The status line (or life bar) grows taller in the rail, reaching down level with the row.
    board = { ...board, rail: [rect(500, 100, 500, 240), board.rail[1]] };
    look();
    expect(padding()).toBe("508px");
    expect(sized).toEqual([false, true, true]);
  });

  it("answers a seat zoom that changes the row's laid-out width while its painted box stays the same", () => {
    render(<Seat permanents="1" />);
    look();
    look();
    look();
    expect(padding()).toBe("208px");
    expect(sized).toEqual([false, true]);

    // A seat zoom of 2: the row paints the same 1000px box, but lays out 500px wide.
    Object.defineProperty(element("row"), "offsetWidth", { configurable: true, get: () => 500 });
    look();
    expect(padding()).toBe("104px");
    expect(sized).toEqual([false, true, true]);
  });
});

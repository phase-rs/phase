import { cleanup, render } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useRailFootprintReserve } from "../useRailFootprintReserve.ts";

const rect = (left: number, top: number, width: number, height: number) =>
  ({ left, top, width, height, right: left + width, bottom: top + height, x: left, y: top, toJSON: () => ({}) }) as DOMRect;

/** Where the board stands: a test moves it and then lets the hook look again. */
let board: { area: DOMRect; row: DOMRect; line: DOMRect; card: DOMRect; second: DOMRect; rail: DOMRect[]; lower?: DOMRect };
let frames: FrameRequestCallback[] = [];
let resized: () => void = () => undefined;

function Seat({ permanents, opened, rail = true, lower = false, transform }: { permanents: string; opened?: number; rail?: boolean; lower?: boolean; transform?: string }) {
  const area = useRef<HTMLDivElement>(null);
  useRailFootprintReserve(area, true, 0, permanents);
  return (
    <>
      <div ref={area} data-part="area">
        <div data-rail-yield="" data-part="row">
          <div data-battlefield-row="" data-part="line" data-expanded-groups={opened}>
            <div data-permanent-card="" data-part="card" data-tap-angle={transform ? 8 : undefined} style={{ transform }} />
            <div data-permanent-card="" data-part="second" />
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

const padding = () => document.querySelector<HTMLElement>("[data-part='row']")!.style.paddingRight;

beforeEach(() => {
  // A row with its card under the rail's lower button; the upper one reaches further left, above the row.
  board = {
    area: rect(0, 0, 1000, 600), row: rect(0, 300, 1000, 250), line: rect(0, 300, 1000, 250), card: rect(850, 450, 120, 90), second: rect(100, 450, 100, 90),
    rail: [rect(500, 100, 500, 40), rect(800, 500, 200, 40)],
  };
  frames = [];
  vi.stubGlobal("ResizeObserver", class {
    constructor(callback: () => void) { resized = callback; }
    observe() {}
    disconnect() {}
  });
  vi.stubGlobal("DOMMatrixReadOnly", class { e = 0; f = 0; });
  vi.stubGlobal("requestAnimationFrame", (frame: FrameRequestCallback) => frames.push(frame));
  vi.stubGlobal("cancelAnimationFrame", () => undefined);
  vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
    return this.dataset.part === "rail" ? 200 : 1000;
  });
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    const part = (this as HTMLElement).dataset.part;
    if (part === "area") return board.area;
    if (part === "row") return board.row;
    if (part === "line") return board.line;
    if (part === "card") return board.card;
    if (part === "lower") return board.lower!;
    if (part === "lowercard") return rect(850, 500, 120, 70);
    if (part === "second") return board.second;
    if (part === "rail") return rect(500, 100, 500, 440);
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
    render(<Seat permanents="1" />);
    look();
    expect(padding()).toBe("208px");

    // The narrower row is lower and shorter, and its card now stands clear of the rail.
    board = { ...board, row: rect(0, 420, 1000, 130), card: rect(600, 450, 100, 90) };
    look();
    expect(padding()).toBe("208px");
    look();
    expect(padding()).toBe("208px");
  });

  it("takes more room, never less, when the padded row reaches a wider part of the rail", () => {
    render(<Seat permanents="1" />);
    look();
    board = { ...board, row: rect(0, 120, 1000, 430), card: rect(100, 450, 100, 90) };
    look();
    expect(padding()).toBe("508px");
    board = { ...board, row: rect(0, 300, 1000, 250) };
    look();
    expect(padding()).toBe("508px");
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
    const card = document.querySelector<HTMLElement>("[data-part='card']")!;
    expect(padding()).toBe("208px");
    expect(read).toContain("rotate(8deg)");
    expect(card.style.transform).toBe(gliding);

    card.style.transform = "rotate(8deg)";
    const written = vi.spyOn(card.style, "setProperty");
    read.length = 0;
    view.rerender(<Seat permanents="1,2" transform="rotate(8deg)" />);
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

  it("decides again when the seat's area gets its final place", () => {
    // Half laid out: the area still reaches below the rail's lower button, and the card hangs under it.
    board = { ...board, area: rect(0, 0, 1000, 700) };
    render(<Seat permanents="1,2" />);
    look();
    expect(padding()).toBe("208px");

    board = { ...board, area: rect(0, 0, 1000, 600), card: rect(600, 450, 100, 90) };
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

  it("looks again when what the seat lays out changes, though nothing changes size", async () => {
    const view = render(<Seat permanents="1|medium" />);
    await askedFor();
    expect(padding()).toBe("208px");

    // Smaller cards, clear of the rail.
    board = { ...board, card: rect(600, 450, 100, 90) };
    view.rerender(<Seat permanents="1|small" />);
    await askedFor();
    expect(padding()).toBe("");
  });

  it("judges a row where the row below leaves it once that one has made room", () => {
    board = { ...board, lower: rect(0, 450, 1000, 130) };
    const lower = () => document.querySelector<HTMLElement>("[data-part='lower']")!.style.paddingRight;
    render(<Seat permanents="1" lower />);
    expect(lower()).toBe("208px");
    expect(padding()).toBe("208px");

    // Its cards take their new, higher place only after the look in which the row below made room.
    board = { ...board, card: rect(850, 300, 120, 90) };
    look();
    expect(padding()).toBe("");
    expect(lower()).toBe("208px");
  });

  it("decides again when a permanent comes or goes", () => {
    const view = render(<Seat permanents="1,2" />);
    look();
    expect(padding()).toBe("208px");

    board = { ...board, card: rect(600, 450, 100, 90) };
    view.rerender(<Seat permanents="1" />);
    look();
    expect(padding()).toBe("");
  });

  it("asks a padded row afresh once when a card settles, one time for each layout change", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const settleLook = async () => {
      vi.advanceTimersByTime(450);
      await askedFor();
    };
    board = { ...board, card: rect(600, 450, 100, 90) };
    const view = render(<Seat permanents="1" />);
    look();

    // A card arrives under the rail as the layout changes: the first look pads the row.
    const line = document.querySelector("[data-part='line']")!;
    const arriving = document.createElement("div");
    arriving.dataset.permanentCard = "";
    arriving.dataset.part = "card";
    board = { ...board, card: rect(850, 450, 120, 90) };
    view.rerender(<Seat permanents="2" />);
    line.append(arriving);
    await askedFor();
    expect(padding()).toBe("208px");

    // It glides clear: only the settled look asks again.
    board = { ...board, card: rect(600, 450, 100, 90) };
    await settleLook();
    expect(padding()).toBe("");

    // A new layout change pads the row again; a card leaving starts its settled look, taken while the
    // remaining card is still under the rail.
    board = { ...board, card: rect(850, 450, 120, 90) };
    view.rerender(<Seat permanents="3" />);
    await askedFor();
    arriving.remove();
    await askedFor();
    await settleLook();
    expect(padding()).toBe("208px");

    // With that layout settled, a card coming back after the card moves clear does not ask the padded row again.
    board = { ...board, card: rect(600, 450, 100, 90) };
    line.append(arriving);
    await askedFor();
    await settleLook();
    expect(padding()).toBe("208px");

    // Padding alone asks for nothing.
    await settleLook();
    expect(padding()).toBe("208px");
  });
});

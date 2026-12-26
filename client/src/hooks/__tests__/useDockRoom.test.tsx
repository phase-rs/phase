import { act, cleanup, render } from "@testing-library/react";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useDockRoom, useReachesRow, type DockRoom } from "../useDockRoom.ts";

// jsdom lays nothing out: each element reports the box its data attributes name.
const original = Object.getOwnPropertyDescriptor(Element.prototype, "getBoundingClientRect");

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", undefined);
  Element.prototype.getBoundingClientRect = function sized(this: Element) {
    const top = Number(this.getAttribute("data-top") ?? 0);
    const height = Number(this.getAttribute("data-h") ?? 0);
    return { x: 0, y: top, left: 0, top, right: 0, bottom: top + height, width: 0, height, toJSON: () => ({}) } as DOMRect;
  };
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  if (original) Object.defineProperty(Element.prototype, "getBoundingClientRect", original);
});

/** A dock `dock` px tall (null: not drawn) whose host starts 100px down a half that ends at 300px. */
function Probe({ dock, seat, onRoom }: { dock: number | null; seat: number; onRoom: (room: DockRoom | null) => void }) {
  const [host, setHost] = useState<HTMLElement | null>(null);
  onRoom(useDockRoom(host, `[data-play-surface="${seat}"]`, seat));
  return (
    <div data-game-board-column="">
      <div data-play-surface={seat} data-h="300" />
      {dock != null && <div ref={setHost} data-top="100"><div data-h={dock} /></div>}
    </div>
  );
}

describe("useDockRoom", () => {
  it("bounds a dock taller than the room left above the bound, and leaves one that fits alone", () => {
    const rooms: (DockRoom | null)[] = [];
    render(<Probe seat={1} dock={500} onRoom={(room) => rooms.push(room)} />);
    expect(rooms.at(-1)).toEqual({ height: 200, scrollbar: 0, more: false });
    cleanup();
    render(<Probe seat={1} dock={150} onRoom={(room) => rooms.push(room)} />);
    expect(rooms.at(-1)).toBeNull();
  });

  it("says whether there is more below, and follows the scroll", () => {
    const rooms: (DockRoom | null)[] = [];
    const { container } = render(<Probe seat={1} dock={500} onRoom={(room) => rooms.push(room)} />);
    const host = container.querySelector<HTMLElement>("[data-top]")!;
    Object.defineProperty(host, "clientHeight", { configurable: true, value: 200 });
    Object.defineProperty(host, "scrollHeight", { configurable: true, value: 500 });
    act(() => { host.dispatchEvent(new Event("scroll")); });
    expect(rooms.at(-1)?.more).toBe(true);
    host.scrollTop = 300;
    act(() => { host.dispatchEvent(new Event("scroll")); });
    expect(rooms.at(-1)?.more).toBe(false);
  });

  it("opens another seat's dock at its top", () => {
    const { rerender, container } = render(<Probe seat={1} dock={500} onRoom={() => {}} />);
    const host = container.querySelector<HTMLElement>("[data-top]")!;
    host.scrollTop = 120;
    expect(host.scrollTop).toBe(120);
    rerender(<Probe seat={2} dock={500} onRoom={() => {}} />);
    expect(container.querySelector("[data-top]")).toBe(host);
    expect(host.scrollTop).toBe(0);
  });

  it("measures a host drawn again from nothing, never from the last host's room", () => {
    const rooms: (DockRoom | null)[] = [];
    const onRoom = (room: DockRoom | null) => rooms.push(room);
    const { rerender } = render(<Probe seat={1} dock={500} onRoom={onRoom} />);
    rerender(<Probe seat={1} dock={null} onRoom={onRoom} />);
    rooms.length = 0;
    rerender(<Probe seat={2} dock={150} onRoom={onRoom} />);
    expect(rooms.filter((room) => room !== null)).toEqual([]);
  });
});

/** The same dock over a half whose creature row starts `row` px down. */
function RowProbe({ dock, row, onReaches }: { dock: number; row: number; onReaches: (reaches: boolean) => void }) {
  const [host, setHost] = useState<HTMLElement | null>(null);
  onReaches(useReachesRow(host, "[data-creature-row]"));
  return (
    <div data-game-board-column="">
      <div data-creature-row="" data-top={row} data-h="80" />
      <div ref={setHost} data-top="100" data-h="200"><div data-top="100" data-h={dock} /></div>
    </div>
  );
}

describe("useReachesRow", () => {
  it("is true only while the dock, as far as its host shows it, extends into the row", () => {
    const seen: boolean[] = [];
    const reaches = (dock: number, row: number) => {
      cleanup();
      render(<RowProbe dock={dock} row={row} onReaches={(value) => seen.push(value)} />);
      return seen.at(-1);
    };
    expect(reaches(150, 220), "a dock that fits but hangs over the row").toBe(true);
    expect(reaches(100, 220), "a dock that ends above the row").toBe(false);
    expect(reaches(124, 220), "a dock that dips only into the row's empty top").toBe(false);
    // The host ends at 300px: what the child has below that is scrolled out of sight.
    expect(reaches(500, 320), "a scrolling dock over a row that starts below it").toBe(false);
  });
});

import { cleanup, render } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { boardColumnInsets, usePublishBoardInsets } from "../boardColumnInsets";

/** The game log docked beside the board at `lg` and up (GameLogPanel `lg:w-80`). */
const DOCKED_LOG_PX = 320;

let boardWidth = 0;
let shift = 0;
let resizeBoard: (() => void) | null = null;
let observed: Element | null = null;

class FakeResizeObserver {
  constructor(private readonly callback: () => void) {}
  observe(target: Element) { resizeBoard = this.callback; observed = target; }
  disconnect() { resizeBoard = null; observed = null; }
}

function setViewportWidth(width: number) {
  Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
}

const widthDescriptor = Object.getOwnPropertyDescriptor(window, "innerWidth");

beforeEach(() => {
  setViewportWidth(1920);
  boardWidth = 1920;
  shift = 0;
  vi.stubGlobal("ResizeObserver", FakeResizeObserver);
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  document.body.innerHTML = "";
  if (widthDescriptor) Object.defineProperty(window, "innerWidth", widthDescriptor);
});

function mockBoard(board: HTMLElement) {
  vi.spyOn(board, "getBoundingClientRect").mockImplementation(() => ({
    left: shift, right: shift + boardWidth, width: boardWidth, top: 0, bottom: 800, height: 800,
    x: shift, y: 0, toJSON: () => ({}),
  }) as DOMRect);
}

/** Happy DOM has no DOMMatrixReadOnly: a transform's translate is its m41. */
function stubMatrix() {
  vi.stubGlobal("DOMMatrixReadOnly", class {
    m41: number;
    constructor(transform: string) { this.m41 = Number(/matrix\([^,]+,[^,]+,[^,]+,[^,]+,\s*([-\d.]+)/.exec(transform)![1]); }
  });
}

function Page() {
  const boardRef = useRef<HTMLDivElement>(null);
  const portalRef = useRef<HTMLDivElement>(null);
  usePublishBoardInsets(boardRef, portalRef);
  return (
    <>
      <div ref={(node) => { boardRef.current = node; if (node) mockBoard(node); }} data-testid="board" />
      <div ref={portalRef} data-testid="portal" />
    </>
  );
}

const edges = (portal: HTMLElement) => ({
  left: portal.style.getPropertyValue("--game-board-left"),
  right: portal.style.getPropertyValue("--game-board-right"),
});

describe("boardColumnInsets", () => {
  it("is the column's edges as insets from the window's, without a shake's translate", () => {
    const board = document.createElement("div");
    mockBoard(board);
    boardWidth = 1920 - DOCKED_LOG_PX;
    expect(boardColumnInsets(board)).toEqual({ left: 0, right: DOCKED_LOG_PX });
    shift = 14;
    vi.spyOn(window, "getComputedStyle").mockReturnValue({ transform: "matrix(1, 0, 0, 1, 14, 0)" } as CSSStyleDeclaration);
    stubMatrix();
    expect(boardColumnInsets(board)).toEqual({ left: 0, right: DOCKED_LOG_PX });
  });

  it("leaves out a lane glide on the frame inside the column as well as the column's shake", () => {
    const column = document.createElement("div");
    column.setAttribute("data-game-board-column", "");
    const frame = document.createElement("div");
    const board = document.createElement("div");
    frame.append(board);
    column.append(frame);
    mockBoard(board);
    // Restore tapped halfway through a 45px glide, during a 14px shake.
    shift = 14 - 22.5;
    const transforms = new Map<Element, string>([
      [column, "matrix(1, 0, 0, 1, 14, 0)"],
      [frame, "matrix(1, 0, 0, 1, -22.5, 0)"],
    ]);
    vi.spyOn(window, "getComputedStyle").mockImplementation(
      (element) => ({ transform: transforms.get(element) ?? "none" }) as CSSStyleDeclaration,
    );
    stubMatrix();
    expect(boardColumnInsets(board)).toEqual({ left: 0, right: 0 });
  });

  it("reports a column that starts right of the window's left edge as a left inset", () => {
    const board = document.createElement("div");
    shift = 100;
    boardWidth = 1500;
    mockBoard(board);
    expect(boardColumnInsets(board)).toEqual({ left: 100, right: 1920 - 100 - 1500 });
  });

  it("reports no inset for a column with no box yet", () => {
    const board = document.createElement("div");
    mockBoard(board);
    boardWidth = 0;
    expect(boardColumnInsets(board)).toEqual({ left: 0, right: 0 });
  });
});

describe("usePublishBoardInsets", () => {
  it("publishes the edges on the portal and follows the column as the log docks and closes", () => {
    const { getByTestId, unmount } = render(<Page />);
    const portal = getByTestId("portal");
    expect(edges(portal)).toEqual({ left: "0px", right: "0px" });
    // It follows the board column, not the portal that carries the values.
    expect(observed).toBe(getByTestId("board"));

    boardWidth = 1920 - DOCKED_LOG_PX;
    resizeBoard?.();
    expect(edges(portal)).toEqual({ left: "0px", right: `${DOCKED_LOG_PX}px` });

    boardWidth = 1920;
    resizeBoard?.();
    expect(edges(portal)).toEqual({ left: "0px", right: "0px" });

    unmount();
    expect(resizeBoard).toBeNull();
    expect(edges(portal)).toEqual({ left: "", right: "" });
    // Nothing is listening any more: a resize after unmount writes nothing.
    boardWidth = 1920 - DOCKED_LOG_PX;
    window.dispatchEvent(new Event("resize"));
    expect(edges(portal)).toEqual({ left: "", right: "" });
  });

  it("picks up a column attached after mount on the next frame", () => {
    vi.useFakeTimers({ toFake: ["requestAnimationFrame", "cancelAnimationFrame"] });
    function LatePage() {
      const boardRef = useRef<HTMLDivElement | null>(null);
      const portalRef = useRef<HTMLDivElement>(null);
      usePublishBoardInsets(boardRef, portalRef);
      return (
        <>
          <div ref={portalRef} data-testid="portal" />
          <button data-testid="attach" onClick={() => {
            const board = document.createElement("div");
            mockBoard(board);
            boardRef.current = board;
          }} />
        </>
      );
    }
    const { getByTestId } = render(<LatePage />);
    const portal = getByTestId("portal");
    expect(edges(portal)).toEqual({ left: "", right: "" });
    boardWidth = 1920 - DOCKED_LOG_PX;
    getByTestId("attach").click();
    vi.advanceTimersToNextFrame();
    expect(edges(portal)).toEqual({ left: "0px", right: `${DOCKED_LOG_PX}px` });
  });

  it("follows a window resize that moves the column's edges", () => {
    const { getByTestId } = render(<Page />);
    const portal = getByTestId("portal");
    boardWidth = 1280 - DOCKED_LOG_PX;
    setViewportWidth(1280);
    window.dispatchEvent(new Event("resize"));
    expect(edges(portal)).toEqual({ left: "0px", right: `${DOCKED_LOG_PX}px` });
  });
});

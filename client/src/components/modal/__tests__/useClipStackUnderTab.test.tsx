import { act, cleanup, render } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { useClipStackUnderTab } from "../useClipStackUnderTab.ts";

const PANEL = `<div data-testid="stack-panel" data-stack-left-column></div>`;

/** A board scrollport with a stack dock, and a fixed tab whose foot is at 48px. The test environment
 * lays nothing out, so each box reports the rectangle a board scrolled by `scroll.top` would give it:
 * unscrolled, the stack starts at 56px. */
function setUp(top: number, withPanel = true) {
  document.body.innerHTML = `<div data-board-scrollport><div data-stack-dock>${withPanel ? PANEL : ""}</div></div>`;
  const port = document.querySelector<HTMLElement>("[data-board-scrollport]")!;
  const scroll = { top };
  Object.defineProperty(port, "scrollTop", { configurable: true, get: () => scroll.top });
  const place = (panel: HTMLElement) => {
    panel.getBoundingClientRect = () => new DOMRect(0, 56 - scroll.top, 240, 200);
    return panel;
  };
  const panel = withPanel ? place(document.querySelector<HTMLElement>("[data-stack-left-column]")!) : null;
  const scrollTo = (next: number) => {
    scroll.top = next;
    act(() => { port.dispatchEvent(new Event("scroll")); });
  };
  return { port, panel, place, scrollTo };
}

const clipOf = (panel: HTMLElement) => panel.style.getPropertyValue("clip-path");

function Tab({ box, active = true, hidden = false }: { box: DOMRect; active?: boolean; hidden?: boolean }) {
  const ref = useRef<HTMLButtonElement | null>(null);
  useClipStackUnderTab(ref, active);
  return (
    <button
      style={hidden ? { visibility: "hidden" } : undefined}
      ref={(node) => {
        if (node) node.getBoundingClientRect = () => box;
        ref.current = node;
      }}
    />
  );
}

const TAB = new DOMRect(50, 4, 36, 44);
const mount = (tab = <Tab box={TAB} />) => render(tab, { container: document.body.appendChild(document.createElement("div")) });

describe("useClipStackUnderTab", () => {
  afterEach(() => {
    cleanup();
    document.body.innerHTML = "";
    vi.useRealTimers();
  });

  it("clips nothing on an unscrolled board", () => {
    const { panel } = setUp(0);
    mount();
    expect(clipOf(panel!)).toBe("");
  });

  it("cuts the stack off at the tab's foot once the board scrolls, and lets go when it scrolls back", () => {
    const { panel, scrollTo } = setUp(0);
    mount();
    scrollTo(60);
    // The panel's top is at -4px: 52px of it lies above the tab's foot.
    expect(clipOf(panel!)).toBe("inset(52px -100vw -100vh)");
    scrollTo(0);
    expect(clipOf(panel!)).toBe("");
  });

  it("cuts at the tab's foot on a small default font, where the foot reaches into the stack's header", () => {
    const { panel, scrollTo } = setUp(0);
    mount(<Tab box={new DOMRect(50, 4, 36, 60)} />);
    // Unscrolled, the header's blank top stays under the tab, as it does without a clip.
    expect(clipOf(panel!)).toBe("");
    scrollTo(60);
    expect(clipOf(panel!)).toBe("inset(68px -100vw -100vh)");
  });

  it("clips nothing where the tab is not over the stack column", () => {
    const { panel } = setUp(60);
    mount(<Tab box={new DOMRect(400, 4, 36, 44)} />);
    expect(clipOf(panel!)).toBe("");
  });

  it("clips nothing while the tab is hidden behind an open menu", () => {
    const { panel } = setUp(60);
    mount(<Tab box={TAB} hidden />);
    expect(clipOf(panel!)).toBe("");
  });

  it("clips a stack that opens on a board already scrolled", async () => {
    const { place } = setUp(60, false);
    mount();
    const dock = document.querySelector("[data-stack-dock]")!;
    dock.innerHTML = PANEL;
    const panel = place(dock.querySelector<HTMLElement>("[data-stack-left-column]")!);
    // The observer reports the new panel after the current task.
    await act(async () => { await Promise.resolve(); });
    expect(clipOf(panel)).toBe("inset(52px -100vw -100vh)");
  });

  it("measures the tab again once its entrance has finished", () => {
    vi.useFakeTimers();
    const { panel } = setUp(60);
    const box = { current: new DOMRect(52, 6, 32, 40) };
    function Growing() {
      const ref = useRef<HTMLButtonElement | null>(null);
      useClipStackUnderTab(ref, true);
      return <button ref={(node) => { if (node) node.getBoundingClientRect = () => box.current; ref.current = node; }} />;
    }
    render(<Growing />, { container: document.body.appendChild(document.createElement("div")) });
    expect(clipOf(panel!)).toBe("inset(50px -100vw -100vh)");
    box.current = TAB;
    act(() => { vi.advanceTimersByTime(400); });
    expect(clipOf(panel!)).toBe("inset(52px -100vw -100vh)");
  });

  it("lets go while a menu hides the tab, and clips again once it shows, without a scroll", () => {
    vi.useFakeTimers();
    const { panel } = setUp(60);
    const { container } = mount();
    expect(clipOf(panel!)).toBe("inset(52px -100vw -100vh)");
    const tab = container.querySelector("button")!;
    tab.style.visibility = "hidden";
    act(() => { vi.advanceTimersByTime(300); });
    expect(clipOf(panel!)).toBe("");
    tab.style.visibility = "";
    act(() => { vi.advanceTimersByTime(300); });
    expect(clipOf(panel!)).toBe("inset(52px -100vw -100vh)");
  });

  it("follows a stack that moves without a scroll", () => {
    vi.useFakeTimers();
    const { panel } = setUp(60);
    mount();
    // A prompt lowers the stack by 10px.
    panel!.getBoundingClientRect = () => new DOMRect(0, 6, 240, 200);
    act(() => { vi.advanceTimersByTime(300); });
    expect(clipOf(panel!)).toBe("inset(42px -100vw -100vh)");
  });

  it("follows the tab when it is drawn afresh", () => {
    vi.useFakeTimers();
    const { panel } = setUp(60);
    function Swapped({ round }: { round: number }) {
      const ref = useRef<HTMLButtonElement | null>(null);
      useClipStackUnderTab(ref, true);
      // A new key gives a new button element under the same hook.
      return <button key={round} ref={(node) => { if (node) node.getBoundingClientRect = () => TAB; ref.current = node; }} />;
    }
    const { rerender } = render(<Swapped round={1} />, { container: document.body.appendChild(document.createElement("div")) });
    expect(clipOf(panel!)).toBe("inset(52px -100vw -100vh)");
    rerender(<Swapped round={2} />);
    act(() => { vi.advanceTimersByTime(300); });
    expect(clipOf(panel!)).toBe("inset(52px -100vw -100vh)");
  });

  it("releases the clip when the tab goes", () => {
    const { panel } = setUp(60);
    const { unmount } = mount();
    expect(clipOf(panel!)).not.toBe("");
    unmount();
    expect(clipOf(panel!)).toBe("");
  });

  it("does nothing while inactive", () => {
    const { panel } = setUp(60);
    mount(<Tab box={TAB} active={false} />);
    expect(clipOf(panel!)).toBe("");
  });
});

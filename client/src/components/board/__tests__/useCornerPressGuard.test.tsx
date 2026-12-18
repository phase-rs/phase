import { useRef } from "react";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CONTROL_MOTION_MS } from "../../../animation/controlMotion";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { useCornerPressGuard } from "../useCornerPressGuard";

const act = vi.fn();
function Panel({ press }: { press: string }) {
  const ref = useRef<HTMLDivElement>(null);
  return (
    <div ref={ref} {...useCornerPressGuard(ref)}>
      <button data-corner-slot="main" data-corner-press={press} onClick={() => act(press)}><span>{press}</span></button>
    </div>
  );
}
const label = () => screen.getByRole("button").firstElementChild!;
const down = () => fireEvent.pointerDown(label());
const click = (detail = 1) => fireEvent.click(label(), { detail });

describe("useCornerPressGuard", () => {
  let now = 0;
  beforeEach(() => {
    now = 1000;
    act.mockClear();
    vi.spyOn(performance, "now").mockImplementation(() => now);
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  });
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });
  /** A panel at rest on `press`, then changed to `next`, `after` ms ago. */
  function changed(press: string, next: string, after: number) {
    const view = render(<Panel press={press} />);
    now += 1000;
    view.rerender(<Panel press={next} />);
    now += after;
    return view;
  }

  it("drops a click whose button changed action while the pointer was down", () => {
    const view = render(<Panel press="pass" />);
    now += 1000;
    down();
    view.rerender(<Panel press="endTurn" />);
    now += 1000;
    click();
    expect(act).not.toHaveBeenCalled();
    // The next whole press on the new button works.
    down();
    click();
    expect(act).toHaveBeenCalledExactlyOnceWith("endTurn");
  });

  it("drops a press made while the old words still showed, and takes one made later in the movement", () => {
    changed("pass", "endTurn", CONTROL_MOTION_MS / 2 - 1);
    down();
    click();
    expect(act).not.toHaveBeenCalled();
    now += 1;
    down();
    click();
    expect(act).toHaveBeenCalledExactlyOnceWith("endTurn");
  });

  it("takes a press at once when the action is the same, and when there is no animation", () => {
    changed("pass", "pass", 0);
    down();
    click();
    expect(act).toHaveBeenCalledExactlyOnceWith("pass");
    cleanup();
    act.mockClear();
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    changed("pass", "endTurn", 0);
    down();
    click();
    expect(act).toHaveBeenCalledExactlyOnceWith("endTurn");
  });

  it("drops the second click of a double click that landed on another action", () => {
    const view = render(<Panel press="endTurn" />);
    now += 1000;
    down();
    click(1);
    view.rerender(<Panel press="stopPassing" />);
    now += 120;
    down();
    click(2);
    expect(act).toHaveBeenCalledExactlyOnceWith("endTurn");
  });

  it("leaves keyboard clicks alone", () => {
    changed("pass", "endTurn", 0);
    click(0);
    expect(act).toHaveBeenCalledExactlyOnceWith("endTurn");
  });
});

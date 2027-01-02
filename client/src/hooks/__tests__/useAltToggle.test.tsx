import { cleanup, fireEvent, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { useUiStore } from "../../stores/uiStore";
import { useAltToggle } from "../useAltToggle";

const altHeld = () => useUiStore.getState().altHeld;

describe("useAltToggle", () => {
  beforeEach(() => {
    useUiStore.setState({ altHeld: false });
    renderHook(() => useAltToggle());
  });
  afterEach(() => {
    cleanup();
    useUiStore.setState({ altHeld: false });
  });

  it("keeps a completed press through a later blur", () => {
    fireEvent.keyDown(window, { key: "Alt" });
    fireEvent.keyUp(window, { key: "Alt" });
    fireEvent.blur(window);
    expect(altHeld()).toBe(true);
  });

  it("takes back the toggle of a press the window loses focus under", () => {
    fireEvent.keyDown(window, { key: "Alt" });
    expect(altHeld()).toBe(true);
    fireEvent.blur(window);
    expect(altHeld()).toBe(false);

    // The next press starts fresh.
    fireEvent.keyDown(window, { key: "Alt" });
    fireEvent.keyUp(window, { key: "Alt" });
    expect(altHeld()).toBe(true);
  });
});

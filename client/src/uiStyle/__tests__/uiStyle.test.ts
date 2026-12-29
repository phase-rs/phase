import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { usePreferencesStore } from "../../stores/preferencesStore";
import { installUiStyle, styleMotionAllowed, UI_MOTION_ATTRIBUTE, UI_STYLE_ATTRIBUTE, useActiveUiStyle } from "../applyUiStyle";
import { normalizeUiStyle, UI_STYLES } from "../uiStyle";

const initial = usePreferencesStore.getState();

function stylesheets() {
  const load = vi.fn(async () => undefined);
  return { versus: load, empress: load, dungeon: load, crimson: load };
}

describe("interface style preference", () => {
  beforeEach(() => {
    localStorage.clear();
    usePreferencesStore.setState(initial, true);
  });

  const rehydrate = (state: Record<string, unknown>, version: number) => {
    localStorage.setItem("phase-preferences", JSON.stringify({ state, version }));
    usePreferencesStore.persist.rehydrate();
    return usePreferencesStore.getState().uiStyle;
  };

  it("is the app's own look by default", () => {
    expect(usePreferencesStore.getState().uiStyle).toBe("classic");
  });

  it("gives a store saved before styles the look it already had", () => {
    expect(rehydrate({ vfxQuality: "full" }, 43)).toBe("classic");
  });

  it("keeps a saved style and rejects one it does not know", () => {
    expect(rehydrate({ uiStyle: "dungeon" }, 44)).toBe("dungeon");
    expect(rehydrate({ uiStyle: "removed-style" }, 44)).toBe("classic");
    expect(normalizeUiStyle({ toString: () => "versus" })).toBe("classic");
  });

  it("returns to the default when all preferences are reset", () => {
    usePreferencesStore.getState().setUiStyle("versus");
    usePreferencesStore.getState().resetAllPreferences();
    expect(usePreferencesStore.getState().uiStyle).toBe("classic");
  });
});

describe("installUiStyle", () => {
  let dispose: (() => void) | undefined;
  const root = document.createElement("html");

  beforeEach(() => {
    usePreferencesStore.setState(initial, true);
    useActiveUiStyle.setState({ style: "classic" });
  });
  afterEach(() => {
    dispose?.();
    root.removeAttribute(UI_STYLE_ATTRIBUTE);
    root.removeAttribute(UI_MOTION_ATTRIBUTE);
  });

  it("leaves the page untouched and loads nothing for the default look", async () => {
    const sheets = stylesheets();
    dispose = await installUiStyle(root, sheets);
    expect(root.getAttributeNames()).toEqual([]);
    expect(sheets.versus).not.toHaveBeenCalled();
  });

  it("marks the page for each style, and clears it on return to the default", async () => {
    dispose = await installUiStyle(root, stylesheets());
    for (const style of UI_STYLES.filter((candidate) => candidate !== "classic")) {
      usePreferencesStore.getState().setUiStyle(style);
      await vi.waitFor(() => expect(root.getAttribute(UI_STYLE_ATTRIBUTE)).toBe(style));
      expect(root.hasAttribute(UI_MOTION_ATTRIBUTE)).toBe(true);
      expect(useActiveUiStyle.getState().style).toBe(style);
    }
    usePreferencesStore.getState().setUiStyle("classic");
    expect(root.getAttributeNames()).toEqual([]);
  });

  it("applies the last choice when an earlier one finishes loading after it", async () => {
    let finishVersus!: () => void;
    const sheets = { ...stylesheets(), versus: () => new Promise<void>((resolve) => { finishVersus = resolve; }) };
    dispose = await installUiStyle(root, sheets);
    usePreferencesStore.getState().setUiStyle("versus");
    usePreferencesStore.getState().setUiStyle("empress");
    await vi.waitFor(() => expect(root.getAttribute(UI_STYLE_ATTRIBUTE)).toBe("empress"));
    finishVersus();
    await Promise.resolve();
    expect(root.getAttribute(UI_STYLE_ATTRIBUTE)).toBe("empress");
  });

  it("stays on the default look when a stylesheet can't load", async () => {
    const error = vi.spyOn(console, "error").mockImplementation(() => {});
    usePreferencesStore.setState({ uiStyle: "crimson" });
    dispose = await installUiStyle(root, { ...stylesheets(), crimson: () => Promise.reject(new Error("offline")) });
    expect(root.hasAttribute(UI_STYLE_ATTRIBUTE)).toBe(false);
    // Components follow the style in place, so none draws for the missing one.
    expect(useActiveUiStyle.getState().style).toBe("classic");
    expect(error).toHaveBeenCalled();
    error.mockRestore();
  });

  it("stops the style's motion when the player turns effects down", async () => {
    usePreferencesStore.setState({ uiStyle: "versus" });
    dispose = await installUiStyle(root, stylesheets());
    expect(root.hasAttribute(UI_MOTION_ATTRIBUTE)).toBe(true);
    usePreferencesStore.getState().setVfxQuality("minimal");
    expect(root.hasAttribute(UI_MOTION_ATTRIBUTE)).toBe(false);
    expect(root.getAttribute(UI_STYLE_ATTRIBUTE)).toBe("versus");
  });
});

it.each([
  [{ uiStyle: "classic", vfxQuality: "full", animationSpeedMultiplier: 1 }, false, false],
  [{ uiStyle: "versus", vfxQuality: "full", animationSpeedMultiplier: 1 }, false, true],
  [{ uiStyle: "versus", vfxQuality: "reduced", animationSpeedMultiplier: 1 }, false, true],
  [{ uiStyle: "versus", vfxQuality: "minimal", animationSpeedMultiplier: 1 }, false, false],
  [{ uiStyle: "versus", vfxQuality: "full", animationSpeedMultiplier: 0 }, false, false],
  [{ uiStyle: "versus", vfxQuality: "full", animationSpeedMultiplier: 1 }, true, false],
] as const)("styleMotionAllowed(%o, reduced motion %s) is %s", (prefs, reduced, expected) => {
  expect(styleMotionAllowed(prefs, reduced)).toBe(expected);
});

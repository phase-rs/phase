import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { usePreferencesStore } from "../../stores/preferencesStore";
import { installUiStyle, styleMotionAllowed, stylesheetLoads, UI_MOTION_ATTRIBUTE, UI_PACE_PROPERTY, UI_STYLE_ATTRIBUTE, useActiveUiStyle } from "../applyUiStyle";
import { normalizeUiStyle, UI_STYLES } from "../uiStyle";

const initial = usePreferencesStore.getState();

/** Puts a style's rules on the page, as its real chunk does. */
function addSheet(css: string) {
  const sheet = document.createElement("style");
  sheet.dataset.testSheet = "";
  sheet.textContent = css;
  document.head.append(sheet);
}
const addShared = () => addSheet("html[data-ui-style] { --st-shared: 1; }");
const addStyle = (style: string) => addSheet(`html[data-ui-style="${style}"] { --st-accent: red; }`);

function stylesheets() {
  const load = (style: string) => vi.fn(async () => { addShared(); addStyle(style); });
  return { versus: load("versus"), empress: load("empress"), dungeon: load("dungeon"), crimson: load("crimson") };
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
  const root = document.documentElement;

  beforeEach(() => {
    usePreferencesStore.setState(initial, true);
    useActiveUiStyle.setState({ style: "classic", moves: false });
  });
  afterEach(() => {
    dispose?.();
    root.removeAttribute(UI_STYLE_ATTRIBUTE);
    root.removeAttribute(UI_MOTION_ATTRIBUTE);
    document.querySelectorAll("[data-test-sheet]").forEach((sheet) => sheet.remove());
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  const marks = () => root.getAttributeNames().filter((name) => name.startsWith("data-ui-"));

  it("leaves the page untouched and loads nothing for the default look", async () => {
    const sheets = stylesheets();
    dispose = await installUiStyle(root, sheets);
    expect(marks()).toEqual([]);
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
    expect(marks()).toEqual([]);
  });

  it("applies the last choice when an earlier one finishes loading after it", async () => {
    let finishVersus!: () => void;
    const sheets = { ...stylesheets(), versus: () => new Promise<void>((resolve) => { finishVersus = () => { addStyle("versus"); resolve(); }; }) };
    dispose = await installUiStyle(root, sheets);
    usePreferencesStore.getState().setUiStyle("versus");
    usePreferencesStore.getState().setUiStyle("empress");
    await vi.waitFor(() => expect(root.getAttribute(UI_STYLE_ATTRIBUTE)).toBe("empress"));
    finishVersus();
    await Promise.resolve();
    expect(root.getAttribute(UI_STYLE_ATTRIBUTE)).toBe("empress");
  });

  describe("when a choice is made while stylesheets are still loading", () => {
    /**
     * Imports as Vite's build runs them: only the first request for a sheet waits
     * for it, and any after that settles at once. `arrive` ends a sheet's download.
     */
    function slowBuild() {
      const requested = new Set<string>();
      const arrivals = new Map<string, () => void>();
      const load = (sheet: string, add: () => void) => async () => {
        if (!requested.has(sheet)) {
          requested.add(sheet);
          await new Promise<void>((resolve) => arrivals.set(sheet, () => { add(); resolve(); }));
        }
        return {};
      };
      const style = (name: string) => load(name, () => addStyle(name));
      return {
        sheets: stylesheetLoads(load("shared", addShared), {
          versus: style("versus"), empress: style("empress"), dungeon: style("dungeon"), crimson: style("crimson"),
        }),
        arrive: async (sheet: string) => {
          arrivals.get(sheet)!();
          await new Promise((resolve) => setTimeout(resolve));
        },
      };
    }
    const choose = (style: "classic" | "versus" | "empress") => usePreferencesStore.getState().setUiStyle(style);

    it.each([
      [["empress", "shared", "versus"]],
      [["empress", "versus", "shared"]],
      [["shared", "versus", "empress"]],
      [["versus", "shared", "empress"]],
    ])("applies the newest style once both its sheets are in (%s)", async (order) => {
      const { sheets, arrive } = slowBuild();
      dispose = await installUiStyle(root, sheets);
      choose("versus");
      choose("empress");
      const arrived: string[] = [];
      for (const sheet of order) {
        await arrive(sheet);
        arrived.push(sheet);
        const ready = arrived.includes("shared") && arrived.includes("empress");
        expect(root.getAttribute(UI_STYLE_ATTRIBUTE)).toBe(ready ? "empress" : null);
      }
      expect(useActiveUiStyle.getState().style).toBe("empress");
    });

    it("applies a style chosen again before its first request finished", async () => {
      const { sheets, arrive } = slowBuild();
      dispose = await installUiStyle(root, sheets);
      choose("versus");
      choose("classic");
      choose("versus");
      await arrive("shared");
      expect(marks()).toEqual([]);
      await arrive("versus");
      expect(root.getAttribute(UI_STYLE_ATTRIBUTE)).toBe("versus");
    });

    it("asks again for a style whose load was rejected", async () => {
      const error = vi.spyOn(console, "error").mockImplementation(() => {});
      const versus = vi.fn(async () => { addStyle("versus"); return {}; }).mockRejectedValueOnce(new Error("offline"));
      const other = async () => ({});
      dispose = await installUiStyle(root, stylesheetLoads(async () => { addShared(); return {}; },
        { versus, empress: other, dungeon: other, crimson: other }));
      choose("versus");
      await vi.waitFor(() => expect(error).toHaveBeenCalled());
      expect(marks()).toEqual([]);
      choose("classic");
      choose("versus");
      await vi.waitFor(() => expect(root.getAttribute(UI_STYLE_ATTRIBUTE)).toBe("versus"));
      error.mockRestore();
    });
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

  it.each([
    ["the style's own", addShared],
    ["the shared", () => addStyle("crimson")],
  ])("keeps the look in place when Vite carries on past %s stylesheet failing", async (_label, addOther) => {
    const error = vi.spyOn(console, "error").mockImplementation(() => {});
    usePreferencesStore.setState({ uiStyle: "versus" });
    dispose = await installUiStyle(root, {
      ...stylesheets(),
      // What the import does once the app's handler has prevented `vite:preloadError`.
      crimson: async () => addOther(),
      versus: async () => addStyle("versus"),
    });
    // The shared sheet never arrived, so nor does Versus.
    expect(marks()).toEqual([]);
    usePreferencesStore.getState().setUiStyle("crimson");
    await vi.waitFor(() => expect(error).toHaveBeenCalledTimes(2));
    expect(marks()).toEqual([]);
    expect(useActiveUiStyle.getState()).toEqual({ style: "classic", moves: false });
    error.mockRestore();
  });

  it("goes back to the style before when the next one's stylesheet is missing", async () => {
    const error = vi.spyOn(console, "error").mockImplementation(() => {});
    usePreferencesStore.setState({ uiStyle: "versus" });
    dispose = await installUiStyle(root, { ...stylesheets(), empress: async () => undefined });
    usePreferencesStore.getState().setUiStyle("empress");
    await vi.waitFor(() => expect(error).toHaveBeenCalled());
    expect(root.getAttribute(UI_STYLE_ATTRIBUTE)).toBe("versus");
    expect(useActiveUiStyle.getState().style).toBe("versus");
    error.mockRestore();
  });

  it("lets the app start without a style that hangs, and applies it once it arrives", async () => {
    vi.useFakeTimers();
    let finish!: () => void;
    usePreferencesStore.setState({ uiStyle: "dungeon" });
    const started = vi.fn();
    const installed = installUiStyle(root, {
      ...stylesheets(),
      dungeon: () => new Promise<void>((resolve) => { finish = () => { addShared(); addStyle("dungeon"); resolve(); }; }),
    }).then((stop) => { dispose = stop; started(); });
    await vi.advanceTimersByTimeAsync(1400);
    expect(started).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(200);
    await installed;
    expect(marks()).toEqual([]);
    finish();
    await vi.advanceTimersByTimeAsync(0);
    expect(root.getAttribute(UI_STYLE_ATTRIBUTE)).toBe("dungeon");
    expect(useActiveUiStyle.getState().style).toBe("dungeon");
  });

  it("follows the system's reduced-motion setting while the app is open", async () => {
    const query = Object.assign(new EventTarget(), { matches: false });
    vi.stubGlobal("matchMedia", () => query);
    usePreferencesStore.setState({ uiStyle: "versus" });
    dispose = await installUiStyle(root, stylesheets());
    expect(useActiveUiStyle.getState().moves).toBe(true);
    query.matches = true;
    query.dispatchEvent(new Event("change"));
    expect(useActiveUiStyle.getState().moves).toBe(false);
    expect(root.hasAttribute(UI_MOTION_ATTRIBUTE)).toBe(false);
    query.matches = false;
    query.dispatchEvent(new Event("change"));
    expect(useActiveUiStyle.getState().moves).toBe(true);
  });

  it("gives the stylesheets the player's animation speed, for as long as the style moves", async () => {
    usePreferencesStore.setState({ uiStyle: "versus", animationSpeedMultiplier: 0.5 });
    dispose = await installUiStyle(root, stylesheets());
    expect(root.style.getPropertyValue(UI_PACE_PROPERTY)).toBe("0.5");
    usePreferencesStore.setState({ animationSpeedMultiplier: 1.5 });
    expect(root.style.getPropertyValue(UI_PACE_PROPERTY)).toBe("1.5");
    usePreferencesStore.setState({ uiStyle: "classic" });
    expect(root.style.getPropertyValue(UI_PACE_PROPERTY)).toBe("");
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

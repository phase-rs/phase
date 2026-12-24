import { act, createElement } from "react";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import {
  resolveGridRows,
  resolveSplitGridRows,
  useResolvedGridRows,
  useResolvedSplitGridRows,
} from "../useResolvedGridRows.ts";
import {
  defaultFlexLayout,
  usePreferencesStore,
  type FlexLayoutConfig,
} from "../../stores/preferencesStore.ts";

// Desktop caps are reference pixels; CSS resolves the live screen scale.
const DESKTOP_ROWS = "minmax(0,min(12%,calc(100px * var(--screen-scale, 1)))) 1fr minmax(0,min(18%,calc(150px * var(--screen-scale, 1))))";
const LEGACY_COMPACT_ROWS = "minmax(0,12%) 1fr minmax(0,18%)";

describe("resolveGridRows", () => {
  it("scales stock desktop caps without changing percentages or the battlefield", () => {
    expect(resolveGridRows(defaultFlexLayout().gridBands, false)).toBe(DESKTOP_ROWS);
  });

  it("reproduces the prior hardcoded compact layout byte-for-byte", () => {
    expect(resolveGridRows(defaultFlexLayout().gridBands, true)).toBe(LEGACY_COMPACT_ROWS);
  });

  it("keeps the middle row 1fr and only varies the top/bottom bands", () => {
    const rows = resolveGridRows(
      { top: { pct: 8, pxCap: 60 }, bottom: { pct: 30, pxCap: 240 } },
      false,
    );
    expect(rows).toBe("minmax(0,min(8%,calc(60px * var(--screen-scale, 1)))) 1fr minmax(0,min(30%,calc(240px * var(--screen-scale, 1))))");
  });
});

describe("the hand's band floor", () => {
  const floor = "var(--hand-band-floor, 0px)";

  it("sizes the bottom band to exactly what the bar and the resting hand need", () => {
    expect(resolveGridRows(defaultFlexLayout().gridBands, false, floor, true)).toBe(
      "minmax(0,min(12%,calc(100px * var(--screen-scale, 1)))) 1fr minmax(0,var(--hand-band-floor, 0px))",
    );
  });

  it("keeps a band the player dragged above the hand's minimum beside the docked bar", () => {
    expect(resolveGridRows({ top: { pct: 12, pxCap: 100 }, bottom: { pct: 30, pxCap: 240 } }, false, floor, true)).toBe(
      "minmax(0,min(12%,calc(100px * var(--screen-scale, 1)))) 1fr minmax(0,max(var(--hand-band-floor, 0px),min(30%,calc(240px * var(--screen-scale, 1)))))",
    );
  });

  it("keeps the saved band as the minimum below the docked bar (phones, tablets)", () => {
    expect(resolveGridRows(defaultFlexLayout().gridBands, false, floor)).toBe(
      "minmax(0,min(12%,calc(100px * var(--screen-scale, 1)))) 1fr minmax(0,max(var(--hand-band-floor, 0px),min(18%,calc(150px * var(--screen-scale, 1)))))",
    );
  });

  it("applies to the split table's bottom band and to compact height", () => {
    expect(resolveSplitGridRows(defaultFlexLayout().gridBands, true, floor, true)).toBe(
      "0px 1fr minmax(0,var(--hand-band-floor, 0px))",
    );
  });
});

describe("resolveSplitGridRows", () => {
  it("collapses only the top opponent row and keeps the bottom band", () => {
    expect(resolveSplitGridRows(defaultFlexLayout().gridBands, false)).toBe(
      "0px 1fr minmax(0,min(18%,calc(150px * var(--screen-scale, 1))))",
    );
  });
});

describe("preferencesStore flex layout actions", () => {
  beforeEach(() => {
    act(() => usePreferencesStore.getState().resetFlexLayout());
  });

  it("defaults to the zero-offset 'default' preset", () => {
    expect(usePreferencesStore.getState().flexLayout).toEqual(defaultFlexLayout());
  });

  it("flips activePreset to 'custom' on a manual band resize", () => {
    act(() => usePreferencesStore.getState().setFlexBand("top", { pct: 9, pxCap: 80 }));
    const { flexLayout } = usePreferencesStore.getState();
    expect(flexLayout.gridBands.top).toEqual({ pct: 9, pxCap: 80 });
    expect(flexLayout.activePreset).toBe("custom");
  });

  it("flips activePreset to 'custom' on a manual widget drag", () => {
    act(() => usePreferencesStore.getState().setFlexWidgetOffset("stackPanel", { dx: 10, dy: -20 }));
    const { flexLayout } = usePreferencesStore.getState();
    expect(flexLayout.widgets.stackPanel).toEqual({ dx: 10, dy: -20 });
    expect(flexLayout.activePreset).toBe("custom");
  });

  it("keys opponent-HUD offsets per table size and leaves the other size untouched", () => {
    act(() => usePreferencesStore.getState().setFlexOpponentHudOffset("multiplayer", { dx: 5, dy: 5 }));
    const { flexLayout } = usePreferencesStore.getState();
    expect(flexLayout.opponentHudByTableSize.multiplayer).toEqual({ dx: 5, dy: 5 });
    expect(flexLayout.opponentHudByTableSize.oneVsOne).toBeUndefined();
    expect(flexLayout.activePreset).toBe("custom");
  });

  it("sets the lands↔support ratio and flips to 'custom'", () => {
    act(() => usePreferencesStore.getState().setFlexLandSupportRatio(0.65));
    const { flexLayout } = usePreferencesStore.getState();
    expect(flexLayout.landSupportRatio).toBeCloseTo(0.65, 5);
    expect(flexLayout.activePreset).toBe("custom");
  });

  it("clamps the lands↔support ratio so neither column starves", () => {
    act(() => usePreferencesStore.getState().setFlexLandSupportRatio(0.95));
    expect(usePreferencesStore.getState().flexLayout.landSupportRatio).toBe(0.8);
    act(() => usePreferencesStore.getState().setFlexLandSupportRatio(0.05));
    expect(usePreferencesStore.getState().flexLayout.landSupportRatio).toBe(0.2);
  });

  it("sets a per-zone scale, clamps it to the readable range, and flips to 'custom'", () => {
    act(() => usePreferencesStore.getState().setFlexScale("stack", 1.4));
    let { flexLayout } = usePreferencesStore.getState();
    expect(flexLayout.scales?.stack).toBeCloseTo(1.4, 5);
    expect(flexLayout.activePreset).toBe("custom");
    // Over- and under-shoots clamp to [0.5, 2].
    act(() => usePreferencesStore.getState().setFlexScale("summaryTile", 5));
    act(() => usePreferencesStore.getState().setFlexScale("stack", 0.1));
    flexLayout = usePreferencesStore.getState().flexLayout;
    expect(flexLayout.scales?.summaryTile).toBe(2);
    expect(flexLayout.scales?.stack).toBe(0.5);
  });

  it("sets the middle-row cell order and flips to 'custom'", () => {
    act(() => usePreferencesStore.getState().setFlexMiddleRowOrder(["command", "lands", "support"]));
    const { flexLayout } = usePreferencesStore.getState();
    expect(flexLayout.middleRowOrder).toEqual(["command", "lands", "support"]);
    expect(flexLayout.activePreset).toBe("custom");
  });

  it("sets a cell's alignment and flips to 'custom'", () => {
    act(() => usePreferencesStore.getState().setFlexCellAlign("lands", "center"));
    const { flexLayout } = usePreferencesStore.getState();
    expect(flexLayout.cellAlign).toEqual({ lands: "center" });
    expect(flexLayout.activePreset).toBe("custom");
  });

  it("reset clears the ratio, order, and scales back to defaults", () => {
    act(() => {
      usePreferencesStore.getState().setFlexLandSupportRatio(0.7);
      usePreferencesStore.getState().setFlexScale("stack", 1.5);
      usePreferencesStore.getState().setFlexMiddleRowOrder(["command", "support", "lands"]);
      usePreferencesStore.getState().setFlexCellAlign("support", "start");
    });
    act(() => usePreferencesStore.getState().resetFlexLayout());
    const { flexLayout } = usePreferencesStore.getState();
    expect(flexLayout.landSupportRatio).toBe(0.5);
    expect(flexLayout.scales).toEqual({});
    expect(flexLayout.cellAlign).toEqual({});
    expect(flexLayout.middleRowOrder).toEqual(["lands", "support", "command"]);
    expect(flexLayout.activePreset).toBe("default");
  });

  it("applies a preset wholesale, including the opponent HUD, and sets its id", () => {
    // Seed a manual opponent-HUD offset, then apply a preset that doesn't carry one.
    act(() => usePreferencesStore.getState().setFlexOpponentHudOffset("oneVsOne", { dx: 40, dy: 0 }));
    const preset: FlexLayoutConfig = {
      gridBands: { top: { pct: 10, pxCap: 80 }, bottom: { pct: 14, pxCap: 120 } },
      widgets: {},
      opponentHudByTableSize: {},
      activePreset: "layout2",
    };
    act(() => usePreferencesStore.getState().applyFlexPreset(preset));
    const { flexLayout } = usePreferencesStore.getState();
    expect(flexLayout.activePreset).toBe("layout2");
    // Preset is authoritative: it wiped the manual opponent-HUD offset.
    expect(flexLayout.opponentHudByTableSize).toEqual({});
    expect(flexLayout.gridBands.top).toEqual({ pct: 10, pxCap: 80 });
  });

  it("deep-clones an applied preset so the constant can't be mutated through the store", () => {
    const preset: FlexLayoutConfig = {
      gridBands: { top: { pct: 10, pxCap: 80 }, bottom: { pct: 14, pxCap: 120 } },
      widgets: {},
      opponentHudByTableSize: {},
      activePreset: "layout2",
    };
    act(() => usePreferencesStore.getState().applyFlexPreset(preset));
    act(() => usePreferencesStore.getState().setFlexBand("top", { pct: 99, pxCap: 99 }));
    // The preset constant is unchanged despite the post-apply store mutation.
    expect(preset.gridBands.top).toEqual({ pct: 10, pxCap: 80 });
  });

  it("reset returns to the default preset and clears every offset", () => {
    act(() => {
      usePreferencesStore.getState().setFlexWidgetOffset("logPanel", { dx: 1, dy: 1 });
      usePreferencesStore.getState().setFlexBand("bottom", { pct: 25, pxCap: 200 });
    });
    act(() => usePreferencesStore.getState().resetFlexLayout());
    expect(usePreferencesStore.getState().flexLayout).toEqual(defaultFlexLayout());
  });
});

describe("preferencesStore v15→v16 migration", () => {
  afterEach(() => {
    localStorage.clear();
  });

  it("seeds the default flexLayout for a legacy store that lacks it", async () => {
    // A v15 blob with no flexLayout key, in the shape zustand/persist writes.
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({ state: { cardSize: "large", stackDockSide: "left" }, version: 15 }),
    );

    await act(async () => {
      await usePreferencesStore.persist.rehydrate();
    });

    const state = usePreferencesStore.getState();
    // The pre-existing field survived migration...
    expect(state.cardSize).toBe("large");
    // ...and the absent flexLayout was seeded to the default, whose desktop
    // caps now scale with the viewport while stored reference values stay unchanged.
    expect(state.flexLayout).toEqual(defaultFlexLayout());
    expect(resolveGridRows(state.flexLayout.gridBands, false)).toBe(DESKTOP_ROWS);
  });
});

describe("saved grid boundary", () => {
  let preferences = usePreferencesStore.getState();
  let stored: string | null;
  let height: PropertyDescriptor | undefined;

  function Rows() {
    const normal = useResolvedGridRows();
    const split = useResolvedSplitGridRows();
    return createElement("div", null,
      createElement("output", { "data-testid": "normal" }, normal),
      createElement("output", { "data-testid": "split" }, split),
    );
  }

  beforeEach(() => {
    preferences = usePreferencesStore.getState();
    stored = localStorage.getItem("phase-preferences");
    height = Object.getOwnPropertyDescriptor(window, "innerHeight");
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 1000 });
    act(() => usePreferencesStore.getState().resetFlexLayout());
  });

  afterEach(() => {
    cleanup();
    act(() => usePreferencesStore.setState(preferences, true));
    if (height) Object.defineProperty(window, "innerHeight", height);
    else Reflect.deleteProperty(window, "innerHeight");
    if (stored === null) localStorage.removeItem("phase-preferences");
    else localStorage.setItem("phase-preferences", stored);
  });

  async function rehydrate(flexLayout: unknown) {
    localStorage.setItem("phase-preferences", JSON.stringify({
      state: { cardSize: "large", flexLayout },
      version: usePreferencesStore.persist.getOptions().version,
    }));
    await act(async () => { await usePreferencesStore.persist.rehydrate(); });
  }

  const stock = {
    desktop: DESKTOP_ROWS,
    compact: LEGACY_COMPACT_ROWS,
    splitDesktop: "0px 1fr minmax(0,min(18%,calc(150px * var(--screen-scale, 1))))",
    splitCompact: "0px 1fr minmax(0,18%)",
  };
  const recoveredTop = {
    desktop: "minmax(0,min(12%,calc(100px * var(--screen-scale, 1)))) 1fr minmax(0,min(30%,calc(240px * var(--screen-scale, 1))))",
    compact: "minmax(0,12%) 1fr minmax(0,30%)",
    splitDesktop: "0px 1fr minmax(0,min(30%,calc(240px * var(--screen-scale, 1))))",
    splitCompact: "0px 1fr minmax(0,30%)",
  };
  const recoveredBottom = {
    ...stock,
    desktop: "minmax(0,min(8%,calc(60px * var(--screen-scale, 1)))) 1fr minmax(0,min(18%,calc(150px * var(--screen-scale, 1))))",
    compact: "minmax(0,8%) 1fr minmax(0,18%)",
  };
  const custom = {
    ...recoveredTop,
    desktop: "minmax(0,min(8%,calc(60px * var(--screen-scale, 1)))) 1fr minmax(0,min(30%,calc(240px * var(--screen-scale, 1))))",
    compact: "minmax(0,8%) 1fr minmax(0,30%)",
  };
  const malformed: [string, unknown][] = [
    ["missing", undefined], ["null", null], ["number", 12], ["string", "track"],
    ["array", []], ["array with numeric fields", Object.assign([], { pct: 8, pxCap: 60 })],
    ["empty object", {}], ["missing pct", { pxCap: 60 }], ["missing cap", { pct: 8 }],
    ["string pct", { pct: "8", pxCap: 60 }], ["string cap", { pct: 8, pxCap: "60" }],
    ["negative pct", { pct: -1, pxCap: 60 }], ["excess pct", { pct: 101, pxCap: 60 }],
    ["negative cap", { pct: 8, pxCap: -1 }],
    ["null pct", { pct: null, pxCap: 60 }], ["null cap", { pct: 8, pxCap: null }],
  ];
  const cases: { name: string; layout: unknown; rows: typeof stock }[] = [];
  for (const [name, track] of malformed) {
    cases.push(
      {
        name: `top ${name}, custom bottom`,
        layout: { gridBands: { top: track, bottom: { pct: 30, pxCap: 240 } } },
        rows: recoveredTop,
      },
      {
        name: `bottom ${name}, custom top`,
        layout: { gridBands: { top: { pct: 8, pxCap: 60 }, bottom: track } },
        rows: recoveredBottom,
      },
    );
  }
  for (const [name, container] of [
    ["missing", undefined], ["null", null], ["number", 12], ["string", "layout"],
    ["boolean", false], ["array", []],
  ] as const) {
    cases.push(
      { name: `${name} layout`, layout: container, rows: stock },
      { name: `${name} bands`, layout: { gridBands: container }, rows: stock },
    );
  }
  cases.push(
    { name: "both unreadable", layout: { gridBands: { top: null, bottom: 12 } }, rows: stock },
    {
      name: "both valid custom",
      layout: { gridBands: { top: { pct: 8, pxCap: 60 }, bottom: { pct: 30, pxCap: 240 } } },
      rows: custom,
    },
    {
      name: "both zero",
      layout: { gridBands: { top: { pct: 0, pxCap: 0 }, bottom: { pct: 0, pxCap: 0 } } },
      rows: {
        desktop: "minmax(0,min(0%,calc(0px * var(--screen-scale, 1)))) 1fr minmax(0,min(0%,calc(0px * var(--screen-scale, 1))))",
        compact: "minmax(0,0%) 1fr minmax(0,0%)",
        splitDesktop: "0px 1fr minmax(0,min(0%,calc(0px * var(--screen-scale, 1))))",
        splitCompact: "0px 1fr minmax(0,0%)",
      },
    },
    {
      name: "pct upper bound and cap lower bound",
      layout: { gridBands: { top: { pct: 100, pxCap: 0 }, bottom: { pct: 100, pxCap: 0 } } },
      rows: {
        desktop: "minmax(0,min(100%,calc(0px * var(--screen-scale, 1)))) 1fr minmax(0,min(100%,calc(0px * var(--screen-scale, 1))))",
        compact: "minmax(0,100%) 1fr minmax(0,100%)",
        splitDesktop: "0px 1fr minmax(0,min(100%,calc(0px * var(--screen-scale, 1))))",
        splitCompact: "0px 1fr minmax(0,100%)",
      },
    },
  );

  it.each(cases)("rehydrates $name before mounting both row hooks", async ({ layout, rows }) => {
    await rehydrate(layout);
    render(createElement(Rows));
    expect(screen.getByTestId("normal").textContent).toBe(rows.desktop);
    expect(screen.getByTestId("split").textContent).toBe(rows.splitDesktop);
    expect(usePreferencesStore.getState().cardSize).toBe("large");
    act(() => {
      Object.defineProperty(window, "innerHeight", { configurable: true, value: 400 });
      window.dispatchEvent(new Event("resize"));
    });
    expect(screen.getByTestId("normal").textContent).toBe(rows.compact);
    expect(screen.getByTestId("split").textContent).toBe(rows.splitCompact);
  });

  it("preserves unrelated layout fields and updates both hooks through custom/reset", async () => {
    const fields = {
      widgets: { stackPanel: { dx: 17, dy: -23 } },
      opponentHudByTableSize: { multiplayer: { dx: 4, dy: 9 } },
      landSupportRatio: 0.65,
      middleRowOrder: ["command", "lands", "support"],
      scales: { stack: 1.4 },
      cellAlign: { lands: "center" },
      activePreset: "layout2",
    };
    await rehydrate({ ...fields, gridBands: { top: null, bottom: { pct: 30, pxCap: 240 } } });
    render(createElement(Rows));
    expect(usePreferencesStore.getState().flexLayout).toMatchObject(fields);
    expect(screen.getByTestId("normal").textContent).toBe(recoveredTop.desktop);
    expect(screen.getByTestId("split").textContent).toBe(recoveredTop.splitDesktop);
    act(() => {
      usePreferencesStore.getState().setFlexBand("top", { pct: 8, pxCap: 60 });
      usePreferencesStore.getState().setFlexBand("bottom", { pct: 30, pxCap: 240 });
    });
    expect(screen.getByTestId("normal").textContent).toBe(custom.desktop);
    expect(screen.getByTestId("split").textContent).toBe(custom.splitDesktop);
    expect(usePreferencesStore.getState().flexLayout.activePreset).toBe("custom");
    act(() => usePreferencesStore.getState().resetFlexLayout());
    expect(screen.getByTestId("normal").textContent).toBe(stock.desktop);
    expect(screen.getByTestId("split").textContent).toBe(stock.splitDesktop);
    expect(usePreferencesStore.getState().flexLayout).toEqual(defaultFlexLayout());
    expect(usePreferencesStore.getState().cardSize).toBe("large");
  });

  it.each([null, undefined])("keeps recovered layout %s editable and resettable", async (layout) => {
    await rehydrate(layout);
    render(createElement(Rows));
    expect(screen.getByTestId("normal").textContent).toBe(stock.desktop);
    act(() => usePreferencesStore.getState().setFlexBand("bottom", { pct: 30, pxCap: 240 }));
    expect(screen.getByTestId("normal").textContent).toBe(recoveredTop.desktop);
    expect(screen.getByTestId("split").textContent).toBe(recoveredTop.splitDesktop);
    act(() => usePreferencesStore.getState().resetFlexLayout());
    expect(screen.getByTestId("normal").textContent).toBe(stock.desktop);
    expect(screen.getByTestId("split").textContent).toBe(stock.splitDesktop);
  });

  // JSON turns nonfinite numbers into null. These are defensive merge probes,
  // not claims about distinct values reachable through browser storage.
  it.each([
    { side: "top", field: "pct", value: Number.NaN },
    { side: "top", field: "pct", value: Infinity },
    { side: "top", field: "pct", value: -Infinity },
    { side: "top", field: "pxCap", value: Number.NaN },
    { side: "top", field: "pxCap", value: Infinity },
    { side: "top", field: "pxCap", value: -Infinity },
    { side: "bottom", field: "pct", value: Number.NaN },
    { side: "bottom", field: "pct", value: Infinity },
    { side: "bottom", field: "pct", value: -Infinity },
    { side: "bottom", field: "pxCap", value: Number.NaN },
    { side: "bottom", field: "pxCap", value: Infinity },
    { side: "bottom", field: "pxCap", value: -Infinity },
  ] as const)("defensively repairs $side.$field=$value in memory", ({ side, field, value }) => {
    const top = { pct: 8, pxCap: 60 };
    const bottom = { pct: 30, pxCap: 240 };
    const merged = usePreferencesStore.persist.getOptions().merge!({
      flexLayout: { gridBands: { top, bottom, [side]: { pct: 8, pxCap: 60, [field]: value } } },
    }, usePreferencesStore.getState());
    expect(merged.flexLayout.gridBands[side]).toEqual(defaultFlexLayout().gridBands[side]);
    expect(merged.flexLayout.gridBands[side === "top" ? "bottom" : "top"])
      .toBe(side === "top" ? bottom : top);
  });
});

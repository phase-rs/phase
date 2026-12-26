import { beforeEach, describe, expect, it, vi } from "vitest";
import { DRAFT_WORKSPACE_PREFERENCES_KEY } from "../../../constants/storage";
import {
  createDefaultDraftWorkspacePreferences,
  DRAFT_WORKSPACE_PACK_SCALE_DEFAULT,
  DRAFT_WORKSPACE_PILE_SCALE_DEFAULT,
  DRAFT_WORKSPACE_PILE_SCALE_MAX,
  DRAFT_WORKSPACE_PILE_SCALE_MIN,
  DRAFT_WORKSPACE_PILE_SCALE_STEP,
  DRAFT_WORKSPACE_PACK_SCALE_MAX,
  DRAFT_WORKSPACE_PACK_SCALE_MIN,
  DRAFT_WORKSPACE_PACK_SCALE_STEP,
  getResponsiveDraftLayout,
  loadDraftWorkspacePreferences,
  repairDraftWorkspacePreferences,
  resolveBoardOrdering,
  resolveDraftWorkspaceSideboardCollapsed,
  resolveDraftWorkspaceVisualColumnCap,
  resolveDraftPhoneBuilderLayout,
  resolveDraftWorkspaceView,
  sameBoardArrangement,
  saveDraftWorkspacePreferences,
} from "../workspace/workspacePreferences";

beforeEach(() => {
  localStorage.clear();
  vi.restoreAllMocks();
});

describe("workspace preferences", () => {
  it("tells a change to how cards are arranged from one to how they are shown", () => {
    const base = createDefaultDraftWorkspacePreferences();
    expect(sameBoardArrangement(base, {
      ...base,
      sideboardCollapsed: true,
      builderPhoneSideboardCollapsed: false,
      builderLayout: "boards",
      deck: { ...base.deck, showHeaders: !base.deck.showHeaders },
    })).toBe(true);
    for (const zone of ["deck", "sideboard"] as const) {
      for (const change of [{ sort: "type" }, { order: "name" }, { columnCount: 9 }, { rows: "two" }] as const) {
        expect(sameBoardArrangement(base, { ...base, [zone]: { ...base[zone], ...change } })).toBe(false);
      }
    }
  });

  it("repairs_malformed_preferences_field_by_field_and_clamps_dimensions", () => {
    const repaired = repairDraftWorkspacePreferences({
      schemaVersion: 3,
      explicitView: "board",
      cardPreviewMode: "invalid",
      packScale: 3,
      pileScale: 4,
      pinned: "yes",
      pinnedHeightRatio: 2,
      sideboardCollapsed: false,
      builderPhoneSideboardCollapsed: false,
      phoneDeckVisualColumnCaps: { portrait: 0, landscape: 11 },
      tabletDeckVisualColumnCaps: { portrait: 0, landscape: 16 },
      deck: {
        sort: "type",
        columnCount: 1,
        rows: "two",
        showHeaders: false,
      },
      sideboard: {
        sort: "invalid",
        columnCount: 21,
        rows: 2,
        showHeaders: true,
      },
    });

    expect(repaired).toEqual({
      schemaVersion: 5,
      explicitView: "board",
      cardPreviewMode: "none",
      packScale: 2.9,
      pileScale: 2.9,
      sideboardCollapsed: false,
      builderPhoneSideboardCollapsed: false,
      phoneDeckVisualColumnCaps: { portrait: 1, landscape: 10 },
      tabletDeckVisualColumnCaps: { portrait: 1, landscape: 10 },
      builderLayout: "rail",
      phoneBuilderLayout: "tabs",
      deck: { sort: "type", order: "cmc", columnCount: 2, rows: "two", showHeaders: false },
      sideboard: { sort: "cmc", order: "color", columnCount: 20, rows: "one", showHeaders: true },
    });
  });

  it("resolves_live_width_breakpoints", () => {
    for (const layout of ["phone-portrait", "phone-landscape", "tablet-portrait", "tablet-landscape"] as const) {
      expect(resolveDraftWorkspaceView(null, 1024, layout)).toBe("compact");
    }
    expect(resolveDraftWorkspaceView(null, 1440, "desktop")).toBe("board");
    expect(resolveDraftWorkspaceView("compact", 1440, "desktop")).toBe("board");
    expect(resolveDraftWorkspaceView("board", 390, "phone-portrait")).toBe("board");
    expect(resolveDraftWorkspaceView("compact", 390, "phone-portrait")).toBe("compact");
    expect(resolveDraftWorkspaceView("compact", 1440)).toBe("compact");
    expect(resolveDraftWorkspaceView("board", 390)).toBe("board");
  });

  it("classifies the responsive drafting layouts by viewport dimensions", () => {
    expect(getResponsiveDraftLayout(390, 844)).toBe("phone-portrait");
    expect(getResponsiveDraftLayout(844, 390)).toBe("phone-landscape");
    expect(getResponsiveDraftLayout(924, 412)).toBe("phone-landscape");
    expect(getResponsiveDraftLayout(768, 1024)).toBe("tablet-portrait");
    expect(getResponsiveDraftLayout(1024, 768)).toBe("tablet-landscape");
    expect(getResponsiveDraftLayout(1440, 900)).toBe("desktop");
  });

  it("caps_visual_column_groups_by_context_and_orientation", () => {
    const phoneCaps = { portrait: 3, landscape: 5 };
    const tabletCaps = { portrait: 10, landscape: 10 };
    expect(resolveDraftWorkspaceVisualColumnCap("phone-portrait", "draft", phoneCaps, tabletCaps)).toBe(3);
    expect(resolveDraftWorkspaceVisualColumnCap("phone-landscape", "draft", phoneCaps, tabletCaps)).toBe(5);
    expect(resolveDraftWorkspaceVisualColumnCap("phone-portrait", "builder", phoneCaps, tabletCaps)).toBe(3);
    expect(resolveDraftWorkspaceVisualColumnCap("phone-landscape", "builder", phoneCaps, tabletCaps)).toBe(5);
    expect(resolveDraftWorkspaceVisualColumnCap("tablet-portrait", "draft", phoneCaps, tabletCaps)).toBe(3);
    expect(resolveDraftWorkspaceVisualColumnCap("tablet-landscape", "draft", phoneCaps, tabletCaps)).toBe(5);
    expect(resolveDraftWorkspaceVisualColumnCap("tablet-portrait", "builder", phoneCaps, tabletCaps)).toBe(10);
    expect(resolveDraftWorkspaceVisualColumnCap("tablet-landscape", "builder", phoneCaps, tabletCaps)).toBe(10);
    expect(resolveDraftWorkspaceVisualColumnCap("desktop", "draft", phoneCaps, tabletCaps)).toBeUndefined();
  });

  it("honors_draft_phone_tablet_and_desktop_sideboard_overrides", () => {
    for (const viewportWidth of [390, 1024, 1199, 1200, 1440]) {
      expect(resolveDraftWorkspaceSideboardCollapsed(null, viewportWidth)).toBe(true);
    }
    expect(resolveDraftWorkspaceSideboardCollapsed(false, 430, "phone-portrait")).toBe(false);
    expect(resolveDraftWorkspaceSideboardCollapsed(false, 844, "phone-landscape")).toBe(false);
    expect(resolveDraftWorkspaceSideboardCollapsed(null, 430, "phone-portrait")).toBe(false);
    expect(resolveDraftWorkspaceSideboardCollapsed(null, 844, "phone-landscape")).toBe(false);
    expect(resolveDraftWorkspaceSideboardCollapsed(true, 844, "phone-landscape")).toBe(true);
    expect(resolveDraftWorkspaceSideboardCollapsed(false, 768, "tablet-portrait")).toBe(false);
    expect(resolveDraftWorkspaceSideboardCollapsed(false, 1024, "tablet-landscape")).toBe(false);
    expect(resolveDraftWorkspaceSideboardCollapsed(null, 768, "tablet-portrait")).toBe(false);
    expect(resolveDraftWorkspaceSideboardCollapsed(null, 1024, "tablet-landscape")).toBe(false);
    expect(resolveDraftWorkspaceSideboardCollapsed(false, 1440, "desktop")).toBe(false);
    expect(resolveDraftWorkspaceSideboardCollapsed(true, 1024, "tablet-landscape")).toBe(true);
    // Between games the tablet editor still opens on the submitted Deck.
    expect(resolveDraftWorkspaceSideboardCollapsed(null, 768, "tablet-portrait", "builder")).toBe(true);
    expect(resolveDraftWorkspaceSideboardCollapsed(null, 1024, "tablet-landscape", "builder")).toBe(true);
    expect(resolveDraftWorkspaceSideboardCollapsed(false, 390, "phone-portrait", "builder", false)).toBe(false);
    expect(resolveDraftWorkspaceSideboardCollapsed(false, 844, "phone-landscape", "builder", false)).toBe(false);
  });

  it("returns fresh exact defaults and repairs nested boards independently", () => {
    const first = createDefaultDraftWorkspacePreferences();
    const second = createDefaultDraftWorkspacePreferences();
    expect(first).toEqual({
      schemaVersion: 5,
      explicitView: null,
      cardPreviewMode: "none",
      packScale: DRAFT_WORKSPACE_PACK_SCALE_DEFAULT,
      pileScale: DRAFT_WORKSPACE_PILE_SCALE_DEFAULT,
      sideboardCollapsed: null,
      builderPhoneSideboardCollapsed: true,
      phoneDeckVisualColumnCaps: { portrait: 3, landscape: 5 },
      tabletDeckVisualColumnCaps: { portrait: 3, landscape: 5 },
      builderLayout: "rail",
      phoneBuilderLayout: "tabs",
      deck: { sort: "color", order: "cmc", columnCount: 7, rows: "one", showHeaders: true },
      sideboard: { sort: "color", order: "cmc", columnCount: 6, rows: "one", showHeaders: true },
    });
    expect(first.deck).not.toBe(second.deck);
    expect(first.sideboard).not.toBe(second.sideboard);

    expect(repairDraftWorkspacePreferences({
      ...first,
      deck: null,
      sideboard: { ...first.sideboard, sort: "rarity", columnCount: 9 },
    })).toMatchObject({
      deck: first.deck,
      sideboard: { sort: "rarity", columnCount: 9 },
    });
  });

  it("defaults invalid roots, versions, fractions, and non-finite values", () => {
    const defaults = createDefaultDraftWorkspacePreferences();
    for (const value of [null, [], "invalid", {}, { schemaVersion: 6 }]) {
      expect(repairDraftWorkspacePreferences(value)).toEqual(defaults);
    }
    expect(repairDraftWorkspacePreferences({
      ...defaults,
      packScale: Number.NaN,
      pileScale: Number.NaN,
      deck: { ...defaults.deck, columnCount: 3.5 },
      sideboard: { ...defaults.sideboard, columnCount: Number.POSITIVE_INFINITY },
    })).toMatchObject({
      packScale: DRAFT_WORKSPACE_PACK_SCALE_DEFAULT,
      pileScale: 1.35,
      deck: { columnCount: 7 },
      sideboard: { columnCount: 6 },
    });
  });

  it("migrates_v1_and_v2_preferences_and_repairs_v3_visual_caps_independently", () => {
    expect(repairDraftWorkspacePreferences({
      schemaVersion: 1,
      explicitView: "board",
      cardPreviewMode: "follow",
      packScale: 1.8,
      pileScale: 2.4,
      sideboardCollapsed: false,
      deck: { sort: "type", columnCount: 4, rows: "two", showHeaders: false },
      sideboard: { sort: "color", columnCount: 8, rows: "one", showHeaders: true },
    })).toEqual({
      schemaVersion: 5,
      explicitView: "board",
      cardPreviewMode: "follow",
      packScale: 1.8,
      pileScale: 2.4,
      sideboardCollapsed: false,
      builderPhoneSideboardCollapsed: true,
      phoneDeckVisualColumnCaps: { portrait: 3, landscape: 5 },
      tabletDeckVisualColumnCaps: { portrait: 3, landscape: 5 },
      builderLayout: "rail",
      phoneBuilderLayout: "tabs",
      deck: { sort: "type", order: "cmc", columnCount: 4, rows: "two", showHeaders: false },
      sideboard: { sort: "color", order: "cmc", columnCount: 8, rows: "one", showHeaders: true },
    });

    expect(repairDraftWorkspacePreferences({
      schemaVersion: 2,
      explicitView: "board",
      cardPreviewMode: "none",
      packScale: 1.65,
      sideboardCollapsed: null,
      builderPhoneSideboardCollapsed: true,
      phoneDeckVisualColumnCaps: { portrait: 2, landscape: 5 },
      deck: { sort: "cmc", columnCount: 7, rows: "one", showHeaders: true },
      sideboard: { sort: "cmc", columnCount: 6, rows: "one", showHeaders: true },
    })).toMatchObject({
      schemaVersion: 5,
      phoneDeckVisualColumnCaps: { portrait: 2, landscape: 5 },
      tabletDeckVisualColumnCaps: { portrait: 2, landscape: 5 },
    });

    const defaults = createDefaultDraftWorkspacePreferences();
    expect(repairDraftWorkspacePreferences({
      ...defaults,
      builderPhoneSideboardCollapsed: "false",
      phoneDeckVisualColumnCaps: { portrait: 2.5, landscape: 2 },
      tabletDeckVisualColumnCaps: { portrait: 2.5, landscape: 16 },
    })).toMatchObject({
      builderPhoneSideboardCollapsed: true,
      phoneDeckVisualColumnCaps: { portrait: 3, landscape: 2 },
      tabletDeckVisualColumnCaps: { portrait: 3, landscape: 10 },
    });
  });

  it("keeps a saved builder layout and repairs anything else to the Deck rail", () => {
    const defaults = createDefaultDraftWorkspacePreferences();
    expect(defaults.builderLayout).toBe("rail");
    for (const schemaVersion of [1, 2, 3, 4, 5]) {
      expect(repairDraftWorkspacePreferences({ ...defaults, schemaVersion, builderLayout: "boards" }).builderLayout)
        .toBe("boards");
    }
    expect(repairDraftWorkspacePreferences({ ...defaults, builderLayout: "columns" }).builderLayout).toBe("columns");
    for (const builderLayout of [undefined, null, "Boards", "grid", 1, true]) {
      expect(repairDraftWorkspacePreferences({ ...defaults, builderLayout }).builderLayout).toBe("rail");
    }
    // The flag adds no schema version: a current blob written before it loads as the Deck rail.
    const { builderLayout: _omitted, ...beforeTheFlag } = defaults;
    localStorage.setItem(DRAFT_WORKSPACE_PREFERENCES_KEY, JSON.stringify(beforeTheFlag));
    expect(loadDraftWorkspacePreferences()).toEqual(defaults);
    expect(saveDraftWorkspacePreferences({ ...defaults, builderLayout: "boards" })).toBe("saved");
    expect(JSON.parse(localStorage.getItem(DRAFT_WORKSPACE_PREFERENCES_KEY)!)).toEqual({ ...defaults, builderLayout: "boards" });
    expect(loadDraftWorkspacePreferences()).toEqual({ ...defaults, builderLayout: "boards" });
  });

  it("keeps a saved phone Drawer layout apart from the wide layout and repairs anything else to Tabs", () => {
    const defaults = createDefaultDraftWorkspacePreferences();
    expect(defaults.phoneBuilderLayout).toBe("tabs");
    expect(repairDraftWorkspacePreferences({ ...defaults, phoneBuilderLayout: "drawer" }))
      .toMatchObject({ phoneBuilderLayout: "drawer", builderLayout: "rail" });
    for (const phoneBuilderLayout of [undefined, null, "Drawer", "boards", 0]) {
      expect(repairDraftWorkspacePreferences({ ...defaults, phoneBuilderLayout }).phoneBuilderLayout).toBe("tabs");
    }
    expect(resolveDraftPhoneBuilderLayout("drawer", "phone-portrait", true)).toBe("drawer");
    expect(resolveDraftPhoneBuilderLayout("drawer", "phone-landscape", true)).toBe("drawer");
    for (const layout of ["tablet-portrait", "tablet-landscape", "desktop"] as const) {
      expect(resolveDraftPhoneBuilderLayout("drawer", layout, true)).toBe("tabs");
    }
    // The between-games editor keeps its own phone layout.
    expect(resolveDraftPhoneBuilderLayout("drawer", "phone-portrait", false)).toBe("tabs");
  });

  it("falls back independently when a workspace does not offer rarity", () => {
    expect(resolveBoardOrdering({ sort: "rarity", order: "name" }, false)).toEqual({ sort: "color", order: "name" });
    expect(resolveBoardOrdering({ sort: "type", order: "rarity" }, false)).toEqual({ sort: "type", order: "cmc" });
    expect(resolveBoardOrdering({ sort: "cmc", order: "rarity" }, false)).toEqual({ sort: "cmc", order: "color" });
    expect(resolveBoardOrdering({ sort: "rarity", order: "type" }, true)).toEqual({ sort: "rarity", order: "type" });
  });

  it("loads v3 board orders independently and retains the other preferences", () => {
    const defaults = createDefaultDraftWorkspacePreferences();
    const v3 = {
      ...defaults,
      schemaVersion: 3,
      explicitView: "compact",
      deck: { sort: "cmc", columnCount: 9, rows: "two", showHeaders: false },
      sideboard: { sort: "type", columnCount: 4, rows: "one", showHeaders: true },
    };
    localStorage.setItem(DRAFT_WORKSPACE_PREFERENCES_KEY, JSON.stringify(v3));
    expect(loadDraftWorkspacePreferences()).toEqual({
      ...v3,
      schemaVersion: 5,
      deck: { ...v3.deck, order: "color" },
      sideboard: { ...v3.sideboard, order: "cmc" },
    });
  });

  it("replaces only the retired default pack scale in preferences saved before schema v5", () => {
    const defaults = createDefaultDraftWorkspacePreferences();
    for (const schemaVersion of [1, 2, 3, 4]) {
      expect(repairDraftWorkspacePreferences({ ...defaults, schemaVersion, packScale: 1.65 }).packScale)
        .toBe(DRAFT_WORKSPACE_PACK_SCALE_DEFAULT);
      expect(repairDraftWorkspacePreferences({ ...defaults, schemaVersion, packScale: 1.64 }).packScale).toBe(1.64);
    }
    // A player who picks 1.65 from here on keeps it.
    expect(repairDraftWorkspacePreferences({ ...defaults, packScale: 1.65 }).packScale).toBe(1.65);
    // Schema v4 already orders its boards: only the pack scale moves.
    const v4 = {
      ...defaults,
      schemaVersion: 4,
      packScale: 1.65,
      deck: { ...defaults.deck, sort: "type", order: "name" },
    };
    expect(repairDraftWorkspacePreferences(v4)).toEqual({
      ...v4, schemaVersion: 5, packScale: DRAFT_WORKSPACE_PACK_SCALE_DEFAULT,
    });
  });

  it("repairs_pack_scale_to_inclusive_hundredths", () => {
    const defaults = createDefaultDraftWorkspacePreferences();
    expect(repairDraftWorkspacePreferences({ ...defaults, packScale: 0.39 }).packScale).toBe(0.4);
    expect(repairDraftWorkspacePreferences({ ...defaults, packScale: 2.91 }).packScale).toBe(2.9);
    expect(repairDraftWorkspacePreferences({ ...defaults, packScale: 0.734 }).packScale).toBe(0.73);
    expect(repairDraftWorkspacePreferences({ ...defaults, packScale: 0.735 }).packScale).toBe(0.74);
    expect(repairDraftWorkspacePreferences({ ...defaults, packScale: Number.POSITIVE_INFINITY }).packScale)
      .toBe(DRAFT_WORKSPACE_PACK_SCALE_DEFAULT);
    // The pile scale is its own stored number on the same clamp: a blob that
    // predates it has `undefined` here and takes the default, which is the
    // whole migration — the schema version deliberately did not move for it.
    expect(repairDraftWorkspacePreferences({ ...defaults, pileScale: 0.39 }).pileScale).toBe(0.4);
    expect(repairDraftWorkspacePreferences({ ...defaults, pileScale: 2.91 }).pileScale).toBe(2.9);
    expect(repairDraftWorkspacePreferences({ ...defaults, pileScale: 0.735 }).pileScale).toBe(0.74);
    const withoutPileScale = { ...defaults } as Record<string, unknown>;
    delete withoutPileScale.pileScale;
    expect(repairDraftWorkspacePreferences(withoutPileScale).pileScale)
      .toBe(DRAFT_WORKSPACE_PILE_SCALE_DEFAULT);
    // And the rest of a pre-`pileScale` blob survives that migration intact,
    // which a schema-version bump would have discarded.
    expect(repairDraftWorkspacePreferences({ ...withoutPileScale, packScale: 0.85 }).packScale)
      .toBe(0.85);
    // The v1 and v2 arms run the same repair, and they are the arms a stored
    // blob that predates `pileScale` is most likely to be on — a player who has
    // not opened the draft workspace since either migration.
    for (const schemaVersion of [1, 2]) {
      expect(repairDraftWorkspacePreferences({ ...withoutPileScale, schemaVersion }).pileScale)
        .toBe(DRAFT_WORKSPACE_PILE_SCALE_DEFAULT);
    }
    // The pile slider's own notch count, mirroring the pack row above: a step
    // that does not divide the range leaves the slider unable to reach its ends.
    expect((DRAFT_WORKSPACE_PILE_SCALE_MAX - DRAFT_WORKSPACE_PILE_SCALE_MIN)
      / DRAFT_WORKSPACE_PILE_SCALE_STEP).toBeCloseTo(250);
    expect((Math.round(DRAFT_WORKSPACE_PACK_SCALE_MAX * 100) - Math.round(DRAFT_WORKSPACE_PACK_SCALE_MIN * 100))
      / Math.round(DRAFT_WORKSPACE_PACK_SCALE_STEP * 100)).toBe(250);
    expect(250 + 1).toBe(251);

    expect(saveDraftWorkspacePreferences({ ...defaults, packScale: 0.85 })).toBe("saved");
    expect(loadDraftWorkspacePreferences().packScale).toBe(0.85);
  });

  it("ignores_legacy_pin_fields_without_rewriting_storage", () => {
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    localStorage.setItem(DRAFT_WORKSPACE_PREFERENCES_KEY, JSON.stringify({
      ...createDefaultDraftWorkspacePreferences(),
      pinned: true,
      pinnedHeightRatio: 0.6,
    }));
    setItem.mockClear();

    expect(loadDraftWorkspacePreferences()).toEqual(createDefaultDraftWorkspacePreferences());
    expect(setItem).not.toHaveBeenCalled();
  });

  it("defaults malformed preview modes and round-trips every valid mode", () => {
    const defaults = createDefaultDraftWorkspacePreferences();
    expect(defaults.cardPreviewMode).toBe("none");
    expect(repairDraftWorkspacePreferences({ ...defaults, cardPreviewMode: undefined }).cardPreviewMode)
      .toBe("none");
    expect(repairDraftWorkspacePreferences({ ...defaults, cardPreviewMode: "invalid" }).cardPreviewMode)
      .toBe("none");

    for (const cardPreviewMode of ["none", "follow", "side", "shift"] as const) {
      expect(saveDraftWorkspacePreferences({ ...defaults, cardPreviewMode })).toBe("saved");
      expect(loadDraftWorkspacePreferences()).toEqual({ ...defaults, cardPreviewMode });
    }
  });

  it("honors explicit responsive overrides", () => {
    expect(resolveDraftWorkspaceView("compact", 2000)).toBe("compact");
    expect(resolveDraftWorkspaceView("board", 320)).toBe("board");
    expect(resolveDraftWorkspaceSideboardCollapsed(false, 2000)).toBe(false);
    expect(resolveDraftWorkspaceSideboardCollapsed(true, 320)).toBe(true);
  });

  it("loads and saves repaired preferences without throwing on storage failures", () => {
    const defaults = createDefaultDraftWorkspacePreferences();
    localStorage.setItem(DRAFT_WORKSPACE_PREFERENCES_KEY, "not json");
    expect(loadDraftWorkspacePreferences()).toEqual(defaults);

    expect(saveDraftWorkspacePreferences({ ...defaults, explicitView: "board" })).toBe("saved");
    expect(loadDraftWorkspacePreferences().explicitView).toBe("board");

    vi.spyOn(localStorage, "getItem").mockImplementation(() => {
      throw new Error("unavailable");
    });
    expect(loadDraftWorkspacePreferences()).toEqual(defaults);
    vi.restoreAllMocks();

    vi.spyOn(localStorage, "setItem").mockImplementation(() => {
      throw new Error("quota");
    });
    expect(saveDraftWorkspacePreferences(defaults)).toBe("storage-unavailable");
  });
});

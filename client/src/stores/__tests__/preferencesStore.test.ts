import { act } from "react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { usePreferencesStore } from "../preferencesStore";
import { emptyPoolSelection } from "../../services/randomPoolSelection";

describe("preferencesStore", () => {
  it("persists a profile sleeve and viewer preference and ignores unknown gallery IDs", async () => {
    const store = usePreferencesStore;
    const initial = store.getState();
    const key = "phase-preferences";
    const previous = localStorage.getItem(key);
    try {
      expect(store.getInitialState().showOpponentsSleeves).toBe(true);
      initial.setDefaultSleeve({ pattern: "Orbit", color: "#1b183e" });
      initial.setShowOpponentsSleeves(false);
      const saved = JSON.parse(localStorage.getItem(key)!);
      expect(saved.state).toMatchObject({ defaultSleeve: { pattern: "Orbit", color: "#1b183e" }, showOpponentsSleeves: false });

      store.setState(store.getInitialState());
      localStorage.setItem(key, JSON.stringify(saved));
      await store.persist.rehydrate();
      expect(store.getState()).toMatchObject({ defaultSleeve: { pattern: "Orbit", color: "#1b183e" }, showOpponentsSleeves: false });

      expect(saved.version).toBe(45);
      localStorage.setItem(key, JSON.stringify({ version: 41, state: { defaultSleeve: "moss" } }));
      await store.persist.rehydrate();
      expect(store.getState().defaultSleeve).toEqual({ pattern: "Panel", color: "#213626" });

      const custom = "a".repeat(64);
      localStorage.setItem(key, JSON.stringify({ version: 41, state: { defaultSleeve: { custom } } }));
      await store.persist.rehydrate();
      expect(store.getState().defaultSleeve).toEqual({ pattern: "Panel", color: "#171e2a", custom });

      saved.state.defaultSleeve = "future";
      localStorage.setItem(key, JSON.stringify(saved));
      await store.persist.rehydrate();
      expect(store.getState().defaultSleeve).toBeNull();
    } finally {
      store.setState(initial);
      if (previous === null) localStorage.removeItem(key);
      else localStorage.setItem(key, previous);
    }
  });

  it.each([
    ["water_frozen_aurora", "water_moonlit_ocean_temple"],
    ["shadow_haunted_graveyard", "shadow_moon_coven_sanctum"],
    ["shadow_ruined_archway", "shadow_moon_coven_sanctum"],
    ["earth_jurassic", "earth_snowy_forest"],
    ["air_angelic_sky", "air_angelic_sky"],
    ["none", "none"],
    ["custom", "custom"],
    ["auto-wubrg", "auto-wubrg"],
  ])("migrates saved background %s to %s", (previous, expected) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      state: { boardBackground: previous },
      version: 36,
    }));
    usePreferencesStore.persist.rehydrate();
    expect(usePreferencesStore.getState().boardBackground).toBe(expected);
  });

  it("normalizes malformed v37 pool selections on migrate", () => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      state: {
        humanPoolSelection: {
          excludedGroups: "unfiled",
          excludedDecks: ["saved:a", 7],
          includedDecks: [],
        },
        aiPoolSelection: "nope",
      },
      version: 37,
    }));
    usePreferencesStore.persist.rehydrate();
    expect(usePreferencesStore.getState().humanPoolSelection).toEqual({
      excludedGroups: [],
      excludedDecks: ["saved:a"],
      includedDecks: [],
    });
    expect(usePreferencesStore.getState().aiPoolSelection).toEqual(emptyPoolSelection());
  });

  it("defaults absent pool selections to include-all", () => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      state: {},
      version: 37,
    }));
    usePreferencesStore.persist.rehydrate();
    expect(usePreferencesStore.getState().humanPoolSelection).toEqual(emptyPoolSelection());
    expect(usePreferencesStore.getState().aiPoolSelection).toEqual(emptyPoolSelection());
  });

  it("preserves v38 priority-alert choices while adding pool selections", () => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      state: {
        priorityAlertVisual: false,
        priorityAlertSound: true,
        priorityAlertTitle: false,
      },
      version: 38,
    }));
    usePreferencesStore.persist.rehydrate();
    const state = usePreferencesStore.getState();
    expect(state.priorityAlertVisual).toBe(false);
    expect(state.priorityAlertSound).toBe(true);
    expect(state.priorityAlertTitle).toBe(false);
    expect(state.humanPoolSelection).toEqual(emptyPoolSelection());
    expect(state.aiPoolSelection).toEqual(emptyPoolSelection());
  });

  describe("card animation style on memory-constrained devices", () => {
    const IPHONE_UA =
      "Mozilla/5.0 (iPhone; CPU iPhone OS 26_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Mobile/15E148 Safari/604.1";
    const DESKTOP_UA =
      "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36";
    const realUserAgent = navigator.userAgent;

    function useUserAgent(userAgent: string): void {
      Object.defineProperty(navigator, "userAgent", { value: userAgent, configurable: true });
    }

    afterEach(() => useUserAgent(realUserAgent));

    it.each([
      [IPHONE_UA, "classic"],
      [DESKTOP_UA, "webgl"],
    ] as const)("moves a v39 webgl store to the device default (%s)", (userAgent, expected) => {
      useUserAgent(userAgent);
      localStorage.setItem("phase-preferences", JSON.stringify({
        state: { cardAnimationStyle: "webgl" },
        version: 39,
      }));
      usePreferencesStore.persist.rehydrate();
      expect(usePreferencesStore.getState().cardAnimationStyle).toBe(expected);
    });

    it("keeps a phone's webgl choice made after the migration", () => {
      useUserAgent(IPHONE_UA);
      localStorage.setItem("phase-preferences", JSON.stringify({
        state: { cardAnimationStyle: "webgl", showOwnerPrintings: false },
        version: 40,
      }));
      usePreferencesStore.persist.rehydrate();
      expect(usePreferencesStore.getState()).toMatchObject({
        cardAnimationStyle: "webgl",
        showOwnerPrintings: false,
      });
    });

    it.each([
      [IPHONE_UA, "classic"],
      [DESKTOP_UA, "webgl"],
    ] as const)("resets to the device default (%s)", (userAgent, expected) => {
      useUserAgent(userAgent);
      usePreferencesStore.setState({ cardAnimationStyle: expected === "classic" ? "webgl" : "classic" });
      act(() => usePreferencesStore.getState().resetAllPreferences());
      expect(usePreferencesStore.getState().cardAnimationStyle).toBe(expected);
    });
  });

  beforeEach(() => {
    // Reset store state between tests
    act(() => {
      usePreferencesStore.setState({
        ...usePreferencesStore.getInitialState(),
        cardSize: "medium",
        hudLayout: "inline",
        followActiveOpponent: false,
        logPanelLastChoice: "closed",
        logDockSide: "right",
        boardBackground: "auto-wubrg",
        vfxQuality: "full",
        cardAnimationStyle: "webgl",
        animationSpeedMultiplier: 1.0,
        showCardPreviewFooter: true,
        draftDoubleClickConfirmPick: true,
        pacingMultipliers: { effects: 1.0, combat: 1.0, banners: 1.0 },
        priorityPassingMode: "Standard",
        experimentalTournamentsEnabled: false,
        masterVolume: 100,
        sfxVolume: 70,
        musicVolume: 40,
        sfxMuted: false,
        musicMuted: false,
        masterMuted: false,
        multiplayerBoardLayout: "auto",
        multiplayerSplitLayoutNudgeDismissed: true,
        aiSeats: [{ difficulty: "Medium", deckId: "Random" }],
        aiBracketFilter: [],
        humanPoolSelection: emptyPoolSelection(),
        aiPoolSelection: emptyPoolSelection(),
      });
    });
    localStorage.clear();
  });

  it("has correct default values", () => {
    const state = usePreferencesStore.getState();

    expect(state.cardSize).toBe("medium");
    expect(state.hudLayout).toBe("inline");
    expect(state.followActiveOpponent).toBe(false);
    expect(usePreferencesStore.getInitialState().logPanelLastChoice).toBe("open");
    expect(usePreferencesStore.getInitialState().logDockSide).toBe("right");
    expect(state.boardBackground).toBe("auto-wubrg");
    // Read the store's real initialization snapshot (the getInitialState idiom
    // used below): the shared beforeEach writes its own defaults snapshot, so a
    // getState() read here would assert that snapshot, not buildDefaultPreferences().
    expect(usePreferencesStore.getInitialState().multiplayerBoardLayout).toBe("auto");
    expect(usePreferencesStore.getInitialState().multiplayerSplitLayoutNudgeDismissed).toBe(true);
    expect(state.aiSeats).toEqual([{ difficulty: "Medium", deckId: "Random" }]);
    expect(state.priorityPassingMode).toBe("Standard");
    expect(state.experimentalTournamentsEnabled).toBe(false);
    expect(state.draftDoubleClickConfirmPick).toBe(true);
    expect(usePreferencesStore.getInitialState().cardAnimationStyle).toBe("webgl");
    expect(usePreferencesStore.getInitialState().humanPoolSelection).toEqual(emptyPoolSelection());
    expect(usePreferencesStore.getInitialState().aiPoolSelection).toEqual(emptyPoolSelection());
  });

  it("setAiSeatDifficulty updates the target seat", () => {
    act(() => {
      usePreferencesStore.getState().ensureAiSeatCount(3);
      usePreferencesStore.getState().setAiSeatDifficulty(1, "Hard");
    });

    const seats = usePreferencesStore.getState().aiSeats;
    expect(seats).toHaveLength(3);
    expect(seats[0].difficulty).toBe("Medium");
    expect(seats[1].difficulty).toBe("Hard");
  });

  it("ensureAiSeatCount seeds new seats from the first seat", () => {
    act(() => {
      usePreferencesStore.getState().setAiSeatDifficulty(0, "Hard");
      usePreferencesStore.getState().ensureAiSeatCount(3);
    });

    const seats = usePreferencesStore.getState().aiSeats;
    expect(seats.map((s) => s.difficulty)).toEqual(["Hard", "Hard", "Hard"]);
  });

  it("ensureAiSeatCount shrinks without losing leading seats", () => {
    act(() => {
      usePreferencesStore.getState().ensureAiSeatCount(4);
      usePreferencesStore.getState().setAiSeatDeckId(0, "saved:Dimir Control");
      usePreferencesStore.getState().ensureAiSeatCount(1);
    });

    const seats = usePreferencesStore.getState().aiSeats;
    expect(seats).toHaveLength(1);
    expect(seats[0].deckId).toBe("saved:Dimir Control");
  });

  it("setCardSize updates card size", () => {
    act(() => {
      usePreferencesStore.getState().setCardSize("large");
    });

    expect(usePreferencesStore.getState().cardSize).toBe("large");
  });

  it("setHudLayout updates hud layout", () => {
    act(() => {
      usePreferencesStore.getState().setHudLayout("floating");
    });

    expect(usePreferencesStore.getState().hudLayout).toBe("floating");
  });

  it("setMultiplayerBoardLayout updates multiplayer board layout", () => {
    act(() => {
      usePreferencesStore.getState().setMultiplayerBoardLayout("split");
    });

    expect(usePreferencesStore.getState().multiplayerBoardLayout).toBe("split");
  });

  it("persists the experimental tournaments navigation preference", () => {
    act(() => {
      usePreferencesStore.getState().setExperimentalTournamentsEnabled(true);
    });

    expect(usePreferencesStore.getState().experimentalTournamentsEnabled).toBe(true);
    expect(JSON.parse(localStorage.getItem("phase-preferences")!).state.experimentalTournamentsEnabled).toBe(true);
  });

  it("persists the card animation style preference", () => {
    act(() => {
      usePreferencesStore.getState().setCardAnimationStyle("classic");
    });

    expect(usePreferencesStore.getState().cardAnimationStyle).toBe("classic");
    expect(JSON.parse(localStorage.getItem("phase-preferences")!).state.cardAnimationStyle).toBe("classic");
  });

  it("updates the multiplayer split-layout nudge dismissal independently", () => {
    act(() => {
      usePreferencesStore.getState().setMultiplayerSplitLayoutNudgeDismissed(false);
    });

    expect(usePreferencesStore.getState().multiplayerSplitLayoutNudgeDismissed).toBe(false);
    expect(usePreferencesStore.getState().multiplayerBoardLayout).toBe("auto");
  });

  it("setFollowActiveOpponent updates the value", () => {
    act(() => {
      usePreferencesStore.getState().setFollowActiveOpponent(true);
    });

    expect(usePreferencesStore.getState().followActiveOpponent).toBe(true);
  });

  it("setLogPanelLastChoice updates the remembered log visibility", () => {
    act(() => {
      usePreferencesStore.getState().setLogPanelLastChoice("open");
    });

    expect(usePreferencesStore.getState().logPanelLastChoice).toBe("open");
  });

  it("persists the game-log dock side and reset restores the right dock", () => {
    act(() => {
      usePreferencesStore.getState().setLogDockSide("left");
    });

    expect(usePreferencesStore.getState().logDockSide).toBe("left");
    expect(JSON.parse(localStorage.getItem("phase-preferences")!).state.logDockSide).toBe("left");

    act(() => {
      usePreferencesStore.getState().resetAllPreferences();
    });

    expect(usePreferencesStore.getState().logDockSide).toBe("right");
  });

  it("setBoardBackground updates board background", () => {
    act(() => {
      usePreferencesStore.getState().setBoardBackground("blue");
    });

    expect(usePreferencesStore.getState().boardBackground).toBe("blue");
  });

  it("has correct default vfxQuality", () => {
    expect(usePreferencesStore.getState().vfxQuality).toBe("full");
  });

  it("has correct default animationSpeedMultiplier", () => {
    expect(usePreferencesStore.getState().animationSpeedMultiplier).toBe(1.0);
  });

  it("has correct default pacingMultipliers", () => {
    expect(usePreferencesStore.getState().pacingMultipliers).toEqual({
      effects: 1.0,
      combat: 1.0,
      banners: 1.0,
    });
  });

  it("setVfxQuality updates the value", () => {
    act(() => {
      usePreferencesStore.getState().setVfxQuality("minimal");
    });

    expect(usePreferencesStore.getState().vfxQuality).toBe("minimal");
  });

  it("keeps the card animation style independent of VFX quality", () => {
    act(() => {
      usePreferencesStore.getState().setVfxQuality("minimal");
    });

    expect(usePreferencesStore.getState().vfxQuality).toBe("minimal");
    expect(usePreferencesStore.getState().cardAnimationStyle).toBe("webgl");

    act(() => {
      usePreferencesStore.getState().setCardAnimationStyle("classic");
    });

    expect(usePreferencesStore.getState().cardAnimationStyle).toBe("classic");
    expect(usePreferencesStore.getState().vfxQuality).toBe("minimal");
  });

  it("shows the card preview footer by default and persists changes", () => {
    // Read the store's actual initialization snapshot so the shared beforeEach
    // reset cannot mask a regression in buildDefaultPreferences().
    expect(usePreferencesStore.getInitialState().showCardPreviewFooter).toBe(true);

    act(() => {
      usePreferencesStore.getState().setShowCardPreviewFooter(false);
    });

    expect(usePreferencesStore.getState().showCardPreviewFooter).toBe(false);
    const stored = JSON.parse(localStorage.getItem("phase-preferences")!);
    expect(stored.state.showCardPreviewFooter).toBe(false);
  });

  it("defaults foil effects on, persists an opt-out and normalizes malformed settings", async () => {
    const store = usePreferencesStore;
    const key = "phase-preferences";
    const previous = localStorage.getItem(key);
    const initial = store.getState();
    try {
      expect(store.getInitialState().showFoilEffects).toBe(true);
      store.getState().setShowFoilEffects(false);
      const saved = JSON.parse(localStorage.getItem(key)!);
      expect(saved.state.showFoilEffects).toBe(false);

      store.setState(store.getInitialState());
      localStorage.setItem(key, JSON.stringify(saved));
      await store.persist.rehydrate();
      expect(store.getState().showFoilEffects).toBe(false);

      for (const invalid of [undefined, "false", null, 0]) {
        localStorage.setItem(key, JSON.stringify({
          version: saved.version,
          state: { showFoilEffects: invalid, showOwnerPrintings: false },
        }));
        await store.persist.rehydrate();
        expect(store.getState().showFoilEffects).toBe(true);
        expect(store.getState().showOwnerPrintings).toBe(false);
      }
    } finally {
      store.setState(initial);
      if (previous === null) localStorage.removeItem(key);
      else localStorage.setItem(key, previous);
    }
  });

  describe("owner printing preference", () => {
    beforeEach(() => {
      act(() => usePreferencesStore.setState(usePreferencesStore.getInitialState()));
      localStorage.removeItem("phase-preferences");
    });

    afterEach(() => {
      act(() => usePreferencesStore.setState(usePreferencesStore.getInitialState()));
      localStorage.removeItem("phase-preferences");
    });

    it.each([false, true])("round-trips explicit %s through storage", async (show) => {
      act(() => usePreferencesStore.getState().setShowOwnerPrintings(show));
      expect(usePreferencesStore.getState().showOwnerPrintings).toBe(show);
      const saved = localStorage.getItem("phase-preferences")!;
      expect(JSON.parse(saved)).toMatchObject({
        state: { showOwnerPrintings: show },
      });

      act(() => usePreferencesStore.getState().setShowOwnerPrintings(!show));
      expect(usePreferencesStore.getState().showOwnerPrintings).toBe(!show);
      localStorage.setItem("phase-preferences", saved);
      await act(async () => { await usePreferencesStore.persist.rehydrate(); });
      expect(usePreferencesStore.getState().showOwnerPrintings).toBe(show);
    });

    it.each([
      { version: 39, savedChoice: {}, expected: true },
      { version: 39, savedChoice: { showOwnerPrintings: false }, expected: false },
      { version: 40, savedChoice: {}, expected: true },
      { version: 40, savedChoice: { showOwnerPrintings: false }, expected: false },
    ])("migrates v$version $savedChoice without losing sibling choices", async ({ version, savedChoice, expected }) => {
      localStorage.setItem("phase-preferences", JSON.stringify({
        state: { cardSize: "large", showCardPreviewFooter: false, ...savedChoice },
        version,
      }));

      await act(async () => { await usePreferencesStore.persist.rehydrate(); });

      expect(usePreferencesStore.getState()).toMatchObject({
        showOwnerPrintings: expected,
        cardSize: "large",
        showCardPreviewFooter: false,
      });
      expect(JSON.parse(localStorage.getItem("phase-preferences")!)).toMatchObject({
        state: {
          showOwnerPrintings: expected,
          cardSize: "large",
          showCardPreviewFooter: false,
        },
      });
    });

    it("resets an explicit off to on and rehydrates the reset value", async () => {
      act(() => usePreferencesStore.getState().setShowOwnerPrintings(false));
      expect(usePreferencesStore.getState().showOwnerPrintings).toBe(false);
      expect(JSON.parse(localStorage.getItem("phase-preferences")!).state.showOwnerPrintings).toBe(false);

      act(() => usePreferencesStore.getState().resetAllPreferences());
      expect(usePreferencesStore.getState().showOwnerPrintings).toBe(true);
      const reset = localStorage.getItem("phase-preferences")!;
      expect(JSON.parse(reset).state.showOwnerPrintings).toBe(true);

      act(() => usePreferencesStore.getState().setShowOwnerPrintings(false));
      expect(usePreferencesStore.getState().showOwnerPrintings).toBe(false);
      localStorage.setItem("phase-preferences", reset);
      await act(async () => { await usePreferencesStore.persist.rehydrate(); });
      expect(usePreferencesStore.getState().showOwnerPrintings).toBe(true);
    });
  });

  describe("Universes Beyond preference (issue #12701)", () => {
    beforeEach(() => {
      act(() => usePreferencesStore.setState(usePreferencesStore.getInitialState()));
      localStorage.removeItem("phase-preferences");
    });

    afterEach(() => {
      act(() => usePreferencesStore.setState(usePreferencesStore.getInitialState()));
      localStorage.removeItem("phase-preferences");
    });

    it("defaults to true (non-UB) and persists an explicit false opt-in through rehydration", async () => {
      expect(usePreferencesStore.getInitialState().universesBeyondBanned).toBe(true);

      act(() => usePreferencesStore.getState().setUniversesBeyondBanned(false));
      expect(usePreferencesStore.getState().universesBeyondBanned).toBe(false);
      const saved = localStorage.getItem("phase-preferences")!;
      expect(JSON.parse(saved)).toMatchObject({ state: { universesBeyondBanned: false } });

      act(() => usePreferencesStore.getState().setUniversesBeyondBanned(true));
      localStorage.setItem("phase-preferences", saved);
      await act(async () => { await usePreferencesStore.persist.rehydrate(); });
      expect(usePreferencesStore.getState().universesBeyondBanned).toBe(false);
    });

    it("migrates legacy stores to true and keeps an explicit v45 false", async () => {
      localStorage.setItem("phase-preferences", JSON.stringify({
        state: { cardSize: "large" },
        version: 43,
      }));
      await act(async () => { await usePreferencesStore.persist.rehydrate(); });
      expect(usePreferencesStore.getState().universesBeyondBanned).toBe(true);
      expect(usePreferencesStore.getState().cardSize).toBe("large");

      localStorage.setItem("phase-preferences", JSON.stringify({
        state: { universesBeyondBanned: false },
        version: 44,
      }));
      await act(async () => { await usePreferencesStore.persist.rehydrate(); });
      expect(usePreferencesStore.getState().universesBeyondBanned).toBe(true);

      localStorage.setItem("phase-preferences", JSON.stringify({
        state: { universesBeyondBanned: false },
        version: 45,
      }));
      await act(async () => { await usePreferencesStore.persist.rehydrate(); });
      expect(usePreferencesStore.getState().universesBeyondBanned).toBe(false);

      act(() => usePreferencesStore.setState(usePreferencesStore.getInitialState()));
      localStorage.setItem("phase-preferences", JSON.stringify({
        state: { universesBeyondBanned: "yes" },
        version: 45,
      }));
      await act(async () => { await usePreferencesStore.persist.rehydrate(); });
      expect(usePreferencesStore.getState().universesBeyondBanned).toBe(true);
    });
  });

  it("setAnimationSpeedMultiplier updates the value", () => {
    act(() => {
      usePreferencesStore.getState().setAnimationSpeedMultiplier(0.5);
    });

    expect(usePreferencesStore.getState().animationSpeedMultiplier).toBe(0.5);
  });

  it("setAnimationSpeedMultiplier clamps out-of-range values", () => {
    act(() => {
      usePreferencesStore.getState().setAnimationSpeedMultiplier(99);
    });
    expect(usePreferencesStore.getState().animationSpeedMultiplier).toBe(2);

    act(() => {
      usePreferencesStore.getState().setAnimationSpeedMultiplier(-5);
    });
    expect(usePreferencesStore.getState().animationSpeedMultiplier).toBe(0);
  });

  it("setPacingMultiplier updates a single category without disturbing others", () => {
    act(() => {
      usePreferencesStore.getState().setPacingMultiplier("combat", 1.75);
    });

    expect(usePreferencesStore.getState().pacingMultipliers).toEqual({
      effects: 1.0,
      combat: 1.75,
      banners: 1.0,
    });
  });

  it("setPacingMultiplier clamps to bounds", () => {
    act(() => {
      usePreferencesStore.getState().setPacingMultiplier("banners", 99);
    });
    expect(usePreferencesStore.getState().pacingMultipliers.banners).toBe(2);

    act(() => {
      usePreferencesStore.getState().setPacingMultiplier("effects", -5);
    });
    expect(usePreferencesStore.getState().pacingMultipliers.effects).toBe(0);
  });

  it("resetPacing returns animation speed and every category to 1.0", () => {
    act(() => {
      usePreferencesStore.getState().setAnimationSpeedMultiplier(0.25);
      usePreferencesStore.getState().setPacingMultiplier("combat", 1.75);
      usePreferencesStore.getState().setPacingMultiplier("banners", 0.5);
    });

    act(() => {
      usePreferencesStore.getState().resetPacing();
    });

    const state = usePreferencesStore.getState();
    expect(state.animationSpeedMultiplier).toBe(1.0);
    expect(state.pacingMultipliers).toEqual({ effects: 1.0, combat: 1.0, banners: 1.0 });
  });

  it("hydrates a v37 blob without the priority-alert fields with all three on, and reset restores them", () => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({ state: { cardSize: "large" }, version: 37 }),
    );
    act(() => usePreferencesStore.persist.rehydrate());

    const hydrated = usePreferencesStore.getState();
    expect(hydrated.cardSize).toBe("large");
    expect(hydrated.priorityAlertVisual).toBe(true);
    expect(hydrated.priorityAlertSound).toBe(true);
    expect(hydrated.priorityAlertTitle).toBe(true);

    act(() => {
      hydrated.setPriorityAlertVisual(false);
      hydrated.setPriorityAlertSound(false);
      hydrated.setPriorityAlertTitle(false);
    });
    expect(usePreferencesStore.getState().priorityAlertVisual).toBe(false);
    expect(usePreferencesStore.getState().priorityAlertSound).toBe(false);
    expect(usePreferencesStore.getState().priorityAlertTitle).toBe(false);

    act(() => usePreferencesStore.getState().resetAllPreferences());

    const reset = usePreferencesStore.getState();
    expect(reset.priorityAlertVisual).toBe(true);
    expect(reset.priorityAlertSound).toBe(true);
    expect(reset.priorityAlertTitle).toBe(true);
  });

  it("resetAllPreferences wipes everything back to defaults", () => {
    act(() => {
      usePreferencesStore.getState().setCardSize("large");
      usePreferencesStore.getState().setMasterVolume(20);
      usePreferencesStore.getState().setPacingMultiplier("combat", 1.5);
      usePreferencesStore.getState().setPriorityPassingMode("SkipLowUseWindows");
      usePreferencesStore.getState().setDraftDoubleClickConfirmPick(false);
      usePreferencesStore.getState().setCardAnimationStyle("classic");
    });

    act(() => {
      usePreferencesStore.getState().resetAllPreferences();
    });

    const state = usePreferencesStore.getState();
    expect(state.cardSize).toBe("medium");
    expect(state.masterVolume).toBe(100);
    expect(state.pacingMultipliers).toEqual({ effects: 1.0, combat: 1.0, banners: 1.0 });
    expect(state.priorityPassingMode).toBe("Standard");
    expect(state.draftDoubleClickConfirmPick).toBe(true);
    expect(state.cardAnimationStyle).toBe("webgl");
  });

  it("existing preferences are unchanged after setting animation prefs", () => {
    act(() => {
      usePreferencesStore.getState().setVfxQuality("reduced");
      usePreferencesStore.getState().setAnimationSpeedMultiplier(1.5);
    });

    const state = usePreferencesStore.getState();
    expect(state.cardSize).toBe("medium");
    expect(state.hudLayout).toBe("inline");
    expect(state.logPanelLastChoice).toBe("closed");
    expect(state.boardBackground).toBe("auto-wubrg");
  });

  it("persists to localStorage with phase-preferences key", () => {
    act(() => {
      usePreferencesStore.getState().setCardSize("small");
      usePreferencesStore.getState().setFollowActiveOpponent(true);
      usePreferencesStore.getState().setAiSeatDifficulty(0, "VeryHard");
      usePreferencesStore.getState().setDraftDoubleClickConfirmPick(false);
    });

    // Zustand persist writes to localStorage
    const stored = localStorage.getItem("phase-preferences");
    expect(stored).toBeTruthy();

    const parsed = JSON.parse(stored!);
    expect(parsed.state.cardSize).toBe("small");
    expect(parsed.state.followActiveOpponent).toBe(true);
    expect(parsed.state.aiSeats[0].difficulty).toBe("VeryHard");
    expect(parsed.state.draftDoubleClickConfirmPick).toBe(false);
  });

  it("normalizes a current-version persisted locale before consumers can use it", () => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({ state: { language: "pt-BR" }, version: 34 }),
    );

    act(() => usePreferencesStore.persist.rehydrate());

    expect(usePreferencesStore.getState().language).toBe("pt");
  });

  it("falls back from an unsupported current-version persisted locale", () => {
    // `zh-Hans` used to be this test's unsupported tag; it now resolves to the
    // shipped `zh`, so using it here asserted the opposite of the behaviour
    // under test. `zh-Hant` is genuinely unsupported — no Traditional catalog
    // ships — and must not be folded into Simplified.
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({ state: { language: "zh-Hant" }, version: 34 }),
    );

    act(() => usePreferencesStore.persist.rehydrate());

    expect(usePreferencesStore.getState().language).toBe("en");
  });

  it("normalizes a persisted Simplified Chinese tag to the shipped zh locale", () => {
    // The positive half of the case above, so "zh is supported" is asserted
    // directly rather than being implied by a membership check that a hardcoded
    // list could quietly stop covering.
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({ state: { language: "zh-Hans" }, version: 34 }),
    );

    act(() => usePreferencesStore.persist.rehydrate());

    expect(usePreferencesStore.getState().language).toBe("zh");
  });

  it("migrates pre-log-dock preferences to the prior right dock", () => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({ state: { logDockSide: "left" }, version: 32 }),
    );

    act(() => usePreferencesStore.persist.rehydrate());

    expect(usePreferencesStore.getState().logDockSide).toBe("right");
  });

  it("migrates a pre-v34 closed log default to open", () => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({ state: { logDefaultState: "closed" }, version: 33 }),
    );

    act(() => usePreferencesStore.persist.rehydrate());

    expect(usePreferencesStore.getState().logPanelLastChoice).toBe("open");
    expect(usePreferencesStore.getState()).not.toHaveProperty("logDefaultState");
  });

  it.each([undefined, "middle", 7])("resets an invalid current log-dock value (%j) to right", (logDockSide) => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({
        state: logDockSide === undefined ? {} : { logDockSide },
        version: 34,
      }),
    );

    act(() => usePreferencesStore.persist.rehydrate());

    expect(usePreferencesStore.getState().logDockSide).toBe("right");
  });

  it("migrates v1 enum animationSpeed='instant' to multiplier 0", () => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({
        state: {
          animationSpeed: "instant",
          combatPacing: "cinematic",
        },
        version: 1,
      }),
    );

    act(() => {
      usePreferencesStore.persist.rehydrate();
    });

    const state = usePreferencesStore.getState();
    // "instant" === 0 must survive the migration even though `0 || default`
    // would silently drop it.
    expect(state.animationSpeedMultiplier).toBe(0);
    expect(state.pacingMultipliers).toEqual({ effects: 1.0, combat: 1.75, banners: 1.0 });
  });

  it("migrates v2 combatPacingMultiplier into pacingMultipliers.combat", () => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({
        state: {
          animationSpeedMultiplier: 0.5,
          combatPacingMultiplier: 1.4,
        },
        version: 2,
      }),
    );

    act(() => {
      usePreferencesStore.persist.rehydrate();
    });

    const state = usePreferencesStore.getState();
    expect(state.animationSpeedMultiplier).toBe(0.5);
    expect(state.pacingMultipliers).toEqual({ effects: 1.0, combat: 1.4, banners: 1.0 });
    // The flat key must not leak through.
    expect((state as unknown as { combatPacingMultiplier?: unknown }).combatPacingMultiplier).toBeUndefined();
  });

  it("migrates legacy flat aiDifficulty/aiDeckName into aiSeats[0]", () => {
    // Simulate a v0 persisted blob (pre-multi-AI schema).
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({
        state: {
          aiDifficulty: "Hard",
          aiDeckName: "Dimir Control",
          cardSize: "large",
        },
        version: 0,
      }),
    );

    act(() => {
      usePreferencesStore.persist.rehydrate();
    });

    const state = usePreferencesStore.getState();
    expect(state.aiSeats).toEqual([{ difficulty: "Hard", deckId: "saved:Dimir Control" }]);
    expect(state.cardSize).toBe("large");
    // Legacy flat keys must not leak onto the state object.
    expect((state as unknown as { aiDifficulty?: unknown }).aiDifficulty).toBeUndefined();
    expect((state as unknown as { aiDeckName?: unknown }).aiDeckName).toBeUndefined();
  });

  it("migrates legacy AI seat deck names to catalog IDs while preserving Random", () => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({
        state: {
          aiSeats: [
            { difficulty: "Easy", deckName: "Random" },
            { difficulty: "Hard", deckName: "Dimir Control" },
          ],
        },
        version: 3,
      }),
    );

    act(() => {
      usePreferencesStore.persist.rehydrate();
    });

    expect(usePreferencesStore.getState().aiSeats).toEqual([
      { difficulty: "Easy", deckId: "Random" },
      { difficulty: "Hard", deckId: "saved:Dimir Control" },
    ]);
  });

  it("migrates v22 bare phaseStops into scoped { phase, scope: 'AllTurns' }", () => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({ state: { phaseStops: ["PreCombatMain"] }, version: 22 }),
    );

    act(() => {
      usePreferencesStore.persist.rehydrate();
    });

    expect(usePreferencesStore.getState().phaseStops).toEqual([
      { phase: "PreCombatMain", scope: "AllTurns" },
    ]);
  });

  it("migrates non-array v22 phaseStops to []", () => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({ state: { phaseStops: "garbage" }, version: 22 }),
    );

    act(() => {
      usePreferencesStore.persist.rehydrate();
    });

    expect(usePreferencesStore.getState().phaseStops).toEqual([]);
  });

  it.each([24, 25])("migrates the legacy Smart value from v%i", (version) => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({ state: { priorityPassingMode: "Smart" }, version }),
    );
    act(() => usePreferencesStore.persist.rehydrate());
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("SkipLowUseWindows");
  });

  it("safely normalizes invalid v25 priority-passing modes", () => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({ state: { priorityPassingMode: "Aggressive" }, version: 25 }),
    );
    act(() => usePreferencesStore.persist.rehydrate());
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");
  });

  it("loads a saved Auto-pass as Standard, since Auto-pass is no longer a saved mode", () => {
    const picks = usePreferencesStore.getState().priorityPassingModePicks;
    usePreferencesStore.setState({ priorityPassingMode: "FullControl" });
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({ state: { priorityPassingMode: "AutoPass", priorityPassingModePicks: 9 }, version: 43 }),
    );
    act(() => usePreferencesStore.persist.rehydrate());
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");
    expect(usePreferencesStore.getState().priorityPassingModePicks).toBe(picks);
  });

  it.each(["FullControl", "SkipLowUseWindows", "Standard"] as const)(
    "keeps a saved %s priority mode at the current version",
    (mode) => {
      localStorage.setItem(
        "phase-preferences",
        JSON.stringify({ state: { priorityPassingMode: mode }, version: 43 }),
      );
      act(() => usePreferencesStore.persist.rehydrate());
      expect(usePreferencesStore.getState().priorityPassingMode).toBe(mode);
    },
  );

  it("falls back to Standard for an unknown saved priority mode at the current version", () => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({ state: { priorityPassingMode: "Aggressive" }, version: 43 }),
    );
    act(() => usePreferencesStore.persist.rehydrate());
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");
  });

  it("gives a store saved before graveyardSort the graveyard's own order, and keeps a saved sort", () => {
    const rehydrate = (state: object, version: number) => {
      localStorage.setItem("phase-preferences", JSON.stringify({ state, version }));
      act(() => usePreferencesStore.persist.rehydrate());
    };
    act(() => usePreferencesStore.setState(usePreferencesStore.getInitialState()));
    rehydrate({ handSort: "cmc" }, 42);
    expect(usePreferencesStore.getState()).toMatchObject({ handSort: "cmc", graveyardSort: "none" });

    rehydrate({ graveyardSort: "type" }, 43);
    expect(usePreferencesStore.getState().graveyardSort).toBe("type");

    act(() => usePreferencesStore.getState().setGraveyardSort("color"));
    expect(JSON.parse(localStorage.getItem("phase-preferences")!).state.graveyardSort).toBe("color");
  });

  // --- Audio preferences ---

  it("has correct audio defaults", () => {
    const state = usePreferencesStore.getState();

    expect(state.masterVolume).toBe(100);
    expect(state.sfxVolume).toBe(70);
    expect(state.musicVolume).toBe(40);
    expect(state.sfxMuted).toBe(false);
    expect(state.musicMuted).toBe(false);
    expect(state.masterMuted).toBe(false);
  });

  it("setMasterVolume updates master volume", () => {
    act(() => {
      usePreferencesStore.getState().setMasterVolume(65);
    });

    expect(usePreferencesStore.getState().masterVolume).toBe(65);
  });

  it("setSfxVolume updates sfx volume", () => {
    act(() => {
      usePreferencesStore.getState().setSfxVolume(50);
    });

    expect(usePreferencesStore.getState().sfxVolume).toBe(50);
  });

  it("setMusicVolume updates music volume", () => {
    act(() => {
      usePreferencesStore.getState().setMusicVolume(80);
    });

    expect(usePreferencesStore.getState().musicVolume).toBe(80);
  });

  it("setSfxMuted toggles sfx mute", () => {
    act(() => {
      usePreferencesStore.getState().setSfxMuted(true);
    });

    expect(usePreferencesStore.getState().sfxMuted).toBe(true);
  });

  it("setMusicMuted toggles music mute", () => {
    act(() => {
      usePreferencesStore.getState().setMusicMuted(true);
    });

    expect(usePreferencesStore.getState().musicMuted).toBe(true);
  });

  it("setMasterMuted toggles master mute", () => {
    act(() => {
      usePreferencesStore.getState().setMasterMuted(true);
    });

    expect(usePreferencesStore.getState().masterMuted).toBe(true);
  });

  it("audio preferences persist to localStorage", () => {
    act(() => {
      usePreferencesStore.getState().setSfxVolume(30);
    });

    const stored = localStorage.getItem("phase-preferences");
    expect(stored).toBeTruthy();

    const parsed = JSON.parse(stored!);
    expect(parsed.state.sfxVolume).toBe(30);
  });

  it("audio preferences don't affect existing preferences", () => {
    act(() => {
      usePreferencesStore.getState().setSfxVolume(30);
      usePreferencesStore.getState().setMusicVolume(90);
      usePreferencesStore.getState().setSfxMuted(true);
      usePreferencesStore.getState().setMusicMuted(true);
      usePreferencesStore.getState().setMasterMuted(true);
    });

    const state = usePreferencesStore.getState();
    expect(state.cardSize).toBe("medium");
    expect(state.hudLayout).toBe("inline");
  });

  it("hydrates from pre-populated localStorage", () => {
    // Pre-populate localStorage before store reads
    const stored = {
      state: {
        cardSize: "large",
        hudLayout: "floating",
        followActiveOpponent: true,
        boardBackground: "green",
      },
      version: 0,
    };
    localStorage.setItem("phase-preferences", JSON.stringify(stored));

    // Force rehydration
    act(() => {
      usePreferencesStore.persist.rehydrate();
    });

    const state = usePreferencesStore.getState();
    expect(state.cardSize).toBe("large");
    expect(state.hudLayout).toBe("floating");
    expect(state.followActiveOpponent).toBe(true);
    // `logPanelLastChoice` is deliberately NOT asserted here: the v33→v34 migration
    // rewrites it unconditionally, so on this legacy blob it would pass whatever
    // the seed said and would measure nothing. The real default is asserted via
    // getInitialState() above, and the migration itself has its own test.
    expect(state.boardBackground).toBe("green");
  });

  it("aiBracketFilter defaults to empty (filter off)", () => {
    const state = usePreferencesStore.getState();
    expect(state.aiBracketFilter).toEqual([]);
  });

  it("setAiBracketFilter replaces the array", () => {
    act(() => {
      usePreferencesStore.getState().setAiBracketFilter([2, 4]);
    });
    expect(usePreferencesStore.getState().aiBracketFilter).toEqual([2, 4]);

    act(() => {
      usePreferencesStore.getState().setAiBracketFilter([]);
    });
    expect(usePreferencesStore.getState().aiBracketFilter).toEqual([]);
  });

  it("v6 → v7 migration defaults aiBracketFilter to empty", () => {
    // Hydrate the persist key as a v6 payload (no aiBracketFilter field).
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({
        state: {
          aiSeats: [{ difficulty: "Medium", deckId: "Random" }],
          aiArchetypeFilter: "Any",
          aiCoverageFloor: 90,
        },
        version: 6,
      }),
    );

    // Force the store to re-hydrate so the migration runs.
    usePreferencesStore.persist.rehydrate();

    expect(usePreferencesStore.getState().aiBracketFilter).toEqual([]);
  });

  it("v6 → v7 migration replaces a non-array aiBracketFilter with empty", () => {
    // The legacy payload deliberately carries an invalid bracket value.
    // The migration's `Array.isArray` guard must reject it and substitute [].
    // If the migration code path is not exercised, this assertion fails
    // because the invalid value would survive the merge.
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({
        state: {
          aiSeats: [{ difficulty: "Medium", deckId: "Random" }],
          aiArchetypeFilter: "Any",
          aiCoverageFloor: 90,
          aiBracketFilter: "garbage",
        },
        version: 6,
      }),
    );

    usePreferencesStore.persist.rehydrate();

    expect(usePreferencesStore.getState().aiBracketFilter).toEqual([]);
  });

  it("v20 → v21 migration keeps pre-existing stores on the focused layout", () => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({
        state: {
          cardSize: "large",
        },
        version: 20,
      }),
    );

    act(() => {
      usePreferencesStore.persist.rehydrate();
    });

    expect(usePreferencesStore.getState().multiplayerBoardLayout).toBe("focused");
  });

  it("v29 → v30 migration defaults draft card previews to none", () => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({
        state: { cardPreviewMode: "follow" },
        version: 29,
      }),
    );

    act(() => {
      usePreferencesStore.persist.rehydrate();
    });

    expect(usePreferencesStore.getState().draftCardPreviewMode).toBe("none");
  });

  it("v30 → v31 migration enables draft double-click confirmation", () => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({
        state: { draftCardPreviewMode: "none" },
        version: 30,
      }),
    );

    act(() => {
      usePreferencesStore.persist.rehydrate();
    });

    expect(usePreferencesStore.getState().draftDoubleClickConfirmPick).toBe(true);
  });

  it("v35 → v36 migration gives existing stores the New card animations", () => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({
        state: { cardSize: "large" },
        version: 35,
      }),
    );

    act(() => {
      usePreferencesStore.persist.rehydrate();
    });

    expect(usePreferencesStore.getState().cardSize).toBe("large");
    expect(usePreferencesStore.getState().cardAnimationStyle).toBe("webgl");
  });

  it("hydrates a stored Classic card animation style", () => {
    localStorage.setItem(
      "phase-preferences",
      JSON.stringify({
        state: { cardAnimationStyle: "classic" },
        version: 36,
      }),
    );

    act(() => {
      usePreferencesStore.persist.rehydrate();
    });

    expect(usePreferencesStore.getState().cardAnimationStyle).toBe("classic");
  });
});

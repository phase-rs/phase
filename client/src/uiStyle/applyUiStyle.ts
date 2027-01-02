import { create } from "zustand";

import { loadOptional } from "../pwa/chunkReloadHandler";
import { usePreferencesStore } from "../stores/preferencesStore";
import { DEFAULT_UI_STYLE, isArcadeStyle, type ArcadeStyle, type UiStyle } from "./uiStyle";

/** On `<html>` while a style other than the default is active. Absent for the default look. */
export const UI_STYLE_ATTRIBUTE = "data-ui-style";
/** On `<html>` while an active style may move: every style keyframe is keyed off it. */
export const UI_MOTION_ATTRIBUTE = "data-ui-motion";
/** The animation speed preference, which every length in the stylesheets is multiplied by. */
export const UI_PACE_PROPERTY = "--st-pace";

type Load = () => Promise<unknown>;

/**
 * Every caller waits for the same load. Vite waits for a stylesheet only the first
 * time it is asked for: asked again while that one is on its way, its import settles
 * at once, without the sheet. A load that rejects may be tried again.
 */
function shareLoad(load: Load): Load {
  let shared: Promise<unknown> | undefined;
  return () => shared ??= loadOptional(load).catch((error: unknown) => {
    shared = undefined;
    throw error;
  });
}

/**
 * A style overrides shared rules of equal weight, so the shared sheet has to come
 * first on the page. Each style imports it first, but the build links a chunk's own
 * stylesheet ahead of the ones it shares: asking for the shared one first puts its
 * link first, and both still load at the same time.
 */
export function stylesheetLoads(base: Load, styles: Record<ArcadeStyle, Load>): Record<ArcadeStyle, Load> {
  const loadBase = shareLoad(base);
  const afterBase = (style: Load): Load => {
    const loadStyle = shareLoad(style);
    return () => Promise.all([loadBase(), loadStyle()]);
  };
  return {
    versus: afterBase(styles.versus),
    empress: afterBase(styles.empress),
    dungeon: afterBase(styles.dungeon),
    crimson: afterBase(styles.crimson),
  };
}

/** Each style is its own chunk, so the default look never downloads one. */
const STYLESHEETS = stylesheetLoads(() => import("./styles/base.css"), {
  versus: () => import("./styles/versus"),
  empress: () => import("./styles/empress"),
  dungeon: () => import("./styles/dungeon"),
  crimson: () => import("./styles/crimson"),
});

/** Longest the app's first paint waits for a chosen style. */
const FIRST_PAINT_WAIT_MS = 1500;

/**
 * The style whose stylesheet is in place, which is what components draw for, and
 * whether it may move right now. The style trails the preference while one loads,
 * and stays behind if one can't: a style's own components are bare markup without
 * its stylesheet.
 */
export const useActiveUiStyle = create<{ style: UiStyle; moves: boolean }>(() => ({ style: DEFAULT_UI_STYLE, moves: false }));

interface MotionPreferences {
  uiStyle: UiStyle;
  vfxQuality: string;
  animationSpeedMultiplier: number;
}

/** The style layer moves only when the player's own motion settings allow it. */
export function styleMotionAllowed(prefs: MotionPreferences, reducedMotion: boolean): boolean {
  return isArcadeStyle(prefs.uiStyle)
    && !reducedMotion
    && prefs.vfxQuality !== "minimal"
    && prefs.animationSpeedMultiplier > 0;
}

/**
 * Whether the shared stylesheet and the marked style's own both apply. A finished
 * import does not say so: once the app handles `vite:preloadError`, Vite carries
 * on past a stylesheet that failed, and never asks for that file again.
 */
function stylesheetsInPlace(root: HTMLElement): boolean {
  const styles = getComputedStyle(root);
  return ["--st-shared", "--st-accent"].every((token) => styles.getPropertyValue(token).trim() !== "");
}

/**
 * Keeps `<html>` in step with the chosen style. Resolves once the first style is
 * ready, so a player who chose one doesn't see the default look flash past, but
 * never waits longer than {@link FIRST_PAINT_WAIT_MS}: a slow style arrives after
 * the app does. A stylesheet that can't load leaves the look that was there.
 */
export async function installUiStyle(
  root: HTMLElement = document.documentElement,
  stylesheets: Record<ArcadeStyle, Load> = STYLESHEETS,
): Promise<() => void> {
  const query = window.matchMedia?.("(prefers-reduced-motion: reduce)");
  let request = 0;

  const syncMotion = () => {
    const allowed = root.hasAttribute(UI_STYLE_ATTRIBUTE)
      && styleMotionAllowed(usePreferencesStore.getState(), query?.matches ?? false);
    root.toggleAttribute(UI_MOTION_ATTRIBUTE, allowed);
    if (allowed) root.style.setProperty(UI_PACE_PROPERTY, String(usePreferencesStore.getState().animationSpeedMultiplier));
    else root.style.removeProperty(UI_PACE_PROPERTY);
    if (useActiveUiStyle.getState().moves !== allowed) useActiveUiStyle.setState({ moves: allowed });
  };

  const applyStyle = async (style: UiStyle) => {
    const current = ++request;
    if (!isArcadeStyle(style)) {
      root.removeAttribute(UI_STYLE_ATTRIBUTE);
      useActiveUiStyle.setState({ style });
      syncMotion();
      return;
    }
    try {
      await stylesheets[style]();
    } catch (error) {
      console.error(`[uiStyle] could not load the "${style}" style`, error);
      return;
    }
    // A later choice made while this one loaded wins.
    if (current !== request) return;
    const previous = root.getAttribute(UI_STYLE_ATTRIBUTE);
    root.setAttribute(UI_STYLE_ATTRIBUTE, style);
    if (!stylesheetsInPlace(root)) {
      if (previous === null) root.removeAttribute(UI_STYLE_ATTRIBUTE);
      else root.setAttribute(UI_STYLE_ATTRIBUTE, previous);
      console.error(`[uiStyle] the "${style}" stylesheet is missing`);
      return;
    }
    useActiveUiStyle.setState({ style });
    syncMotion();
  };

  const unsubscribe = usePreferencesStore.subscribe((state, previous) => {
    if (state.uiStyle !== previous.uiStyle) void applyStyle(state.uiStyle);
    else syncMotion();
  });
  query?.addEventListener?.("change", syncMotion);
  let deadline: ReturnType<typeof setTimeout> | undefined;
  await Promise.race([
    applyStyle(usePreferencesStore.getState().uiStyle),
    new Promise<void>((resolve) => { deadline = setTimeout(resolve, FIRST_PAINT_WAIT_MS); }),
  ]);
  clearTimeout(deadline);

  return () => {
    request++;
    unsubscribe();
    query?.removeEventListener?.("change", syncMotion);
  };
}

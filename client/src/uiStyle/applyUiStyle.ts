import { create } from "zustand";

import { usePreferencesStore } from "../stores/preferencesStore";
import { DEFAULT_UI_STYLE, isArcadeStyle, type ArcadeStyle, type UiStyle } from "./uiStyle";

/** On `<html>` while a style other than the default is active. Absent for the default look. */
export const UI_STYLE_ATTRIBUTE = "data-ui-style";
/** On `<html>` while an active style may move: every style keyframe is keyed off it. */
export const UI_MOTION_ATTRIBUTE = "data-ui-motion";

/** Each style is its own chunk, so the default look never downloads one. */
const STYLESHEETS: Record<ArcadeStyle, () => Promise<unknown>> = {
  versus: () => import("./styles/versus"),
  empress: () => import("./styles/empress"),
  dungeon: () => import("./styles/dungeon"),
  crimson: () => import("./styles/crimson"),
};

/**
 * The style whose stylesheet is in place, which is what components draw for. It
 * trails the preference while a style loads, and stays behind if one can't:
 * a style's own components are bare markup without its stylesheet.
 */
export const useActiveUiStyle = create<{ style: UiStyle }>(() => ({ style: DEFAULT_UI_STYLE }));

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
 * Keeps `<html>` in step with the chosen style. Resolves once the first style
 * is ready, so a player who chose one never sees the default look flash past;
 * a stylesheet that fails to load leaves the look that was there in place.
 */
export async function installUiStyle(
  root: HTMLElement = document.documentElement,
  stylesheets: Record<ArcadeStyle, () => Promise<unknown>> = STYLESHEETS,
): Promise<() => void> {
  const query = window.matchMedia?.("(prefers-reduced-motion: reduce)");
  let request = 0;

  const syncMotion = () => {
    const allowed = root.hasAttribute(UI_STYLE_ATTRIBUTE)
      && styleMotionAllowed(usePreferencesStore.getState(), query?.matches ?? false);
    root.toggleAttribute(UI_MOTION_ATTRIBUTE, allowed);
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
    root.setAttribute(UI_STYLE_ATTRIBUTE, style);
    useActiveUiStyle.setState({ style });
    syncMotion();
  };

  const unsubscribe = usePreferencesStore.subscribe((state, previous) => {
    if (state.uiStyle !== previous.uiStyle) void applyStyle(state.uiStyle);
    else syncMotion();
  });
  query?.addEventListener?.("change", syncMotion);
  await applyStyle(usePreferencesStore.getState().uiStyle);

  return () => {
    request++;
    unsubscribe();
    query?.removeEventListener?.("change", syncMotion);
  };
}

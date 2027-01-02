/**
 * The interface styles a player can choose in Settings → Visual.
 *
 * `classic` is the app's own look and the default. It is the absence of a
 * style: no attribute on `<html>`, no stylesheet, no extra layer. Every other
 * style is a skin keyed off `html[data-ui-style]`, loaded only when chosen.
 */
export const UI_STYLES = ["classic", "versus", "empress", "dungeon", "crimson"] as const;

export type UiStyle = (typeof UI_STYLES)[number];
export type ArcadeStyle = Exclude<UiStyle, "classic">;

export const DEFAULT_UI_STYLE: UiStyle = "classic";

/** Reads a persisted value, which is external input: anything unknown is the default look. */
export function normalizeUiStyle(value: unknown): UiStyle {
  return UI_STYLES.find((style) => style === value) ?? DEFAULT_UI_STYLE;
}

export function isArcadeStyle(style: UiStyle): style is ArcadeStyle {
  return style !== "classic";
}

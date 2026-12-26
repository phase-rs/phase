export const GAME_DIALOG_SELECTOR = 'dialog, [role="dialog"], [role="alertdialog"]';
export const LOG_OPTIONS_ID = "game-log-options";
const LOG_FOCUS = `[data-game-log-panel], #${LOG_OPTIONS_ID}`;

function keyboardTarget(origin: EventTarget | null): Element | null {
  return origin instanceof Element ? origin : document.activeElement;
}

export function gameKeyboardBoundary(event: KeyboardEvent): boolean {
  return readingSurfaceOwnsKeyboard(event.target);
}

/** The docked log and its portaled options own their keyboard shortcuts. */
export function readingSurfaceOwnsKeyboard(origin: EventTarget | null): boolean {
  return keyboardTarget(origin)?.closest(LOG_FOCUS) != null;
}

export function isLogPreviewOwner(target: EventTarget | null, previewOwner: string | null): boolean {
  return previewOwner !== null
    && keyboardTarget(target)?.closest<HTMLElement>("[data-log-preview-owner]")?.dataset.logPreviewOwner === previewOwner;
}

/** A focused log card link can still operate the preview it opened. */
export function previewShortcutAllowed(event: KeyboardEvent, previewOwner: string | null): boolean {
  return !readingSurfaceOwnsKeyboard(event.target) || isLogPreviewOwner(event.target, previewOwner);
}

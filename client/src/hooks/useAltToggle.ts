import { useEffect } from "react";

import { useUiStore } from "../stores/uiStore";

/**
 * Toggles uiStore.altHeld on Alt key press.
 * macOS fires instant synthetic keyup for Option key (~0.8ms after keydown),
 * making hold-to-show impossible — press-to-toggle instead.
 * An Alt press the window loses focus under (Alt+Tab) was not for the page, so
 * its toggle is taken back.
 *
 * Shared between GamePage and DeckBuilderPage for the parsed-abilities preview.
 */
export function useAltToggle(): void {
  useEffect(() => {
    let pressed = false;
    function toggle() {
      const store = useUiStore.getState();
      store.setAltHeld(!store.altHeld);
    }
    function onAltToggle(e: KeyboardEvent) {
      if (e.key === "Alt" && !e.repeat) {
        e.preventDefault();
        pressed = true;
        toggle();
      }
    }
    function onAltRelease(e: KeyboardEvent) {
      if (e.key === "Alt") pressed = false;
    }
    function onBlur() {
      if (pressed) toggle();
      pressed = false;
    }
    window.addEventListener("keydown", onAltToggle, true);
    window.addEventListener("keyup", onAltRelease, true);
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("keydown", onAltToggle, true);
      window.removeEventListener("keyup", onAltRelease, true);
      window.removeEventListener("blur", onBlur);
    };
  }, []);
}

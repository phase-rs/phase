import { useEffect, useRef } from "react";

import { usePreferencesStore } from "../stores/preferencesStore";
import { spawnFx } from "./spawnFx";

const PRESSABLE = 'button, a[href], [role="button"], [role="tab"], [role="radio"], [role="option"], select, summary';

/** The style's burst where a control is pressed, by pointer or keyboard. */
export function SelectFx() {
  const layerRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const burst = (x: number, y: number) => {
      const layer = layerRef.current;
      if (!layer) return;
      const pace = usePreferencesStore.getState().animationSpeedMultiplier;
      spawnFx(layer, "select", { pieces: 8, vars: { "--x": `${x}px`, "--y": `${y}px` }, lifeMs: 420 * pace });
    };
    const pressable = (target: EventTarget | null) => {
      const control = target instanceof Element ? target.closest<HTMLElement>(PRESSABLE) : null;
      return control && !control.matches(':disabled, [aria-disabled="true"]') ? control : null;
    };
    const onPointerDown = (event: PointerEvent) => {
      if (event.button === 0 && pressable(event.target)) burst(event.clientX, event.clientY);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.repeat || (event.key !== "Enter" && event.key !== " ")) return;
      const control = pressable(event.target);
      if (!control) return;
      const rect = control.getBoundingClientRect();
      burst(rect.left + rect.width / 2, rect.top + rect.height / 2);
    };
    // Capture: a control that stops its own event is still a press.
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, []);

  return <div ref={layerRef} className="fx-layer fx-layer--select" aria-hidden="true" />;
}

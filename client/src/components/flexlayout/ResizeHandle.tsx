import { useEffect, useRef, useState } from "react";

import { usePreferencesStore, type FlexScaleKey } from "../../stores/preferencesStore.ts";

/** Pixels of diagonal drag per +1.0 of scale. Lower = more sensitive. */
const SENSITIVITY_PX = 180;
/** Within this of 1.0, the scale magnetically snaps back to the default size. */
const SNAP_SCALE = 0.06;

/**
 * A corner resize grip that scales a widget by dragging — direct manipulation in
 * place of an abstract stepper. It only nudges the stored `scales[scaleKey]`
 * multiplier (the store clamps it); each consumer decides how that multiplier is
 * applied (a box `transform`, the stack's card size, the summary-pill size), so
 * one handle serves them all. Delta-based, so it needs no host measurement.
 */
export function ResizeHandle({
  scaleKey,
  corner = "br",
}: {
  scaleKey: FlexScaleKey;
  corner?: "br" | "bl";
}) {
  const setFlexScale = usePreferencesStore((s) => s.setFlexScale);
  const start = useRef<{ x: number; y: number; scale: number; pointerId: number } | null>(null);
  // Live scale shown in a readout badge while dragging (null = not dragging).
  const [liveScale, setLiveScale] = useState<number | null>(null);

  const gripRef = useRef<HTMLDivElement>(null);

  // The press is handled by a native listener on the grip, not by `onPointerDown`.
  // The widget around it is draggable, and Framer starts that drag from a native
  // listener of its own, which has already run by the time React dispatches a
  // synthetic event. Only stopping the native event keeps the widget still.
  useEffect(() => {
    const grip = gripRef.current;
    if (!grip) return;
    const press = (e: PointerEvent) => {
      e.stopPropagation();
      // Only the primary button (a finger or pen contact reports it too) starts or takes over a drag.
      if (e.button > 0) return;
      (e.target as HTMLElement).setPointerCapture?.(e.pointerId);
      const scale = usePreferencesStore.getState().flexLayout.scales?.[scaleKey] ?? 1;
      start.current = { x: e.clientX, y: e.clientY, scale, pointerId: e.pointerId };
      setLiveScale(scale);
    };
    grip.addEventListener("pointerdown", press);
    return () => grip.removeEventListener("pointerdown", press);
  }, [scaleKey]);

  const handlePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const s = start.current;
    if (s?.pointerId !== e.pointerId) return;
    // Releasing the primary button while another is held arrives as a move, not a release: it ends the drag too.
    if (e.buttons !== 0 && !(e.buttons & 1)) {
      handlePointerUp(e);
      return;
    }
    const dx = e.clientX - s.x;
    const dy = e.clientY - s.y;
    // Growing = dragging away from the widget: down-right for "br", down-left for "bl".
    const delta = (corner === "bl" ? -dx : dx) + dy;
    // Magnetic snap to the default size when close to it.
    const raw = s.scale + delta / SENSITIVITY_PX;
    const next = Math.abs(raw - 1) < SNAP_SCALE ? 1 : raw;
    setFlexScale(scaleKey, next);
    setLiveScale(usePreferencesStore.getState().flexLayout.scales?.[scaleKey] ?? 1);
  };

  // Only the pointer that owns the drag (the latest press) moves or ends it: another finger or pen on the same grip
  // that lifts, or is cancelled, leaves the drag running.
  const handlePointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    if (start.current?.pointerId !== e.pointerId) return;
    start.current = null;
    setLiveScale(null);
    (e.target as HTMLElement).releasePointerCapture?.(e.pointerId);
  };

  // Keep the rail's full hit box inside its legal drag rectangle, even when
  // scaled. Align the mark to the corner so its visible position is unchanged.
  const placement = scaleKey === "actionRail" && corner === "bl"
    ? "bottom-0 left-0 items-end justify-start cursor-nesw-resize"
    : corner === "bl"
      ? "-bottom-2 -left-2 items-center justify-center cursor-nesw-resize"
      : "-bottom-2 -right-2 items-center justify-center cursor-nwse-resize";

  return (
    // Large TRANSPARENT hit target for touch (~36px); the visible grip is the
    // smaller inner span. Decoupling the two keeps the grip compact while the
    // finger target stays comfortable on mobile.
    <div
      ref={gripRef}
      role="slider"
      aria-label="Resize"
      onPointerMove={handlePointerMove}
      onPointerUp={handlePointerUp}
      // A cancelled pointer (touch taken over by a scroll or system gesture)
      // ends the drag exactly as a release does; otherwise the next move over
      // the grip would keep resizing from the stale start.
      onPointerCancel={handlePointerUp}
      // Capture can be lost with neither of those; a no-op after them.
      onLostPointerCapture={handlePointerUp}
      className={`pointer-events-auto absolute z-50 flex h-9 w-9 touch-none ${placement}`}
    >
      {liveScale != null && (
        // Live size readout (i18n-free percentage); turns green exactly at the
        // default size (100%) — the "you're home" signal, no text to localize.
        <span
          className={`pointer-events-none absolute bottom-full mb-0.5 whitespace-nowrap rounded px-1.5 py-0.5 text-[10px] font-black tabular-nums shadow ${
            liveScale === 1 ? "bg-emerald-400 text-emerald-950" : "bg-slate-900/95 text-sky-200 ring-1 ring-sky-400/40"
          } ${corner === "bl" ? "left-0" : "right-0"}`}
        >
          {`${Math.round(liveScale * 100)}%`}
        </span>
      )}
      <span
        aria-hidden
        className="flex h-5 w-5 items-center justify-center rounded bg-sky-400 text-[11px] leading-none text-slate-950 shadow-[0_0_8px_2px_rgba(56,189,248,0.6)]"
      >
        ⤡
      </span>
    </div>
  );
}

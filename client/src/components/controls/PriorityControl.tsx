import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";

import type { PriorityPassingMode } from "../../adapter/types.ts";
import { PRIORITY_MODE_ICONS } from "./priorityModeIcons.tsx";
import {
  PRIORITY_PASSING_MODES,
  usePreferencesStore,
} from "../../stores/preferencesStore.ts";

/** Selected-segment look per mode. Full Control keeps the amber "you are holding
 *  every window" cue the old Control button carried; the rest share one accent. */
function segmentClass(mode: PriorityPassingMode, selected: boolean): string {
  if (!selected) {
    return "text-slate-300 hover:bg-white/10 hover:text-white";
  }
  return mode === "FullControl"
    ? "bg-amber-950/80 text-amber-100 ring-1 ring-inset ring-amber-300/45"
    : "bg-indigo-900/70 text-white ring-1 ring-inset ring-indigo-300/45";
}

/** A 44px touch target without drawing anything larger: the button's own
 *  pseudo-element carries the extra hit area. A lone row grows 6px above and
 *  below; the two rows of a narrow control grow only outward, so neither row
 *  takes the other's taps. Segments are already wider than 44px. */
function segmentHitArea(index: number): string {
  const narrow = index < 2 ? "@max-[14rem]:after:-top-3 @max-[14rem]:after:bottom-0" : "@max-[14rem]:after:-bottom-3 @max-[14rem]:after:top-0";
  return `relative after:absolute after:content-[''] @min-[14rem]:after:-inset-y-1.5 after:inset-x-0 ${narrow}`;
}

/** Enter and Space belong to the focused segment: without this they would also
 *  reach the global shortcuts and pass priority or arm an auto-pass session. */
function keepActivationKeys(event: KeyboardEvent<HTMLElement>): void {
  if (event.key === " " || event.key === "Enter") event.stopPropagation();
}

/**
 * The four-way Priority control: Full Control, Standard, Skip low-use windows
 * and Auto-pass, with what each does behind an info button.
 *
 * The selection is the persisted `priorityPassingMode` preference — the same
 * value the engine is told through `SetPriorityPassingMode` and the Settings
 * checkbox edits — so there is no separate local flag to drift from it. All four
 * modes sit inline. The explanations stay off the page until asked for: hover
 * or focus the info button, or tap it (touch screens have no hover) to keep
 * them open. The selected mode's text stays available to screen readers.
 * Auto-pass here is a standing mode, distinct from the `SetAutoPass` sessions
 * the Enter shortcut arms.
 */
export function PriorityControl({ className }: { className?: string } = {}) {
  const { t } = useTranslation("game");
  const descriptionId = useId();
  const mode = usePreferencesStore((s) => s.priorityPassingMode);
  const setMode = usePreferencesStore((s) => s.setPriorityPassingMode);
  const [hovered, setHovered] = useState(false);
  const [pinned, setPinned] = useState(false);
  const infoRef = useRef<HTMLDivElement>(null);
  const panelId = useId();
  const open = hovered || pinned;

  useEffect(() => {
    if (!open) return;
    const dismiss = () => {
      setHovered(false);
      setPinned(false);
    };
    const outside = (event: PointerEvent) => {
      if (event.target instanceof Node && !infoRef.current?.contains(event.target)) dismiss();
    };
    // Captured so Escape closes the explanations before it cancels a game action.
    const escape = (event: globalThis.KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.stopPropagation();
      dismiss();
    };
    document.addEventListener("pointerdown", outside, true);
    window.addEventListener("keydown", escape, true);
    return () => {
      document.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("keydown", escape, true);
    };
  }, [open]);

  return (
    <div
      data-testid="priority-control"
      className={`@container pointer-events-auto relative flex items-center rounded-[14px] border border-white/10 bg-slate-950/82 p-1.5 ${className ?? "w-full"}`}
    >
      <div
        role="group"
        aria-label={t("priorityControl.label")}
        aria-describedby={descriptionId}
        onKeyDown={keepActivationKeys}
        className="grid min-w-0 flex-1 grid-cols-2 gap-0.5 @min-[14rem]:grid-cols-4 rounded-[10px] border border-white/10 bg-black/30 p-[3px]"
      >
        {PRIORITY_PASSING_MODES.map((option, index) => {
          const Icon = PRIORITY_MODE_ICONS[option];
          const label = t(`priorityControl.${option}`);
          return (
          <button
            key={option}
            type="button"
            aria-pressed={option === mode}
            aria-label={label}
            title={label}
            onClick={() => setMode(option)}
            className={`min-h-8 min-w-0 rounded-[7px] px-0.5 py-1 text-[10px] font-semibold leading-tight break-words transition-colors duration-150 lg:text-[11px] ${segmentHitArea(index)} ${segmentClass(option, option === mode)}`}
          >
            {/* Where the segments wrap to two rows (tablet portrait and
                narrower) the labels are too tight, so each segment shows its
                glyph. The narrowed desktop panel (`tight-rail`) wraps in
                landscape too, where its two columns are wide enough for the
                text; portrait keeps the glyphs. */}
            <span className="@max-[14rem]:hidden landscape:tight-rail:@max-[14rem]:inline">{label}</span>
            <Icon className="mx-auto hidden h-4 w-4 @max-[14rem]:block landscape:tight-rail:@max-[14rem]:hidden" />
          </button>
          );
        })}
      </div>
      <p id={descriptionId} aria-live="polite" className="sr-only">
        {t(`priorityControl.description.${mode}`)}
      </p>
      <div
        ref={infoRef}
        className="contents"
        onPointerEnter={(event) => { if (event.pointerType !== "touch") setHovered(true); }}
        onPointerLeave={() => setHovered(false)}
        onKeyDown={keepActivationKeys}
      >
        <button
          type="button"
          aria-label={t("priorityControl.info")}
          aria-expanded={open}
          aria-controls={open ? panelId : undefined}
          onClick={() => {
            setPinned((previous) => !previous);
            setHovered(false);
          }}
          onFocus={(event) => { if (event.currentTarget.matches(":focus-visible")) setHovered(true); }}
          onBlur={() => setHovered(false)}
          className="absolute -right-1.5 -top-1.5 z-10 flex h-4 w-4 items-center justify-center rounded-full border border-white/30 bg-slate-950 font-serif text-[10px] font-bold italic leading-none text-slate-300 hover:bg-slate-800 hover:text-white after:absolute after:-right-7 after:top-0 after:bottom-0 after:left-0 after:content-[''] focus-visible:outline-2 focus-visible:outline-cyan-300"
        >
          i
        </button>
        {open && (
          // The padding bridges the gap, so the pointer can reach the panel.
          <div id={panelId} data-testid="priority-control-info" className="absolute inset-x-0 bottom-full z-50 pb-1">
            <dl className="m-0 grid gap-1.5 rounded-[14px] border border-white/15 bg-slate-950 p-3 text-[11px] leading-snug shadow-xl">
              {PRIORITY_PASSING_MODES.map((option) => (
                <div key={option}>
                  <dt className={`font-bold ${option === mode ? "text-cyan-200" : "text-white"}`}>
                    {t(`priorityControl.${option}`)}
                  </dt>
                  <dd className="m-0 text-slate-300">{t(`priorityControl.description.${option}`)}</dd>
                </div>
              ))}
            </dl>
          </div>
        )}
      </div>
    </div>
  );
}

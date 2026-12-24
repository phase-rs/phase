import type { ComponentType, ReactNode } from "react";

import type { PriorityPassingMode } from "../../adapter/types.ts";

/**
 * Glyphs for the four priority-mode segments, shown instead of the labels when
 * the control is too narrow for whole words. Hand-written SVG on a 24-unit grid
 * stroked with `currentColor`, like `phaseIcons.tsx`: the segment's text color
 * carries selection and hover. Decorative (`aria-hidden`); the button keeps its
 * label as its accessible name.
 */
function Glyph({ className, children }: { className?: string; children: ReactNode }) {
  return (
    <svg
      aria-hidden
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={2}
      strokeLinecap="round"
      strokeLinejoin="round"
      className={className}
    >
      {children}
    </svg>
  );
}

/** Full control: an open hand held up to stop. */
function HandStop({ className }: { className?: string }) {
  return (
    <Glyph className={className}>
      <path d="M8 13V5.5a1.5 1.5 0 0 1 3 0V12" />
      <path d="M11 11.5V4a1.5 1.5 0 0 1 3 0v7.5" />
      <path d="M14 11V5.5a1.5 1.5 0 0 1 3 0V12" />
      <path d="M17 11.5a1.5 1.5 0 0 1 3 0V16a6 6 0 0 1-6 6h-2a6 6 0 0 1-4.6-2.2L5 15.5a1.6 1.6 0 0 1 2.4-2.1L8 14" />
    </Glyph>
  );
}

/** Normal: play. */
function Play({ className }: { className?: string }) {
  return (
    <Glyph className={className}>
      <path d="M7 5l12 7-12 7z" />
    </Glyph>
  );
}

/** Fewer stops: skip forward. */
function SkipForward({ className }: { className?: string }) {
  return (
    <Glyph className={className}>
      <path d="M5 5l9 7-9 7z" />
      <path d="M18 5v14" />
    </Glyph>
  );
}

/** Auto-pass: chevrons running ahead. */
function ChevronsRight({ className }: { className?: string }) {
  return (
    <Glyph className={className}>
      <path d="M6 6l6 6-6 6" />
      <path d="M13 6l6 6-6 6" />
    </Glyph>
  );
}

export const PRIORITY_MODE_ICONS: Record<PriorityPassingMode, ComponentType<{ className?: string }>> = {
  FullControl: HandStop,
  Standard: Play,
  SkipLowUseWindows: SkipForward,
  AutoPass: ChevronsRight,
};

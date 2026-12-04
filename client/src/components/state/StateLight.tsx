import { useRef } from "react";
import type { CSSProperties } from "react";

import type { Act, LightSide, LightTone } from "../../viewmodel/stateDisplay.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";

interface StateLightProps {
  /** The wash to show, or `null` when nothing is lit. The element stays
   *  mounted so the wash can fade its opacity out instead of vanishing. */
  tone: LightTone | null;
  /** Which half of the table is lit. Derived from `act` unless a split pane
   *  needs a fixed bottom glow inside its own box. */
  side?: LightSide;
  act?: Act;
  className?: string;
}

const TONE_COLOR: Record<LightTone, string> = {
  emerald: "#10b981",
  rose: "#f43f5e",
  amber: "#f59e0b",
};

/**
 * One radial table wash from the mock-up's `.light` rule. Purely decorative:
 * `pointer-events-none`, `aria-hidden`, and no state.
 *
 * The element is never conditionally mounted: clearing the light sets
 * `data-state-lit="false"`, which fades out over 0.35s while the last tone and
 * geometry stay for the transition. Every tone fades in with the mock-up's
 * subtle strength; which tone appears at all, and when, is the display's
 * business (`seatAttentionTone` and the shared priority pause).
 */
export function StateLight({ tone, side, act = "me", className = "" }: StateLightProps) {
  const resolvedSide = side ?? (act === "them" ? "top" : act === "both" ? "both" : "bottom");
  // Independent opacity transitions: changing actor must not recolor or move
  // the outgoing wash while it is still visible.
  return (["rose", "emerald", "amber"] as const).map((color) => (
    <ToneWash key={color} tone={color} lit={tone === color && resolvedSide !== "none"}
      side={resolvedSide} act={act} className={className} />
  ));
}

function ToneWash({ tone, lit, side, act, className }: {
  tone: LightTone; lit: boolean; side: LightSide; act: Act; className: string;
}) {
  const lastShown = useRef({ side, act });
  const pace = usePreferencesStore(s => s.animationSpeedMultiplier);
  if (lit) lastShown.current = { side, act };
  const shown = lastShown.current;

  return (
    <div
      aria-hidden
      className={`state-light pointer-events-none ${className}`}
      data-state-act={shown.act}
      data-state-lit={lit ? "true" : "false"}
      data-state-tone={tone}
      data-state-side={shown.side}
      style={{
        "--state-who": TONE_COLOR[tone],
        transitionDuration: `${(lit ? 900 : 350) * pace}ms, ${550 * pace}ms, ${400 * pace}ms`,
        animationDelay: `${900 * pace}ms`,
        animationDuration: `${2400 * pace}ms`,
        animationIterationCount: pace > 0 ? undefined : 0,
      } as CSSProperties}
    />
  );
}

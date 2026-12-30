import { useTranslation } from "react-i18next";

import type { DeckColorDistributionEntry } from "../../services/deckCompatibility";
import { ColorDistribution } from "../deck-builder/ColorDistribution";

// ── Types ───────────────────────────────────────────────────────────────

interface ManaCurveProps {
  /**
   * The engine's nonland counts by mana value 0, 1, 2, 3, 4, 5 and 6+
   * (`DraftWorkspaceDeckStatistics.curve`), or `null` while unavailable.
   */
  curve: readonly number[] | null;
  /**
   * Optional engine-computed signed curve deltas (`DraftPickPreviewImpact.curve_deltas`)
   * when previewing candidate pick(s) before committing. Positive deltas render
   * as an emerald addition segment; negative deltas render as a rose removal segment.
   */
  previewDeltas?: readonly number[] | null;
  /** Shown in place of the meters while `curve` is unavailable. */
  unavailableLabel: string;
  colorDistribution: readonly DeckColorDistributionEntry[];
  /**
   * Compact is a presentation-only variant for space-constrained summaries.
   * It deliberately retains the curve's meter semantics and translated title.
   * Tiny keeps only the bars (the title for assistive technology alone), for
   * a one-line summary such as a closed drawer.
   */
  presentation?: "default" | "compact" | "tiny";
}

// ── Constants ───────────────────────────────────────────────────────────

const CMC_BUCKETS = ["0", "1", "2", "3", "4", "5", "6+"] as const;
const MAX_BAR_HEIGHT = 100;
const DEFAULT_CURVE_HEIGHT = MAX_BAR_HEIGHT + 24;
// Compact mode still shows the count and bucket for every meter. 52px gives
// those labels a readable line above and below a shorter landscape bar.
const COMPACT_CURVE_HEIGHT = 52;
const COMPACT_MAX_BAR_HEIGHT = 24;
const TINY_CURVE_HEIGHT = 20;

// ── Component ───────────────────────────────────────────────────────────

export function ManaCurve({
  curve,
  previewDeltas = null,
  unavailableLabel,
  colorDistribution,
  presentation = "default",
}: ManaCurveProps) {
  const { t } = useTranslation("draft");
  const tiny = presentation === "tiny";
  const compact = presentation === "compact" || tiny;
  const maxBarHeight = tiny ? TINY_CURVE_HEIGHT : compact ? COMPACT_MAX_BAR_HEIGHT : MAX_BAR_HEIGHT;
  const counts = CMC_BUCKETS.map((label, index) => {
    const count = curve?.[index] ?? 0;
    const delta = previewDeltas?.[index] ?? 0;
    return { label, count, delta };
  });

  const maxCount = Math.max(1, ...counts.map((b) => Math.max(b.count, b.count + b.delta)));

  return (
    <div
      data-mana-curve
      data-mana-curve-presentation={presentation}
      data-mana-curve-geometry={presentation}
      className={compact ? "flex flex-col gap-0.5" : "flex flex-col gap-1"}
    >
      <div
        data-mana-curve-title
        className={tiny ? "sr-only" : compact
          ? "text-[0.6rem] font-semibold uppercase leading-none tracking-[0.18em] text-slate-500"
          : "text-[0.68rem] font-semibold uppercase tracking-[0.18em] text-slate-500"}
      >
        {t("manaCurve.title")}
      </div>
      {curve === null && (
        <p data-mana-curve-unavailable role="status" className="text-[10px] text-white/45">
          {unavailableLabel}
        </p>
      )}
      {curve !== null && <div
        data-mana-curve-plot
        className={compact ? "flex items-end gap-1" : "flex items-end gap-1.5"}
        style={{ height: tiny ? TINY_CURVE_HEIGHT : compact ? COMPACT_CURVE_HEIGHT : DEFAULT_CURVE_HEIGHT }}
      >
        {counts.map(({ label, count, delta }) => {
          const minSegment = compact ? 2 : 4;
          const signedDelta = delta > 0 ? `+${delta}` : `${delta}`;
          const barTotal = Math.max(count, count + delta);
          const totalHeight = barTotal > 0 ? Math.max(minSegment, (barTotal / maxCount) * maxBarHeight) : 0;
          const remainingCount = delta < 0 ? Math.max(0, count + delta) : count;
          const baseHeight = remainingCount > 0
            ? delta !== 0
              ? Math.max(minSegment, Math.min(totalHeight - minSegment, (remainingCount / maxCount) * maxBarHeight))
              : totalHeight
            : 0;
          const previewHeight = delta !== 0 ? Math.max(minSegment, totalHeight - baseHeight) : 0;
          const countLabel = delta > 0
            ? (count > 0 ? `${count}+${delta}` : `+${delta}`)
            : delta < 0
              ? `${count}${delta}`
              : count > 0 ? count : "";
          const countTone = delta > 0
            ? "font-semibold text-emerald-300"
            : delta < 0
              ? "font-semibold text-rose-300"
              : "text-white/50";
          return (
            <div
              key={label}
              role="meter"
              aria-label={t("manaCurve.bucketLabel", { bucket: label })}
              aria-valuemin={0}
              aria-valuemax={maxCount}
              aria-valuenow={count}
              aria-valuetext={delta !== 0 ? t("manaCurve.bucketPreviewValue", { count, delta: signedDelta }) : undefined}
              data-mana-curve-meter={label}
              data-mana-curve-preview-delta={delta !== 0 ? delta : undefined}
              className={compact
                ? "flex h-full flex-1 flex-col items-center gap-px"
                : "flex flex-1 flex-col items-center gap-0.5"}
            >
              {!tiny && <span
                data-mana-curve-count
                className={compact
                  ? `h-3 text-[8px] leading-3 tabular-nums ${countTone}`
                  : `h-4 text-[10px] leading-4 tabular-nums ${countTone}`}
              >
                {countLabel}
              </span>}
              {delta !== 0 ? (
                <div className={compact ? "mt-auto flex w-full flex-col justify-end" : "flex w-full flex-col justify-end"}>
                  <div
                    data-mana-curve-preview-bar
                    data-mana-curve-preview-direction={delta > 0 ? "increase" : "decrease"}
                    className={`w-full rounded-t transition-all duration-200 ${delta > 0 ? "bg-emerald-400/80" : "bg-rose-400/80"}`}
                    style={{ height: previewHeight }}
                  />
                  {remainingCount > 0 && (
                    <div
                      data-mana-curve-bar
                      className="w-full bg-cyan-500/60 transition-all duration-200"
                      style={{ height: baseHeight }}
                    />
                  )}
                </div>
              ) : (
                <div
                  data-mana-curve-bar
                  className={compact
                    ? "mt-auto w-full rounded-t bg-cyan-500/60 transition-all duration-200"
                    : "w-full rounded-t bg-cyan-500/60 transition-all duration-200"}
                  style={{ height: baseHeight }}
                />
              )}
              {!tiny && <span
                data-mana-curve-bucket
                className={compact ? "h-3 text-[8px] leading-3 text-white/30" : "text-[10px] text-white/30"}
              >
                {label}
              </span>}
            </div>
          );
        })}
      </div>}
      {!tiny && <ColorDistribution distribution={colorDistribution} presentation={presentation} />}
    </div>
  );
}

import { useTranslation } from "react-i18next";

import type {
  DraftCardInstance,
  DraftPoolColorCounts,
  DraftWorkspaceDeckSectionKind,
} from "../../../adapter/draft-adapter";
import { ManaSymbol } from "../../mana/ManaSymbol";
import { PopoverMenu } from "../../menu/PopoverMenu";
import { DeckStatistics } from "../DeckStatistics";
import { ManaCurve } from "../ManaCurve";
import { usePickedCardsAnalysis, usePickedCardsPreviewAnalysis } from "./useWorkspaceDeckAnalysis";

const TYPE_COUNTS = [
  { kind: "creatures", labelKey: "limitedDeck.list.creatures" },
  { kind: "noncreature_spells", labelKey: "limitedDeck.list.spells" },
  { kind: "lands", labelKey: "limitedDeck.list.lands" },
] as const satisfies readonly { kind: DraftWorkspaceDeckSectionKind; labelKey: string }[];

const COLOR_COUNTS = [
  { shard: "W", color: "white" },
  { shard: "U", color: "blue" },
  { shard: "B", color: "black" },
  { shard: "R", color: "red" },
  { shard: "G", color: "green" },
] as const satisfies readonly { shard: string; color: keyof DraftPoolColorCounts }[];

const EMPTY_CANDIDATES: readonly DraftCardInstance[] = [];
const EMPTY_EFFECT_IDS: readonly string[] = [];

function formatSignedDelta(delta: number): string {
  return delta > 0 ? `+${delta}` : `${delta}`;
}

export interface DraftPicksSummaryProps {
  pool: readonly DraftCardInstance[];
  /** `DraftPoolGroups.color_counts`: a multicolor card counts once in each of its colors. */
  colorCounts: DraftPoolColorCounts;
  /** Pack card(s) currently hovered or selected before committing a pick. */
  candidateCards?: readonly DraftCardInstance[];
  /** Instance IDs of activated draft-effect cards that their abilities return to the pack on commit. */
  activatedEffectIds?: readonly string[];
  /** Compact presentation for space-constrained surfaces (tablet/phone drafting, PoolPanel). */
  presentation?: "default" | "compact";
}

/**
 * What the drafter has picked so far, while drafting: creature, noncreature
 * and land counts, average mana value, the mana curve, cards per color and an
 * expandable full DeckStatistics popover. When pack card(s) are selected or
 * hovered before committing, also shows the engine-computed pick impact delta.
 * Every number is the engine's; a failed card-data load is asked again with the
 * next pick. The color counts follow the pool at once, so the type counts,
 * average mana value and curve are withheld until the answer for the same picks
 * arrives.
 */
export function DraftPicksSummary({
  pool,
  colorCounts,
  candidateCards = EMPTY_CANDIDATES,
  activatedEffectIds = EMPTY_EFFECT_IDS,
  presentation = "default",
}: DraftPicksSummaryProps) {
  const { t } = useTranslation("draft");
  const reading = usePickedCardsAnalysis(pool);
  const previewReading = usePickedCardsPreviewAnalysis(pool, candidateCards, activatedEffectIds);
  // Without statistics the engine could not classify every pick, so no count is complete.
  const baseStats = reading.status === "resolved" ? reading.analysis.statistics : null;
  const analysis = reading.status === "resolved" && baseStats !== null
    ? reading.analysis
    : null;
  const previewImpact = analysis !== null
    && candidateCards.length > 0
    && previewReading !== null
    && previewReading.status === "resolved"
    ? previewReading.preview.impact
    : null;
  const previewAnalysis = previewImpact !== null
    && previewReading !== null
    && previewReading.status === "resolved"
    ? previewReading.preview.projected
    : null;
  const unavailableLabel = t(reading.status === "pending" ? "workspace.picks.pending" : "workspace.picks.unavailable");
  const baseMeanLabel = baseStats === null ? "—" : baseStats.mean_mana_value.toFixed(1);
  const previewMeanLabel = previewImpact !== null
    ? previewImpact.mean_mana_value.toFixed(1)
    : null;
  const showPreviewMean = previewMeanLabel !== null && previewMeanLabel !== baseMeanLabel;
  const avgMvAriaLabel = showPreviewMean
    ? t("workspace.picks.averageManaValuePreview", { value: baseMeanLabel, next: previewMeanLabel })
    : t("workspace.picks.averageManaValueLabel", { value: baseMeanLabel });
  const compact = presentation === "compact";

  return (
    <section
      aria-label={t("workspace.picks.label")}
      data-draft-picks-summary
      data-draft-picks-presentation={presentation}
      className={compact
        ? "flex shrink-0 flex-wrap items-center gap-x-2.5 gap-y-1.5 border-b border-hairline bg-black/18 px-2.5 py-1.5 text-fg"
        : "flex shrink-0 flex-wrap items-end gap-x-3 gap-y-2 rounded-card border border-hairline bg-black/18 px-3 py-2 text-fg"}
    >
      <div className="flex min-w-min max-w-max grow-[999] basis-0 flex-col gap-1.5">
        <div className="flex flex-wrap items-end gap-x-3 gap-y-1">
          <dl className="flex flex-wrap gap-x-3 gap-y-1">
            {TYPE_COUNTS.map(({ kind, labelKey }) => {
              const baseCount = analysis === null ? null : analysis.sections.find((section) => section.kind === kind)?.count ?? 0;
              const delta = previewImpact?.section_deltas.find((entry) => entry.kind === kind)?.delta ?? 0;
              return (
                <div key={kind} data-picks-type={kind} className="flex flex-col-reverse justify-end">
                  <dt className="text-[0.625rem] leading-tight text-fg-muted">{t(labelKey)}</dt>
                  <dd className="flex items-baseline gap-0.5 text-sm font-semibold leading-tight tabular-nums">
                    <span>{baseCount === null ? "—" : baseCount}</span>
                    {delta !== 0 && (
                      <span
                        data-picks-type-delta={kind}
                        className={`text-[0.625rem] font-semibold leading-none ${delta > 0 ? "text-emerald-400" : "text-rose-400"}`}
                      >
                        {formatSignedDelta(delta)}
                      </span>
                    )}
                  </dd>
                </div>
              );
            })}
          </dl>
          <dl data-picks-avg-mv className="flex flex-col-reverse justify-end">
            <dt aria-hidden="true" className="text-[0.625rem] leading-tight text-fg-muted">
              {t("workspace.picks.averageManaValue")}
            </dt>
            <dd className="flex items-baseline gap-0.5 text-sm font-semibold leading-tight tabular-nums">
              <span className="sr-only">{avgMvAriaLabel}</span>
              <span aria-hidden="true">{baseMeanLabel}</span>
              {showPreviewMean && (
                <span
                  data-picks-avg-mv-preview
                  aria-hidden="true"
                  className="text-[0.625rem] font-semibold leading-none text-emerald-400"
                >
                  {"→"}
                  {previewMeanLabel}
                </span>
              )}
            </dd>
          </dl>
        </div>
        <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
          <ul aria-label={t("workspace.filters.colors")} className="flex flex-wrap gap-2.5">
            {COLOR_COUNTS.map(({ shard, color }) => {
              const count = colorCounts[color];
              const delta = previewImpact?.color_deltas[color] ?? 0;
              const signedDelta = formatSignedDelta(delta);
              const colorName = t(`pool.groups.${color}`);
              return (
                <li
                  key={color}
                  data-picks-color={color}
                  aria-label={delta !== 0
                    ? t("workspace.picks.colorPreview", { color: colorName, count, delta: signedDelta })
                    : `${colorName}: ${count}`}
                  className="inline-flex items-center gap-1 text-xs tabular-nums"
                >
                  <ManaSymbol shard={shard} size="xs" />
                  <span aria-hidden="true">{count}</span>
                  {delta !== 0 && (
                    <span
                      data-picks-color-delta={color}
                      aria-hidden="true"
                      className={`text-[10px] font-semibold leading-none ${delta > 0 ? "text-emerald-400" : "text-rose-400"}`}
                    >
                      {signedDelta}
                    </span>
                  )}
                </li>
              );
            })}
          </ul>
          <PopoverMenu
            variant="dialog"
            menuWidthPx={320}
            ariaLabel={t("workspace.picks.statsLabel")}
            renderTrigger={({ ref, open, toggle }) => (
              <button
                ref={ref}
                type="button"
                data-picks-stats-trigger
                aria-expanded={open}
                aria-haspopup="dialog"
                onClick={toggle}
                className="rounded border border-hairline bg-slate-950/72 px-1.5 py-0.5 text-[10px] font-semibold uppercase tracking-[0.12em] text-fg-muted transition-colors hover:border-hairline-hover hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-jade/30"
              >
                {t("workspace.picks.stats")}
              </button>
            )}
          >
            {() => (
              <div data-picks-stats-overlay className="grid max-h-[min(76vh,640px)] gap-5 overflow-y-auto p-4">
                {previewAnalysis !== null && candidateCards.length > 0 && (
                  <p data-picks-stats-preview className="text-xs font-medium text-emerald-300">
                    {t("workspace.picks.previewHeading", {
                      names: candidateCards.map((card) => card.name).join(", "),
                    })}
                  </p>
                )}
                <ManaCurve
                  curve={baseStats?.curve ?? null}
                  previewDeltas={previewImpact?.curve_deltas ?? null}
                  unavailableLabel={unavailableLabel}
                  colorDistribution={[]}
                />
                <DeckStatistics
                  analysis={previewAnalysis ?? analysis}
                  unavailableLabel={unavailableLabel}
                />
              </div>
            )}
          </PopoverMenu>
        </div>
      </div>
      {/* As tall as the drawn curve with its title on two lines, so the panel keeps its height while
          a reading is pending. It sits beside the counts, whose labels wrap to make room, because
          under them it pushes the panel off a 1280x720 screen; only when the counts at their
          narrowest leave no room for it, as with large text, does it wrap rather than be cut off. */}
      <div className={compact ? "min-h-[3.6rem] min-w-24 grow basis-24" : "min-h-[4.6rem] min-w-24 grow basis-24"}>
        <ManaCurve
          curve={baseStats?.curve ?? null}
          previewDeltas={previewImpact?.curve_deltas ?? null}
          unavailableLabel={unavailableLabel}
          colorDistribution={[]}
          presentation="compact"
        />
      </div>
    </section>
  );
}

/**
 * A tiny one-line mana curve for space-constrained closed bars (such as the
 * collapsed phone draft workspace bar), including live candidate-pick deltas.
 */
export function DraftPicksInlineCurve({
  pool,
  candidateCards = EMPTY_CANDIDATES,
  activatedEffectIds = EMPTY_EFFECT_IDS,
}: {
  pool: readonly DraftCardInstance[];
  candidateCards?: readonly DraftCardInstance[];
  activatedEffectIds?: readonly string[];
}) {
  const { t } = useTranslation("draft");
  const reading = usePickedCardsAnalysis(pool);
  const previewReading = usePickedCardsPreviewAnalysis(pool, candidateCards, activatedEffectIds);
  const curve = reading.status === "resolved" && reading.analysis.statistics !== null
    ? reading.analysis.statistics.curve
    : null;
  const previewDeltas = curve !== null
    && candidateCards.length > 0
    && previewReading !== null
    && previewReading.status === "resolved"
    && previewReading.preview.impact !== null
    ? previewReading.preview.impact.curve_deltas
    : null;
  const unavailableLabel = t(reading.status === "pending" ? "workspace.picks.pending" : "workspace.picks.unavailable");
  if (curve === null) return null;
  return (
    <div data-mobile-picks-curve className="w-16 shrink-0">
      <ManaCurve
        curve={curve}
        previewDeltas={previewDeltas}
        unavailableLabel={unavailableLabel}
        colorDistribution={[]}
        presentation="tiny"
      />
    </div>
  );
}

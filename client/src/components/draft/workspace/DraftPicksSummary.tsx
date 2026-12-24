import { useTranslation } from "react-i18next";

import type {
  DraftCardInstance,
  DraftPoolColorCounts,
  DraftWorkspaceDeckSectionKind,
} from "../../../adapter/draft-adapter";
import { ManaSymbol } from "../../mana/ManaSymbol";
import { ManaCurve } from "../ManaCurve";
import { usePickedCardsAnalysis } from "./useWorkspaceDeckAnalysis";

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

/**
 * What the drafter has picked so far, while drafting: creature, noncreature
 * and land counts, the mana curve and the cards of each color. Every number is
 * the engine's; a failed card-data load is asked again with the next pick. The
 * color counts follow the pool at once, so the type counts and curve are
 * withheld until the answer for the same picks arrives.
 */
export function DraftPicksSummary({
  pool,
  colorCounts,
}: {
  pool: readonly DraftCardInstance[];
  /** `DraftPoolGroups.color_counts`: a multicolor card counts once in each of its colors. */
  colorCounts: DraftPoolColorCounts;
}) {
  const { t } = useTranslation("draft");
  const reading = usePickedCardsAnalysis(pool);
  // Without statistics the engine could not classify every pick, so no count is complete.
  const analysis = reading.status === "resolved" && reading.analysis.statistics !== null
    ? { statistics: reading.analysis.statistics, sections: reading.analysis.sections }
    : null;
  return (
    <section
      aria-label={t("workspace.picks.label")}
      data-draft-picks-summary
      className="flex shrink-0 items-end gap-3 rounded-card border border-hairline bg-black/18 px-3 py-2 text-fg"
    >
      <div className="flex flex-col gap-1.5">
        <dl className="flex gap-3">
          {TYPE_COUNTS.map(({ kind, labelKey }) => (
            <div key={kind} data-picks-type={kind} className="flex flex-col-reverse justify-end">
              <dt className="text-[0.625rem] leading-tight text-fg-muted">{t(labelKey)}</dt>
              <dd className="text-sm font-semibold leading-tight tabular-nums">
                {analysis === null ? "\u2014" : analysis.sections.find((section) => section.kind === kind)?.count ?? 0}
              </dd>
            </div>
          ))}
        </dl>
        <ul aria-label={t("workspace.filters.colors")} className="flex gap-2.5">
          {COLOR_COUNTS.map(({ shard, color }) => (
            <li
              key={color}
              data-picks-color={color}
              aria-label={`${t(`pool.groups.${color}`)}: ${colorCounts[color]}`}
              className="inline-flex items-center gap-1 text-xs tabular-nums"
            >
              <ManaSymbol shard={shard} size="xs" />
              <span aria-hidden="true">{colorCounts[color]}</span>
            </li>
          ))}
        </ul>
      </div>
      {/* As tall as the drawn curve with its title on two lines, so the panel keeps its height while
          a reading is pending. The curve takes the width that is left, and long labels wrap inside
          the counts: a curve wrapped under the counts pushes the panel off a 1280x720 screen. */}
      <div className="min-h-[4.6rem] min-w-24 flex-1">
        <ManaCurve
          curve={analysis?.statistics.curve ?? null}
          unavailableLabel={t(reading.status === "pending" ? "workspace.picks.pending" : "workspace.picks.unavailable")}
          colorDistribution={[]}
          presentation="compact"
        />
      </div>
    </section>
  );
}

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
 * the engine's; a failed card-data load is asked again with the next pick.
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
  const { display } = usePickedCardsAnalysis(pool);
  // Without statistics the engine could not classify every pick, so no count is complete.
  const analysis = display.status === "resolved" && display.analysis.statistics !== null
    ? { statistics: display.analysis.statistics, sections: display.analysis.sections }
    : null;
  return (
    <section
      aria-label={t("workspace.picks.label")}
      data-draft-picks-summary
      className="flex shrink-0 flex-wrap items-end gap-x-5 gap-y-2 rounded-card border border-hairline bg-black/18 px-3 py-2 text-fg"
    >
      <div className="flex flex-col gap-1.5">
        <dl className="flex gap-3">
          {TYPE_COUNTS.map(({ kind, labelKey }) => (
            <div key={kind} data-picks-type={kind} className="flex flex-col-reverse">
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
      <div className="min-w-32 flex-1">
        <ManaCurve
          curve={analysis?.statistics.curve ?? null}
          unavailableLabel={t(display.status === "pending" ? "workspace.picks.pending" : "workspace.picks.unavailable")}
          colorDistribution={[]}
          presentation="compact"
        />
      </div>
    </section>
  );
}

import { useId } from "react";
import { useTranslation } from "react-i18next";

import type { DraftWorkspaceDeckAnalysis } from "../../adapter/draft-adapter";
import { ManaSymbol } from "../mana/ManaSymbol";

const MANA_COLORS = ["W", "U", "B", "R", "G"] as const;
const TYPE_ROW_LABEL_KEYS = {
  Land: "pool.groups.land",
  Sorcery: "pool.groups.sorcery",
  Creature: "pool.groups.creature",
  Planeswalker: "pool.groups.planeswalker",
  Artifact: "pool.groups.artifact",
  Enchantment: "pool.groups.enchantment",
  Instant: "pool.groups.instant",
} as const;

/**
 * The deck's mean mana value over its nonland cards, as the engine computed it
 * (`null` while unavailable). Lands, virtual or drafted, never count.
 */
export function AverageManaCost({ mean }: { mean: number | null }) {
  const { t } = useTranslation("draft");
  return (
    <div className="text-center">
      <div className="text-[0.68rem] font-semibold uppercase tracking-[0.18em] text-slate-500">
        {t("limitedDeck.averageManaCost")}
      </div>
      <output className="mt-1 block text-2xl font-semibold tabular-nums text-white">
        {mean === null ? "\u2014" : mean.toFixed(2)}
      </output>
    </div>
  );
}

/**
 * The engine's statistics for the projected Deck: mana symbols and land mana
 * sources per color, plus card counts per type, basic lands included. Sources
 * counts only the colors each land's card alone gives (`color_sources`), and the
 * note under it says so. Every count, percentage and the total come from the one
 * `analysis` snapshot (which may trail the live Deck while the next answer is
 * pending), so the table never mixes two readings.
 * The rows are withheld while there is no snapshot or the engine has not
 * classified every Deck card in it.
 */
export function DeckStatistics({
  analysis,
  unavailableLabel,
}: {
  analysis: Pick<DraftWorkspaceDeckAnalysis, "total" | "statistics"> | null;
  unavailableLabel: string;
}) {
  const { t } = useTranslation("draft");
  const sourcesNoteId = useId();
  const statistics = analysis?.statistics ?? null;
  const total = analysis?.total ?? 0;
  const percent = (count: number) => total === 0 ? "0%" : `${Math.round((count / total) * 100)}%`;

  return (
    <div className="flex flex-col gap-5">
      <AverageManaCost mean={statistics?.mean_mana_value ?? null} />

      {statistics === null ? (
        <p data-deck-statistics-unavailable role="status" className="text-sm text-white/55">
          {unavailableLabel}
        </p>
      ) : (
        <>
          <table className="w-full text-sm">
            <thead>
              <tr className="border-b border-white/10 text-left text-[0.68rem] uppercase tracking-[0.12em] text-slate-500">
                <th className="pb-2 font-semibold">{t("limitedDeck.manaColor")}</th>
                <th className="pb-2 text-right font-semibold">{t("limitedDeck.countInCost")}</th>
                <th aria-describedby={sourcesNoteId} className="pb-2 text-right font-semibold">{t("limitedDeck.manaSources")}</th>
              </tr>
            </thead>
            <tbody>
              {MANA_COLORS.map((color, index) => (
                <tr key={color} className="border-b border-white/[0.06]">
                  <th scope="row" className="py-1.5 text-left font-normal text-white/75">
                    <span className="inline-flex items-center gap-2">
                      <ManaSymbol shard={color} size="xs" />
                      {color}
                    </span>
                  </th>
                  <td className="py-1.5 text-right tabular-nums text-white">{statistics.color_pips[index] ?? 0}</td>
                  <td className="py-1.5 text-right tabular-nums text-white/80">{statistics.color_sources[index] ?? 0}</td>
                </tr>
              ))}
            </tbody>
          </table>
          <p id={sourcesNoteId} data-mana-sources-note className="-mt-3 text-xs text-white/55">
            {t("limitedDeck.manaSourcesNote")}
          </p>

          <table className="w-full text-sm">
            <thead>
              <tr className="border-b border-white/10 text-left text-[0.68rem] uppercase tracking-[0.12em] text-slate-500">
                <th className="pb-2 font-semibold">{t("limitedDeck.type")}</th>
                <th className="pb-2 text-right font-semibold">{t("limitedDeck.count")}</th>
                <th className="pb-2 text-right font-semibold">{t("limitedDeck.percent")}</th>
              </tr>
            </thead>
            <tbody>
              {statistics.type_rows.map(({ core_type, count }) => (
                <tr key={core_type} className="border-b border-white/[0.06]">
                  <th scope="row" className="py-1.5 text-left font-normal text-white/75">
                    {t(TYPE_ROW_LABEL_KEYS[core_type])}
                  </th>
                  <td className="py-1.5 text-right tabular-nums text-white">{count}</td>
                  <td className="py-1.5 text-right tabular-nums text-white/60">{percent(count)}</td>
                </tr>
              ))}
              <tr className="border-b border-white/[0.06]">
                <th scope="row" className="py-1.5 text-left font-normal text-white/75">
                  {t("limitedDeck.basicLand")}
                </th>
                <td className="py-1.5 text-right tabular-nums text-white">{statistics.basic_lands}</td>
                <td className="py-1.5 text-right tabular-nums text-white/60">{percent(statistics.basic_lands)}</td>
              </tr>
              <tr className="font-semibold text-white">
                <th scope="row" className="pt-2 text-left">{t("limitedDeck.total")}</th>
                <td className="pt-2 text-right tabular-nums">{total}</td>
                <td className="pt-2 text-right tabular-nums">{total === 0 ? "0%" : "100%"}</td>
              </tr>
            </tbody>
          </table>
        </>
      )}
    </div>
  );
}

import { useTranslation } from "react-i18next";

import { OBJECTIVES, type ObjectiveId } from "./config/campaignConfig";
import { objectiveProgress, type ObjectiveState } from "./core/objectives";
import type { MatchStats, ObjectiveOutcome } from "./core/types";

const STATE_TEXT: Record<ObjectiveState, string> = {
  met: "text-emerald-300",
  pending: "text-white/70",
  lost: "text-red-300/80 line-through",
};

/** Live progress of the objectives of the match in progress ("3/5", "lost", "counting"). */
export function CampaignObjectivesLive({ objectives, stats }: { objectives: readonly ObjectiveId[]; stats: MatchStats }) {
  const { t } = useTranslation("campaign");
  if (objectives.length === 0) return null;
  return (
    <section aria-label={t("quick.objectives.title")} className="w-64 rounded-lg border border-white/15 bg-black/70 p-3 text-xs text-white shadow-lg">
      <h2 className="mb-1 text-sm font-semibold text-amber-200">{t("quick.objectives.title")}</h2>
      <ul className="flex flex-col gap-1.5">
        {objectives.map((id) => {
          const progress = objectiveProgress(id, stats);
          return (
            <li key={id} className={STATE_TEXT[progress.state]}>
              <span>{t(`quick.objectives.names.${id}`)}</span>
              <span className="ml-1 text-white/50">
                {OBJECTIVES[id].kind === "noLifeLost" ? "" : t("quick.objectives.progress", { current: progress.current, target: progress.target })}
                {" · "}
                {t(`quick.objectives.state.${progress.state}`)}
              </span>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

/** Outcome of each objective on the result screen. */
export function CampaignObjectivesResult({ outcomes }: { outcomes: readonly ObjectiveOutcome[] }) {
  const { t } = useTranslation("campaign");
  const rarityName = (outcome: ObjectiveOutcome) =>
    outcome.reward && "wildcard" in outcome.reward ? t(`rarity.${outcome.reward.wildcard}`) : "";
  if (outcomes.length === 0) return null;
  return (
    <section aria-label={t("quick.objectives.title")}>
      <h3 className="mb-1 text-sm font-semibold text-white">{t("quick.objectives.title")}</h3>
      <ul className="flex flex-col gap-1 text-sm">
        {outcomes.map((outcome) => (
          <li key={outcome.id} className={outcome.met ? "text-emerald-300" : "text-white/55"}>
            {t(`quick.objectives.names.${outcome.id}`)} —{" "}
            {outcome.met && outcome.reward
              ? "wildcard" in outcome.reward
                ? t("quick.objectives.wildcardReward", { rarity: rarityName(outcome) })
                : t("quick.objectives.goldReward", { gold: outcome.reward.gold })
              : t("quick.objectives.missed")}
          </li>
        ))}
      </ul>
    </section>
  );
}

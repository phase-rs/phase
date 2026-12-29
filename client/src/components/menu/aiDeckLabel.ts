import type { TFunction } from "i18next";

import type { AiDeckCandidate } from "../../services/aiDeckCatalog";

function sourceLabel(candidate: AiDeckCandidate, t: TFunction<"menu">): string {
  switch (candidate.source.type) {
    case "saved":
      return candidate.source.feedId ? t("aiOpponent.source.feed") : t("aiOpponent.source.user");
    case "feed":
      return candidate.source.feedId;
    case "precon":
      return t("aiOpponent.source.precon");
  }
}

/**
 * How a deck list names an AI deck: `name — source · archetype · coverage%`. The source
 * matters: a precon and the player's own copy of it can share a name.
 */
export function aiDeckLabel(candidate: AiDeckCandidate, t: TFunction<"menu">): string {
  const suffix = [
    sourceLabel(candidate, t),
    candidate.archetype,
    candidate.coveragePct != null ? `${candidate.coveragePct}%` : null,
  ]
    .filter(Boolean)
    .join(" · ");
  return suffix ? `${candidate.name} — ${suffix}` : candidate.name;
}

import { useTranslation } from "react-i18next";

import type { PublicZoneChoice } from "../../adapter/types.ts";
import { usePlayerId } from "../../hooks/usePlayerId.ts";
import { getPlayerDisplayName } from "../../stores/multiplayerStore.ts";

export function PriorZoneChoices({ choices }: { choices?: PublicZoneChoice[] }) {
  const { t } = useTranslation("game");
  const viewer = usePlayerId();
  if (!choices?.length) return null;

  const heading = t("priorZoneChoices.heading");
  return (
    <section className="mb-3 text-sm">
      <h3 className="font-semibold">{heading}</h3>
      <ol aria-label={heading} className="list-inside list-decimal">
        {choices.map(({ player, chosen }, index) => (
          <li key={index}>
            {getPlayerDisplayName(player, viewer, "seat")} — {chosen ? (
              <>
                {chosen.public_name && `${chosen.public_name} · `}
                <span>{t("priorZoneChoices.object", { id: chosen.id })}</span>
              </>
            ) : t("priorZoneChoices.declined")}
          </li>
        ))}
      </ol>
    </section>
  );
}

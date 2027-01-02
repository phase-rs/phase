import { Fragment } from "react";
import { useTranslation } from "react-i18next";

import { useGameStore } from "../../../stores/gameStore.ts";

/** The rules text the engine publishes for a choice of one card per
 *  description, with the asking card's published name in place of `~`. */
export function ChoiceSourceRules() {
  const { t } = useTranslation("game");
  const rules = useGameStore((s) => s.gameState?.derived?.choice_source_rules);
  const name = useGameStore((s) => s.gameState?.derived?.choice_source?.name);
  if (!rules) return null;
  return (
    <p className="mx-auto mb-3 max-w-xl whitespace-pre-line px-4 text-sm text-gray-300">
      {rules.split("~").map((part, i) => (
        <Fragment key={i}>
          {i > 0 && <bdi>{name ?? t("cipher.cardFallback")}</bdi>}
          {part}
        </Fragment>
      ))}
    </p>
  );
}

import { useEffect, useState } from "react";

import type { FormatConfig, HordeSeating } from "../adapter/types";
import { hordeSeatingForFormat } from "../services/engineRuntime";

/**
 * Horde Magic pregame seating, resolved by the engine
 * (`FormatConfig::horde_seating`) for `formatConfig` under the AI-seat layout
 * `isAi` (entry i is true iff seat i is AI-piloted).
 *
 * `null` for non-Horde formats and while the engine's answer for the current
 * inputs is still pending — callers treat `null` as "no Horde constraint
 * known yet", never as a derived default. An answer for earlier inputs is
 * never returned for later ones, so a format switch cannot briefly show the
 * previous ruleset's roster.
 */
export function useHordeSeating(
  formatConfig: FormatConfig | null | undefined,
  isAi: readonly boolean[],
): HordeSeating | null {
  const isHorde = formatConfig?.format === "Horde";
  // Value keys so a re-created but equal config or layout does not re-query.
  const configKey = isHorde ? JSON.stringify(formatConfig) : "";
  const layoutKey = isAi.map((ai) => (ai ? "1" : "0")).join("");
  const requestKey = `${configKey}|${layoutKey}`;
  const [resolved, setResolved] = useState<{ key: string; seating: HordeSeating | null } | null>(null);

  useEffect(() => {
    if (!isHorde) return;
    let cancelled = false;
    const config = JSON.parse(configKey) as FormatConfig;
    const layout = Array.from(layoutKey, (bit) => bit === "1");
    hordeSeatingForFormat(config, layout)
      .then((seating) => {
        if (!cancelled) setResolved({ key: requestKey, seating });
      })
      .catch(() => {
        if (!cancelled) setResolved({ key: requestKey, seating: null });
      });
    return () => {
      cancelled = true;
    };
  }, [isHorde, configKey, layoutKey, requestKey]);

  if (!isHorde || resolved?.key !== requestKey) return null;
  return resolved.seating;
}

import { useEffect, useState } from "react";

import type { FormatConfig, HordeSeating } from "../adapter/types";
import { hordeSeatingForFormat } from "../services/engineRuntime";

/**
 * The engine's answer for the current inputs. Both fields are `null` for
 * non-Horde formats and while the answer is pending; `error` carries the
 * engine's refusal when it rejects the config, so a caller can tell an input
 * the engine refused from an answer that has not arrived yet.
 */
export interface HordeSeatingAnswer {
  seating: HordeSeating | null;
  error: string | null;
}

const NO_ANSWER: HordeSeatingAnswer = { seating: null, error: null };

/**
 * Horde Magic pregame seating, resolved by the engine
 * (`FormatConfig::horde_seating`) for `formatConfig` under the AI-seat layout
 * `isAi` (entry i is true iff seat i is AI-piloted).
 *
 * Callers treat a `null` seating as "no Horde constraint known yet", never as
 * a derived default. An answer for earlier inputs is never returned for later
 * ones, so a format switch cannot briefly show the previous ruleset's roster
 * or a refusal of input the user has since corrected.
 */
export function useHordeSeating(
  formatConfig: FormatConfig | null | undefined,
  isAi: readonly boolean[],
): HordeSeatingAnswer {
  const isHorde = formatConfig?.format === "Horde";
  // Value keys so a re-created but equal config or layout does not re-query.
  const configKey = isHorde ? JSON.stringify(formatConfig) : "";
  const layoutKey = isAi.map((ai) => (ai ? "1" : "0")).join("");
  const requestKey = `${configKey}|${layoutKey}`;
  const [resolved, setResolved] = useState<{ key: string; answer: HordeSeatingAnswer } | null>(null);

  useEffect(() => {
    if (!isHorde) return;
    let cancelled = false;
    const config = JSON.parse(configKey) as FormatConfig;
    const layout = Array.from(layoutKey, (bit) => bit === "1");
    hordeSeatingForFormat(config, layout)
      .then((seating) => {
        if (!cancelled) setResolved({ key: requestKey, answer: { seating, error: null } });
      })
      .catch((err: unknown) => {
        const error = err instanceof Error ? err.message : String(err);
        if (!cancelled) setResolved({ key: requestKey, answer: { seating: null, error } });
      });
    return () => {
      cancelled = true;
    };
  }, [isHorde, configKey, layoutKey, requestKey]);

  if (!isHorde || resolved?.key !== requestKey) return NO_ANSWER;
  return resolved.answer;
}

import { useMemo } from "react";

import type { GameFormat } from "../adapter/types";
import type { AiDeckCandidate } from "../services/aiDeckCatalog";
import { resolveEffectiveAiRandomPool } from "../services/aiRandomPool";
import { withCatalogSavedNames } from "../services/randomPoolSelection";
import { usePreferencesStore } from "../stores/preferencesStore";
import { usePoolFolderIndex } from "./usePoolFolderIndex";

/**
 * The "Random (N)" preview pool: resolves the candidates through the same
 * authority game start uses (`resolveEffectiveAiRandomPool`), with the AI pool
 * preferences and the reactive folder index, so the preview counts what a
 * Random seat can actually draw.
 */
export function useAiRandomPoolPreview(
  candidates: AiDeckCandidate[],
  { selectedFormat, cedhMode }: { selectedFormat: GameFormat | null; cedhMode: boolean },
) {
  const bracketFilter = usePreferencesStore((s) => s.aiBracketFilter);
  const poolSelection = usePreferencesStore((s) => s.aiPoolSelection);
  const archetypeFilter = usePreferencesStore((s) => s.aiArchetypeFilter);
  const coverageFloor = usePreferencesStore((s) => s.aiCoverageFloor);
  const poolFolderIndex = usePoolFolderIndex();
  return useMemo(
    () =>
      resolveEffectiveAiRandomPool(
        withCatalogSavedNames(candidates),
        { bracketFilter, cedhMode, selectedFormat, poolSelection, archetypeFilter, coverageFloor },
        poolFolderIndex,
      ),
    [
      candidates,
      bracketFilter,
      cedhMode,
      selectedFormat,
      poolSelection,
      archetypeFilter,
      coverageFloor,
      poolFolderIndex,
    ],
  );
}

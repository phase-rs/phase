import type { ObjectId } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { renderDescription } from "../../../utils/description.ts";
import { stackEntryDescription } from "../../../utils/stackEntryDescription.ts";

/** The rules text of the resolving ability that asks for a choice, when
 *  `enabled` and the ability has a description. A triggered ability names its
 *  source as the engine captured it, as its stack row does, so the text stays
 *  when the source has gone to a hidden zone. Any other source must be visible
 *  to the viewer. */
export function useChoiceSourceRules(
  sourceId: ObjectId | null | undefined,
  enabled: boolean,
): string | undefined {
  const source = useGameStore((s) =>
    sourceId == null ? undefined : s.gameState?.objects?.[sourceId],
  );
  const resolvingEntry = useGameStore((s) => s.gameState?.resolving_stack_entry);

  if (!enabled || sourceId == null || resolvingEntry?.source_id !== sourceId) {
    return undefined;
  }
  const capturedName =
    resolvingEntry.kind.type === "TriggeredAbility"
      ? resolvingEntry.kind.data.source_name
      : undefined;
  const sourceName =
    capturedName || (source?.display_visible_to_viewer ? source.name : undefined);
  if (!sourceName) return undefined;
  const rules = stackEntryDescription(resolvingEntry, undefined, sourceName);
  if (rules) return rules;
  const description =
    "ability" in resolvingEntry.kind.data
      ? resolvingEntry.kind.data.ability?.description
      : undefined;
  return description ? renderDescription(description, sourceName) : undefined;
}

import type { ObjectId } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { renderDescription } from "../../../utils/description.ts";
import { stackEntryDescription } from "../../../utils/stackEntryDescription.ts";

/** The rules text of the resolving ability that asks for a choice, when
 *  `enabled`, its source is visible to the viewer, and the ability has a
 *  description. */
export function useChoiceSourceRules(
  sourceId: ObjectId | null | undefined,
  enabled: boolean,
): string | undefined {
  const source = useGameStore((s) =>
    sourceId == null ? undefined : s.gameState?.objects?.[sourceId],
  );
  const resolvingEntry = useGameStore((s) => s.gameState?.resolving_stack_entry);

  if (
    !enabled ||
    !source?.display_visible_to_viewer ||
    resolvingEntry?.source_id !== source.id
  ) {
    return undefined;
  }
  const rules = stackEntryDescription(resolvingEntry, undefined, source.name);
  if (rules) return rules;
  const description =
    "ability" in resolvingEntry.kind.data
      ? resolvingEntry.kind.data.ability?.description
      : undefined;
  return description ? renderDescription(description, source.name) : undefined;
}

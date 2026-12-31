import { useUiStore } from "../../stores/uiStore.ts";
import type { ObjectId } from "../../adapter/types.ts";

/**
 * True exactly while the open ability chooser (`pendingAbilityChoice`) names
 * `objectId`, or one of `coveredIds` (a collapsed token pile or counted group
 * whose representative card stands for every member). Reads only the store
 * slice, so the ring appears and disappears with the chooser on every close
 * path (choose, cancel, stale-source drop, session reset, unmount).
 */
export function useAbilityChoiceRing(
  objectId: ObjectId | null | undefined,
  coveredIds?: readonly ObjectId[],
): boolean {
  return useUiStore((s) => {
    const pending = s.pendingAbilityChoice;
    if (pending == null || objectId == null) return false;
    return pending.objectId === objectId || (coveredIds?.includes(pending.objectId) ?? false);
  });
}

/** The approved ring's shadow stack (mock-up `confirm-ring.html`, `.card.pending`). */
export const ABILITY_CHOICE_RING_CLASS =
  "shadow-[0_0_0_2px_#67e8f9,0_0_14px_4px_rgba(103,232,249,0.55)]";

/**
 * The approved activation-confirm ring: a 2px cyan outline plus a soft glow
 * around the card whose ability chooser is open. Painted as an overlay so it
 * never changes layout and never takes pointer events. The nearest positioned
 * ancestor must be the card face. Stays up while the chooser is peeked away,
 * because the chooser is still pending and the ring says which card it is for.
 */
export function AbilityChoiceRing({
  objectId,
  coveredIds,
  radiusClass = "rounded-lg",
}: {
  objectId: ObjectId | null | undefined;
  coveredIds?: readonly ObjectId[];
  radiusClass?: string;
}) {
  const active = useAbilityChoiceRing(objectId, coveredIds);
  if (!active) return null;
  return (
    <div
      aria-hidden
      data-ability-choice-ring="true"
      data-live-mark=""
      className={`pointer-events-none absolute inset-0 z-30 ${radiusClass} ${ABILITY_CHOICE_RING_CLASS}`}
    />
  );
}

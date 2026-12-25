import { useMemo } from "react";

import type { GameObject } from "../adapter/types.ts";
import { useAnimationStore } from "../stores/animationStore.ts";
import { computePTDisplay, samePT, type PTDisplay } from "../viewmodel/cardProps.ts";

/** What a board card's power and toughness box shows: the object's own, or what
 *  it had until an attachment has arrived or lifted off. */
export function usePTDisplay(object: GameObject | undefined): { display: PTDisplay | null; held: boolean } {
  const hold = useAnimationStore((s) => (object ? s.heldPT.get(object.id) : undefined));
  return useMemo(() => {
    if (!object) return { display: null, held: false };
    const held = hold !== undefined && samePT(object, hold.committed)
      && (object.incarnation ?? 0) === (hold.committed.incarnation ?? 0);
    return { display: computePTDisplay(held ? hold.shown : object), held };
  }, [object, hold]);
}

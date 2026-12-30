import { useLayoutEffect, useMemo, useRef } from "react";

import type { ObjectId } from "../../adapter/types.ts";
import { useBoardAimStore } from "../../game/boardAim.ts";
import type { GroupedPermanent } from "../../viewmodel/battlefieldProps.ts";

/** Hold the displayed order only while a drag is active. */
export function useHeldGroupOrder(groups: GroupedPermanent[]): GroupedPermanent[] {
  const held = useBoardAimStore((s) => s.aim !== null);
  const shown = useRef<ReadonlyMap<ObjectId, number>>(new Map());
  const ordered = useMemo(() => {
    if (!held || shown.current.size === 0) return groups;
    const place = (group: GroupedPermanent) => Math.min(...group.ids.map((id) => shown.current.get(id) ?? Infinity));
    return groups
      .map((group) => ({ group, place: place(group) }))
      .sort((a, b) => (a.place === b.place ? 0 : a.place - b.place))
      .map(({ group }) => group);
  }, [groups, held]);
  useLayoutEffect(() => {
    if (held && shown.current.size > 0) return;
    shown.current = new Map(ordered.flatMap((group, index) => group.ids.map((id) => [id, index] as const)));
  }, [held, ordered]);
  return ordered;
}

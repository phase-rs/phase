import { create } from "zustand";

interface LibraryRiffleEntry {
  id: number;
  startedAt: number;
}

export const useLibraryRiffleStore = create<{ bySeat: ReadonlyMap<number, LibraryRiffleEntry> }>(() => ({ bySeat: new Map() }));
let nextId = 0;

export function libraryRiffleDuration({ animationSpeedMultiplier, pacingMultipliers }: {
  animationSpeedMultiplier: number;
  pacingMultipliers: { effects: number };
}): number {
  const pace = animationSpeedMultiplier * pacingMultipliers.effects;
  return pace > 0 ? Math.max(600, 600 * pace) : 0;
}

export function startLibraryRiffle(seat: number, duration: number): void {
  const { bySeat } = useLibraryRiffleStore.getState();
  const startedAt = performance.now();
  const previous = bySeat.get(seat);
  if (previous && startedAt - previous.startedAt < duration) return;
  useLibraryRiffleStore.setState({ bySeat: new Map(bySeat).set(seat, { id: ++nextId, startedAt }) });
}

export function clearLibraryRiffles(): void {
  if (useLibraryRiffleStore.getState().bySeat.size > 0) {
    useLibraryRiffleStore.setState(useLibraryRiffleStore.getInitialState());
  }
}

export function finishLibraryRiffle(seat: number, id: number): void {
  const { bySeat } = useLibraryRiffleStore.getState();
  if (bySeat.get(seat)?.id !== id) return;
  const next = new Map(bySeat);
  next.delete(seat);
  useLibraryRiffleStore.setState({ bySeat: next });
}

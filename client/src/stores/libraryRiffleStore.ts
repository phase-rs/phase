import { create } from "zustand";

interface LibraryRiffleEntry {
  id: number;
  startedAt: number;
  duration: number;
  snapshotSeq: number;
}

export const useLibraryRiffleStore = create<{ bySeat: ReadonlyMap<number, LibraryRiffleEntry> }>(() => ({ bySeat: new Map() }));
let nextId = 0;

export function startLibraryRiffle(seat: number, duration: number, snapshotSeq: number): void {
  const { bySeat } = useLibraryRiffleStore.getState();
  const startedAt = performance.now();
  const previous = bySeat.get(seat);
  if (previous && startedAt - previous.startedAt < previous.duration) return;
  useLibraryRiffleStore.setState({ bySeat: new Map(bySeat).set(seat, { id: ++nextId, startedAt, duration, snapshotSeq }) });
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

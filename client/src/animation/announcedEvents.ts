import type { GameEvent } from "../adapter/types.ts";

/** One reply's or update's events, with the announcement cuts seen on arrival. */
export interface EventArrival {
  events: readonly GameEvent[];
  cuts: number;
  /** The reply was older than the board already shown. */
  stale?: boolean;
}

/** An update's events and the board they lead to. */
export interface UpdateArrival extends EventArrival {
  seq: number;
}

let cuts = 0;

/** Rises when a lost connection or an undo overtakes the game. A skip or a
 *  hidden tab doesn't count: the failure still happened and hasn't been said. */
export function announcementCuts(): number {
  return cuts;
}

export function cutAnnouncements(): void {
  cuts += 1;
}

export function arrivedNow(events: readonly GameEvent[], stale?: boolean): EventArrival {
  return { events, cuts, stale };
}

/** The events a commit may announce: from current replies that no lost
 *  connection or undo has overtaken since they arrived. */
export function announcedSince(...arrivals: readonly EventArrival[]): readonly GameEvent[] {
  return arrivals.filter((arrival) => !arrival.stale && arrival.cuts === cuts).flatMap((arrival) => arrival.events);
}

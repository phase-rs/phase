import type { GameEvent, GameLogEntry } from "../adapter/types.ts";

/** One reply's or update's events. */
export interface EventArrival {
  events: readonly GameEvent[];
  /** The reply was older than the board already shown. */
  stale?: boolean;
}

/** One remote update: its own events and log lines, and the board they lead to. */
export interface UpdateArrival extends EventArrival {
  events: GameEvent[];
  logEntries?: GameLogEntry[];
  seq: number;
  /** Whether a merged entry may play this update's cast and token sounds; its `cuesFrom` can still retire them. */
  owesCues: boolean;
}

/** Adapter events that say a player's connection, ours or another's, is lost. */
const CONNECTION_LOSS: ReadonlySet<string> = new Set([
  "disconnected",
  "gamePaused",
  "opponentDisconnected",
  "opponentDisconnectedWithChoice",
  "playerDisconnected",
  "reconnecting",
  "reconnectFailed",
]);

let cuts = 0;
/** The cuts seen when the client first saw each event. The first look wins, so
 *  an event that then waits for its board isn't taken for a new one. */
const seenAt = new WeakMap<GameEvent, number>();

/** A lost connection or an undo overtakes the game. A skip or a hidden tab
 *  doesn't count: the failure still happened and hasn't been said. */
export function cutAnnouncements(): void {
  cuts += 1;
}

export function arrivedNow(events: readonly GameEvent[], stale?: boolean): EventArrival {
  for (const event of events) if (!seenAt.has(event)) seenAt.set(event, cuts);
  return { events, stale };
}

/** Called by each adapter for everything it tells its listeners, so no page or
 *  store has to. */
export function noteAdapterEvent(event: { type: string; events?: readonly GameEvent[] }): void {
  if (event.events) arrivedNow(event.events);
  if (CONNECTION_LOSS.has(event.type)) cutAnnouncements();
}

/** The events a commit may announce: from current replies that no lost
 *  connection or undo has overtaken since they arrived. */
export function announcedSince(...arrivals: readonly EventArrival[]): readonly GameEvent[] {
  return arrivals.filter((arrival) => !arrival.stale)
    .flatMap((arrival) => arrival.events.filter((event) => seenAt.get(event) === cuts));
}

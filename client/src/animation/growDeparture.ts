import { growWaitEndMs } from "./growMotion.ts";

export type GrowReadiness = "wait" | "grow" | "today";

export interface GrowDepartureMember {
  /** The renderer may change while the committed flight is still active. */
  watch(read: (now: number) => GrowReadiness): () => void;
  choice(): "grow" | "today" | undefined;
  /** Undefined leaves a solo flight on its renderer's existing clock. */
  decide(now: number): GrowReadiness | undefined;
  leave(): void;
}

/** Flights in the same landing slot share their picture decision. Members
 * register at launch, including those still awaiting a renderer or face. */
export class GrowDeparture {
  private readonly members = new Set<{ signal: AbortSignal; read?: (now: number) => GrowReadiness }>();
  private firstLook: number | undefined;
  private lastLook: number | undefined;
  private verdict: "grow" | "today" | undefined;
  private checking = false;

  constructor(readonly leaveAtMs: number) {}

  join(signal: AbortSignal): GrowDepartureMember {
    // A surface held back past the first departure check has its own flight.
    if (this.checking) return new GrowDeparture(this.leaveAtMs).join(signal);
    const member: { signal: AbortSignal; read?: (now: number) => GrowReadiness } = { signal };
    this.members.add(member);
    return {
      watch: (read) => {
        member.read = read;
        return () => { if (member.read === read) member.read = undefined; };
      },
      choice: () => this.verdict,
      decide: (now) => this.decide(now),
      leave: () => { this.members.delete(member); },
    };
  }

  private activeMembers() {
    return [...this.members].filter(({ signal }) => !signal.aborted);
  }

  private decide(now: number): GrowReadiness | undefined {
    this.checking = true;
    if (this.verdict) return this.verdict;
    const active = this.activeMembers();
    if (active.length < 2) return;
    if (this.lastLook === now) return "wait";
    this.lastLook = now;
    this.firstLook ??= now;
    const states = active.map(({ read }) => read?.(now) ?? "wait");
    if (states.every((state) => state === "grow")) return this.verdict = "grow";
    if (states.includes("today") || now >= growWaitEndMs(this.leaveAtMs, this.firstLook)) {
      return this.verdict = "today";
    }
    return "wait";
  }
}

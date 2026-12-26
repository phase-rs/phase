import { growWaitEndMs } from "./growMotion.ts";

export type GrowReadiness = "wait" | "grow" | "today";

export interface GrowDepartureMember {
  /** The renderer may change while the committed flight is still active. */
  watch(read: (now: number) => GrowReadiness): () => void;
  choice(): "grow" | "today" | undefined;
  /** Undefined leaves a solo flight that never waited on a face on its renderer's clock. */
  decide(now: number, phase?: "pending-face"): GrowReadiness | undefined;
  leave(): void;
}

/** Flights in the same landing slot share their picture decision. Members
 * register at launch, including those still awaiting a renderer or face. */
export class GrowDeparture {
  private readonly members = new Set<{ signal: AbortSignal; read?: (now: number) => GrowReadiness }>();
  private firstLook: number | undefined;
  private lastLook: number | undefined;
  private verdict: "grow" | "today" | undefined;
  private soloChecked = false;

  constructor(readonly leaveAtMs: number) {}

  join(signal: AbortSignal): GrowDepartureMember {
    // A surface released during a group wait still shares its decision.
    if (this.soloChecked || this.verdict) return new GrowDeparture(this.leaveAtMs).join(signal);
    const member: { signal: AbortSignal; read?: (now: number) => GrowReadiness } = { signal };
    this.members.add(member);
    return {
      watch: (read) => {
        member.read = read;
        return () => { if (member.read === read) member.read = undefined; };
      },
      choice: () => this.verdict,
      decide: (now, phase) => this.decide(now, phase),
      leave: () => { this.members.delete(member); },
    };
  }

  private activeMembers() {
    return [...this.members].filter(({ signal }) => !signal.aborted);
  }

  private decide(now: number, phase?: "pending-face"): GrowReadiness | undefined {
    if (this.verdict) return this.verdict;
    if (phase === "pending-face" && now < this.leaveAtMs) return;
    const active = this.activeMembers();
    if (active.length === 0) return;
    // A pending WebGL face starts the clock even for a lone survivor.
    // A later renderer must inherit this look rather than start a second wait.
    if (active.length < 2 && this.firstLook === undefined && phase !== "pending-face") {
      this.soloChecked = true;
      return;
    }
    if (this.lastLook === now) return "wait";
    this.lastLook = now;
    this.firstLook ??= phase === "pending-face" ? this.leaveAtMs : now;
    const states = active.map(({ read }) => read?.(now) ?? "wait");
    if (states.every((state) => state === "grow")) return this.verdict = "grow";
    if (states.includes("today") || now >= growWaitEndMs(this.leaveAtMs, this.firstLook)) {
      return this.verdict = "today";
    }
    return "wait";
  }
}

import { GROW_READY_MAX_MS } from "./growMotion.ts";

export type GrowReadiness = "wait" | "grow" | "today";

export type GrowFallbackReason = "disabled" | "face-loading" | "ineligible" | "printings-loading"
  | "printings-unavailable" | "tile-missing" | "art-loading" | "art-changed" | "tile-changed"
  | "decode-pending" | "decode-failed" | "paint-pending" | "sleeves-loading";

export interface GrowBlocker {
  objectId: number;
  reason: GrowFallbackReason;
  timedOut?: boolean;
}

export function reportGrowFallback(objectId: number, blocker: GrowBlocker): void {
  document.dispatchEvent(new CustomEvent("grow-fallback", { detail: { objectId, blocker } }));
}

export interface GrowDepartureMember {
  /** The renderer may change while the committed flight is still active. */
  watch(read: (now: number) => GrowReadiness, describe?: () => GrowBlocker): () => void;
  choice(): "grow" | "today" | undefined;
  blocker(): GrowBlocker | undefined;
  /** Undefined leaves a solo flight on its renderer's clock. */
  decide(now: number): GrowReadiness | undefined;
  leave(): void;
}

/** Flights in the same landing slot share their picture decision. Members
 * register at launch, including those still awaiting a renderer or face. */
export class GrowDeparture {
  private readonly members = new Set<DepartureWatch>();
  private deadline: number | undefined;
  private lastLook: number | undefined;
  private verdict: "grow" | "today" | undefined;
  private blockedBy: GrowBlocker | undefined;
  private soloChecked = false;

  constructor(readonly leaveAtMs: number) {}

  join(signal: AbortSignal): GrowDepartureMember {
    // A surface released during a group wait still shares its decision.
    if (this.soloChecked || this.verdict) return new GrowDeparture(this.leaveAtMs).join(signal);
    const member: DepartureWatch = { signal };
    this.members.add(member);
    return {
      watch: (read, describe) => {
        member.read = read;
        member.describe = describe;
        return () => {
          if (member.read === read) {
            member.read = undefined;
            member.describe = undefined;
          }
        };
      },
      choice: () => this.verdict,
      blocker: () => this.blockedBy,
      decide: (now) => this.decide(now),
      leave: () => { this.members.delete(member); },
    };
  }

  private activeMembers() {
    return [...this.members].filter(({ signal }) => !signal.aborted);
  }

  private decide(now: number): GrowReadiness | undefined {
    if (this.verdict) return this.verdict;
    const active = this.activeMembers();
    if (active.length === 0) return;
    // The face loader has its own timeout and can hand over to Classic. A
    // member still in that loader has never had a chance to prepare a tile.
    if (active.some(({ read }) => !read)) {
      this.deadline = undefined;
      this.lastLook = undefined;
      return "wait";
    }
    if (active.length < 2 && this.deadline === undefined) {
      this.soloChecked = true;
      return;
    }
    if (this.lastLook === now) return "wait";
    this.lastLook = now;
    // The commit can consume the original slot before any renderer sees it.
    // A cold batch still needs time to build a picture per frame and prepaint.
    this.deadline ??= Math.max(this.leaveAtMs, now) + GROW_READY_MAX_MS;
    const states = active.map(({ read }) => read?.(now) ?? "wait");
    if (states.every((state) => state === "grow")) return this.verdict = "grow";
    const refused = states.indexOf("today");
    if (refused >= 0 || now >= this.deadline) {
      const index = refused >= 0 ? refused : states.indexOf("wait");
      const blocker = active[index]?.describe?.();
      this.blockedBy = blocker && (refused >= 0 ? blocker : { ...blocker, timedOut: true });
      return this.verdict = "today";
    }
    return "wait";
  }
}

interface DepartureWatch {
  signal: AbortSignal;
  read?: (now: number) => GrowReadiness;
  describe?: () => GrowBlocker;
}

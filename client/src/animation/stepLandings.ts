import {
  type AnimationEvent,
  isGainOfSource,
  isLossOfHit,
  isPlayerDamageAnimationEvent,
  type StepEffect,
} from "./types.ts";

type Listener = () => void;

/** A lifelink gain (CR 120.3f): a gain the engine names the damaging source of. */
function isNamedGain(event: AnimationEvent): boolean {
  return event.type === "LifeChanged" && event.data.damage_source !== undefined && event.data.amount > 0;
}

/** One life pool's readings in a step. */
interface LifePool {
  /** In report order. */
  sequence: StepEffect[];
  at: Map<StepEffect, number>;
  /** Each reading's run of named gains announced together (itself alone if none). */
  runs: Map<StepEffect, StepEffect[]>;
}
interface Landing {
  landed: boolean;
  /** Its place in the order landings happen (`landingOrder`). */
  order: number;
  paint?: Listener;
  listeners: Set<Listener>;
}

let landings = 0;
/** How many reports have landed so far. A readout notes it when it mounts, to
 * tell a later landing from one that was over before it appeared. */
export function landingOrder(): number {
  return landings;
}

/** A failed renderer must not hold the action's commit indefinitely. Wall clock,
 * not pace-scaled: this also covers a late WebGL start or animation frame. */
export const HIT_LANDING_TIMEOUT_MS = 8000;

/** One step's actual paint reports. Entries exist before presentation starts,
 * so an immediate first hit cannot release changes waiting on later hits. */
export class StepLandings {
  private readonly hits = new Map<StepEffect, Landing>();
  private readonly lives = new Map<StepEffect, Landing>();
  /** Both halves of a reciprocal object-damage exchange, in event order. */
  private readonly pairs = new Map<StepEffect, readonly [StepEffect, StepEffect]>();
  private readonly pools = new Map<string, LifePool>();
  private readonly removals = new Map<StepEffect, Landing>();
  private readonly settled = new Set<Listener>();
  private pending = 0;
  private closed = false;

  constructor(effects: readonly StepEffect[]) {
    const outgoing = new Map<number, Map<number, StepEffect>>();
    for (const effect of effects) {
      const { event } = effect;
      if (event.type !== "DamageDealt" && event.type !== "GroupedDamageFlurry" && event.type !== "LifeChanged") continue;
      const entry = { landed: false, order: 0, listeners: new Set<Listener>() };
      if (event.type === "DamageDealt" || event.type === "GroupedDamageFlurry") {
        this.hits.set(effect, entry);
        if (event.type === "DamageDealt" && "Object" in event.data.target) {
          const { source_id, target } = event.data;
          const paired = outgoing.get(target.Object)?.get(source_id);
          if (paired) {
            const pair = [paired, effect] as const;
            this.pairs.set(paired, pair).set(effect, pair);
            outgoing.get(target.Object)!.delete(source_id);
          } else {
            let targets = outgoing.get(source_id);
            if (!targets) outgoing.set(source_id, targets = new Map());
            if (!targets.has(target.Object)) targets.set(target.Object, effect);
          }
        }
      } else if (event.type === "LifeChanged") {
        this.lives.set(effect, entry);
      }
    }
    this.pending = this.hits.size + this.lives.size;
  }

  get complete(): boolean { return this.pending === 0; }
  get cancelled(): boolean { return this.closed; }

  /** The other half this hit follows, if it follows one. A pair is led by the
   * half the card effects can strike, in either event order, else the first. */
  pairLead(effect: StepEffect, strikes: (hit: StepEffect) => boolean): StepEffect | undefined {
    const pair = this.pairs.get(effect);
    if (!pair) return undefined;
    const [first, second] = pair;
    const lead = !strikes(first) && strikes(second) ? second : first;
    return effect === lead ? undefined : lead;
  }

  /** The damage a hit's shake is sized by: its exchange's larger hit. */
  exchangeAmount(effect: StepEffect): number {
    const hits = this.pairs.get(effect) ?? [effect];
    return Math.max(...hits.map(({ event }) => event.type === "DamageDealt" ? event.data.amount : 0));
  }

  /** Whether this half hurts while its lead was prevented in full: it brings the exchange's burst, at the shared landing. */
  bringsBurst(effect: StepEffect, lead: StepEffect | undefined): boolean {
    return lead !== undefined && !this.followsShake(lead) && effect.event.type === "DamageDealt" && effect.event.data.amount > 0;
  }

  /** Whether this half shows only its number: the exchange shakes once, with its lead, unless that was prevented in full. */
  followsShake(lead: StepEffect | undefined): boolean {
    return lead?.event.type === "DamageDealt" && lead.event.data.amount > 0;
  }

  isPending(effect: StepEffect): boolean {
    return !this.closed && this.hits.get(effect)?.landed === false;
  }

  registerHit(effect: StepEffect, paint: Listener): Listener {
    const entry = this.hits.get(effect)!;
    if (!this.closed && !entry.landed) entry.paint = paint;
    return () => this.land(entry);
  }

  /** A removal that can finish before commit (a box or a graveyard flight). */
  registerRemoval(effect: StepEffect): Listener {
    let entry = this.removals.get(effect);
    if (!entry) {
      entry = { landed: false, order: 0, listeners: new Set() };
      if (!this.closed) {
        this.removals.set(effect, entry);
        this.pending += 1;
      }
    }
    const removal = entry;
    return () => this.land(removal);
  }

  private land(entry: Landing): void {
    if (this.closed || entry.landed) return;
    // Mark first: a presenter callback or store subscriber may re-enter.
    entry.landed = true;
    entry.order = ++landings;
    try {
      entry.paint?.();
      for (const listener of entry.listeners) listener();
    } finally {
      entry.paint = undefined;
      entry.listeners.clear();
      if (!this.closed) {
        this.pending -= 1;
        if (this.complete) this.notifySettled();
      }
    }
  }

  whenHit(effect: StepEffect, listener: Listener): () => void {
    return this.listen(this.hits.get(effect)!, listener);
  }

  /** Call `listener` with the landing's order: when this change lands, or now
   * if it already has. */
  whenLife(effect: StepEffect, listener: (order: number) => void): () => void {
    const entry = this.lives.get(effect)!;
    return this.listen(entry, () => listener(entry.order));
  }

  private listen(entry: Landing, listener: Listener): () => void {
    if (!this.closed) {
      if (entry.landed) listener();
      else entry.listeners.add(listener);
    }
    return () => { entry.listeners.delete(listener); };
  }

  /** `members` is the life pool the reading publishes to (the seat, or every seat of
   * its shared side): an earlier-reported reading of the same pool lands first. */
  presentLife(effect: StepEffect, paint: Listener, members?: readonly number[]): void {
    if (this.closed) return;
    const entry = this.lives.get(effect)!;
    entry.paint = paint;
    const event = effect.event;
    if (event.type !== "LifeChanged") return;
    const release = this.afterEarlierReadings(effect, members ?? [event.data.player_id], () => this.land(entry));
    // A named gain follows ALL of its source's hits, whoever they hit: the engine
    // reports a gain after the hits of its source on the paths measured. A gain is
    // paired by its source, never by seat (a self-aimed lifelink hit gains and
    // loses on one seat), so it skips the same-seat fallback below; with none of
    // the source's hits in the step it takes the all-hits wait, as any change with
    // no hit of its own (`releaseHitsOf`).
    const named = isNamedGain(event);
    let own: StepEffect | undefined;
    let first: StepEffect | undefined;
    if (!named) {
      for (const hit of this.hits.keys()) {
        if (isLossOfHit(event, hit.event)) { own = hit; break; }
        if (!first && isPlayerDamageAnimationEvent(hit.event, event.data.player_id)) first = hit;
      }
    }
    const cause = own ?? first;
    if (cause) {
      this.whenHit(cause, release);
    } else {
      // Count once instead of rescanning a large flurry on every report.
      let remaining = 1;
      const reported = () => { if (--remaining === 0) release(); };
      for (const hit of named ? this.releaseHitsOf(event) : this.hits.keys()) {
        if (this.hits.get(hit)!.landed) continue;
        remaining += 1;
        this.whenHit(hit, reported);
      }
      reported();
    }
  }

  /** The hits a named gain follows: the damage its source dealt. */
  private sourceHitsOf(event: AnimationEvent): StepEffect[] {
    const hits: StepEffect[] = [];
    for (const hit of this.hits.keys()) if (isGainOfSource(event, hit.event)) hits.push(hit);
    return hits;
  }

  /** The hits a named gain's release actually waits on: its source's hits in this
   * step, else (none of them here, as for a gain the report order moved onto a
   * flurry its source is not in) every hit of the step. `presentLife` releases on
   * this list. `pool` uses it for grouping after mapping paired hits to the same
   * exchange representative. */
  private releaseHitsOf(event: AnimationEvent): StepEffect[] {
    const own = this.sourceHitsOf(event);
    return own.length > 0 ? own : [...this.hits.keys()];
  }

  /** A pool's readings of this step in report order, with each reading's place in
   * it and the run of named gains it is announced with. Built once per pool. */
  private pool(members: readonly number[]): LifePool {
    const key = members.join(",");
    let pool = this.pools.get(key);
    if (pool) return pool;
    const sequence: StepEffect[] = [];
    for (const effect of this.lives.keys()) {
      const { event, sourceEventOrder } = effect;
      if (event.type === "LifeChanged" && sourceEventOrder !== undefined && members.includes(event.data.player_id)) {
        sequence.push(effect);
      }
    }
    sequence.sort((a, b) => a.sourceEventOrder! - b.sourceEventOrder!);
    const at = new Map<StepEffect, number>();
    const runs = new Map<StepEffect, StepEffect[]>();
    let run: StepEffect[] = [];
    let runHits: StepEffect[] = [];
    let runSeat = -1;
    sequence.forEach((effect, index) => {
      at.set(effect, index);
      const { event } = effect;
      if (event.type !== "LifeChanged" || !isNamedGain(event)) {
        run = [];
        runs.set(effect, [effect]);
        return;
      }
      // Both halves of a paired exchange land at one impact (the follower reports
      // from the lead's landing), so each half stands for its exchange's first-reported
      // hit; only the grouping needs one stand-in, not which half leads.
      const hits = this.releaseHitsOf(event).map((hit) => this.pairs.get(hit)?.[0] ?? hit);
      const continues = run.length > 0 && runSeat === event.data.player_id
        && hits.length === runHits.length && hits.every((hit, i) => hit === runHits[i]);
      if (!continues) {
        run = [];
        runHits = hits;
        runSeat = event.data.player_id;
      }
      run.push(effect);
      runs.set(effect, run);
    });
    pool = { sequence, at, runs };
    this.pools.set(key, pool);
    return pool;
  }

  /** CR 702.15e: the lifelink gains of one seat that the engine reports as separate
   * events but that one impact releases (matching impacts, adjacent in the pool's
   * report order). Each still publishes its own total. The HUD shows the sum once.
   * Gains join the same run when their release lists match with paired hits
   * mapped to the same exchange representative. A gain with no hit of its own
   * waits on every hit of the step, so it can join gains that wait on the same
   * flurry. The run ends at the first reading of another kind or seat, or with a
   * different mapped list.
   * `effect` alone when it has no run. */
  gainRun(effect: StepEffect, members: readonly number[]): readonly StepEffect[] {
    return this.pool(members).runs.get(effect) ?? [effect];
  }

  /** The HUD rejects a reading older than one it already shows for the same pool, so a
   * reading never lands before an earlier-reported reading of its pool in this step. The
   * returned function is the reading's own release; `then` runs once both it and its
   * immediate predecessor in the pool have landed, and a predecessor itself waits on its
   * own, so every earlier reading is covered with one wait each. Independent pools do not
   * wait on each other. Waits only point at lower report positions, so they cannot cycle. */
  private afterEarlierReadings(effect: StepEffect, members: readonly number[], then: Listener): Listener {
    let remaining = 1;
    const release = () => { if (--remaining === 0) then(); };
    const order = effect.sourceEventOrder;
    if (order === undefined) return release;
    const { sequence, at } = this.pool(members);
    let index = at.get(effect);
    if (index === undefined) return release;
    while (index > 0 && sequence[index - 1].sourceEventOrder! >= order) index -= 1;
    if (index > 0) {
      remaining += 1;
      this.listen(this.lives.get(sequence[index - 1])!, release);
    }
    return release;
  }

  whenSettled(listener: Listener): () => void {
    if (this.complete) listener();
    else this.settled.add(listener);
    return () => { this.settled.delete(listener); };
  }

  private notifySettled(): void {
    for (const listener of this.settled) listener();
    this.settled.clear();
  }

  /** Watchdog / a cancelled slam: finish through the same once-only reports. */
  finish(): void {
    for (const entry of this.hits.values()) this.land(entry);
    for (const entry of this.lives.values()) this.land(entry);
    for (const entry of this.removals.values()) this.land(entry);
  }

  /** A cancelled run drops totals just as animationStore.clearQueue does. */
  cancel(): void {
    this.closed = true;
    for (const entries of [this.hits, this.lives, this.removals]) {
      for (const entry of entries.values()) {
        entry.paint = undefined;
        entry.listeners.clear();
      }
    }
    this.pending = 0;
    this.notifySettled();
  }
}

const registries = new WeakMap<readonly StepEffect[], StepLandings>();
export function stepLandings(effects: readonly StepEffect[]): StepLandings {
  let registry = registries.get(effects);
  if (!registry || registry.cancelled) registries.set(effects, registry = new StepLandings(effects));
  return registry;
}

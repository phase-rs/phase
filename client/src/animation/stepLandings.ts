import { useAnimationStore } from "../stores/animationStore.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { isLossOfHit, isPlayerDamageAnimationEvent, type StepEffect } from "./types.ts";

type Listener = () => void;
interface Landing {
  landed: boolean;
  /** The effects pace it landed at, for a listener that subscribes later. */
  effectsPace: number;
  paint?: Listener;
  listeners: Set<Listener>;
}

/** The pace effects run at now: the Director's applied pace, or the speed
 * preference outside a run, times the Effects setting. */
export function currentEffectsPace(): number {
  const { animationSpeedMultiplier, pacingMultipliers } = usePreferencesStore.getState();
  return (useAnimationStore.getState().pace ?? animationSpeedMultiplier) * pacingMultipliers.effects;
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
  private readonly settled = new Set<Listener>();
  private pending = 0;
  private closed = false;

  constructor(effects: readonly StepEffect[]) {
    const outgoing = new Map<number, Map<number, StepEffect>>();
    for (const effect of effects) {
      const { event } = effect;
      if (event.type !== "DamageDealt" && event.type !== "GroupedDamageFlurry" && event.type !== "LifeChanged") continue;
      const entry = { landed: false, effectsPace: 0, listeners: new Set<Listener>() };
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

  isPending(effect: StepEffect): boolean {
    return !this.closed && this.hits.get(effect)?.landed === false;
  }

  registerHit(effect: StepEffect, paint: Listener): Listener {
    const entry = this.hits.get(effect)!;
    if (!this.closed && !entry.landed) entry.paint = paint;
    return () => this.land(entry);
  }

  private land(entry: Landing): void {
    if (this.closed || entry.landed) return;
    // Mark first: a presenter callback or store subscriber may re-enter.
    entry.landed = true;
    entry.effectsPace = currentEffectsPace();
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

  /** Call `listener` when this life change lands, or now if it has, with the
   * effects pace it landed at. */
  whenLife(effect: StepEffect, listener: (effectsPace: number) => void): () => void {
    const entry = this.lives.get(effect)!;
    return this.listen(entry, () => listener(entry.effectsPace));
  }

  private listen(entry: Landing, listener: Listener): () => void {
    if (!this.closed) {
      if (entry.landed) listener();
      else entry.listeners.add(listener);
    }
    return () => { entry.listeners.delete(listener); };
  }

  presentLife(effect: StepEffect, paint: Listener): void {
    if (this.closed) return;
    const entry = this.lives.get(effect)!;
    entry.paint = paint;
    const event = effect.event;
    if (event.type !== "LifeChanged") return;
    const hits = this.hits.keys();
    let own: StepEffect | undefined;
    let first: StepEffect | undefined;
    for (const hit of hits) {
      if (isLossOfHit(event, hit.event)) { own = hit; break; }
      if (!first && isPlayerDamageAnimationEvent(hit.event, event.data.player_id)) first = hit;
    }
    const cause = own ?? first;
    if (cause) {
      this.whenHit(cause, () => this.land(entry));
    } else {
      // Count once instead of rescanning a large flurry on every report.
      let remaining = 1;
      const reported = () => { if (--remaining === 0) this.land(entry); };
      for (const hit of this.hits.keys()) {
        if (this.hits.get(hit)!.landed) continue;
        remaining += 1;
        this.whenHit(hit, reported);
      }
      reported();
    }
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
  }

  /** A cancelled run drops totals just as animationStore.clearQueue does. */
  cancel(): void {
    this.closed = true;
    for (const entries of [this.hits, this.lives]) {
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

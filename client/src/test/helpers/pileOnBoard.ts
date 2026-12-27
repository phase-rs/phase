import { onTestFinished, vi } from "vitest";

import type { ChoreographyContext, ClassicPresenter } from "../../animation/presenters/types.ts";
import type { ObjectId } from "../../adapter/types.ts";
import { gameObjectFactory } from "../factories/gameObjectFactory.ts";

export const PILE_W = 63;
export const PILE_H = 88;

/** A laid-out element: happy-dom gives every node an empty box. */
export function boxed(el: HTMLElement, box: DOMRect): HTMLElement {
  el.getBoundingClientRect = () => box;
  Object.defineProperty(el, "offsetWidth", { configurable: true, value: box.width });
  Object.defineProperty(el, "offsetHeight", { configurable: true, value: box.height });
  return el;
}

/** Runeclaw Bear, as printed: {1}{G} for a 2/2 green Bear creature. */
export function runeclawBear(id: ObjectId) {
  return gameObjectFactory.withId(id).named("Runeclaw Bear").creature(2, 2).withCost(["Green"], 1).colored("Green")
    .onBattlefield()
    .params({
      card_types: { subtypes: ["Bear"] },
      display_visible_to_viewer: true,
      owner: 1,
      controller: 1,
    }).build();
}

/** One card on the board. */
export function cardOnBoard(id: ObjectId, left = 400, top = 100): HTMLElement {
  const card = boxed(document.createElement("div"), new DOMRect(left, top, PILE_W, PILE_H));
  card.dataset.permanentCard = String(id);
  document.body.append(card);
  onTestFinished(() => card.remove());
  return card;
}

/** A collapsed pile as `GroupedPermanentDisplay` draws one: its first card and the button that counts it. */
export function pileOnBoard(ids: readonly ObjectId[], { left = 400, top = 100, text = `×${ids.length}` } = {}) {
  const visual = document.createElement("div");
  visual.dataset.groupVisual = "";
  const pile = boxed(document.createElement("div"), new DOMRect(left, top, PILE_W, PILE_H));
  pile.dataset.permanentCard = String(ids[0]);
  pile.dataset.groupedIds = ids.join(" ");
  const count = boxed(document.createElement("button"), new DOMRect(left + 4, top + 16, 20, 20));
  count.dataset.permanentCount = "pile";
  count.textContent = text;
  visual.append(pile, count);
  document.body.append(visual);
  onTestFinished(() => visual.remove());
  return { pile, count };
}

export interface AnimateCall {
  target: HTMLElement;
  frames: Keyframe[];
  duration: number;
  cancelled: boolean;
}

/** Records every Web Animation for the rest of the file; each finishes when its time is up on the test's clock,
 *  unless it is cancelled first. */
export function recordAnimations(): AnimateCall[] {
  const calls: AnimateCall[] = [];
  Object.defineProperty(HTMLElement.prototype, "animate", {
    configurable: true,
    value(this: HTMLElement, frames: Keyframe[], timing: KeyframeAnimationOptions) {
      const duration = Number(timing.duration);
      const call: AnimateCall = { target: this, frames, duration, cancelled: false };
      calls.push(call);
      const done = setTimeout(() => animation.onfinish?.(), duration + Number(timing.delay ?? 0));
      const animation = {
        effect: { setKeyframes: (updated: Keyframe[]) => { call.frames = updated; } },
        onfinish: null as (() => void) | null,
        cancel: () => {
          call.cancelled = true;
          clearTimeout(done);
        },
      };
      return animation;
    },
  });
  return calls;
}

/** A presenter that records what it is asked for, over a 1000 × 800 board. */
export function choreographyContext(overrides: Partial<ChoreographyContext> = {}) {
  const explosion = vi.fn();
  const spawnDeathClone = vi.fn();
  const queuePendingDeath = vi.fn();
  const present = vi.fn();
  const classic = {
    presentingBounds: () => ({ left: 0, top: 0, right: 1000, bottom: 800 }),
    particles: { explosion },
    spawnDeathClone,
    queuePendingDeath,
    snapshotRect: () => undefined,
    registryRect: () => undefined,
    objectPosition: () => null,
    quietRemovalPosition: () => null,
    center: (rect: DOMRect) => ({ x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 }),
    scheduleStepTimeout: (run: () => void, delay: number) => void setTimeout(run, delay),
  } as unknown as ClassicPresenter;
  const context: ChoreographyContext = {
    stepEffects: [], owningStepMs: 400, snapshotSeq: 1, pace: 1, vfxQuality: "full", reduceMotion: false,
    classic, cardVfx: { available: false, present, presentBlow: (_spec, run) => run }, ...overrides,
  };
  return { context, explosion, spawnDeathClone, queuePendingDeath, present };
}

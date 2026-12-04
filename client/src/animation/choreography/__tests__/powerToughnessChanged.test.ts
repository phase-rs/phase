import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { GameEvent, GameObject } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import type { ChoreographyContext, ClassicPresenter } from "../../presenters/types.ts";
import { presentEffect } from "../index.ts";

// Giant Growth: "Target creature gets +3/+3 until end of turn."
// Infest: "All creatures get -2/-2 until end of turn."
// Inside Out: "Switch target creature's power and toughness until end of turn.\nDraw a card."
// Grizzly Bears is a textless 2/2; these are supplied engine readings, not client rules.
function bear(id = 7, incarnation = 0): GameObject {
  return Object.assign(gameObjectFactory.creature(2, 2).onBattlefield().withId(id).named("Grizzly Bears").build(), { incarnation });
}
function seed(...objects: GameObject[]) { useGameStore.setState({ gameState: gameStateFactory.withObjects(...objects).build() }); }
function event(id = 7, incarnation: unknown = 0, deltas = [3, 3]): GameEvent {
  return JSON.parse(JSON.stringify({ type: "PowerToughnessChanged", data: {
    object_id: id, incarnation, kind: "BoundaryPresentation", power: 5, toughness: 5,
    power_delta: deltas[0], toughness_delta: deltas[1],
  } })) as GameEvent;
}
type ContextOptions = Partial<ChoreographyContext> & { presentationLifetime?: AbortSignal };
function context(overrides: ContextOptions = {}): ChoreographyContext {
  return { stepEffects: [], owningStepMs: 150, snapshotSeq: 1, pace: 1, vfxQuality: "full", reduceMotion: false,
    classic: {} as ClassicPresenter, cardVfx: { available: false, present: vi.fn(), presentBlow: () => () => {} }, ...overrides };
}
function show(value = event(), options: ContextOptions = {}, duration = 150) {
  presentEffect({ event: value, duration }, context(options));
}
function mount(id = 7, incarnation = 0, grouped?: string) {
  const card = document.createElement("div");
  card.dataset.permanentCard = String(id); card.dataset.objectId = String(id); card.dataset.objectIncarnation = String(incarnation);
  if (grouped) card.dataset.groupedOccurrences = grouped;
  document.body.append(card); return card;
}
interface Record { element: HTMLElement; frames: Keyframe[]; timing: KeyframeAnimationOptions; handle: Animation }
let records: Record[];
let prior: PropertyDescriptor | undefined;
beforeEach(() => {
  records = []; useGameStore.getState().reset();
  prior = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "animate");
  Object.defineProperty(HTMLElement.prototype, "animate", { configurable: true, value: function(this: HTMLElement, frames: Keyframe[], timing: KeyframeAnimationOptions) {
    const handle = { onfinish: null, oncancel: null, cancel: vi.fn() } as unknown as Animation;
    records.push({ element: this, frames, timing, handle }); return handle;
  } });
});
afterEach(() => {
  useGameStore.getState().reset(); document.body.replaceChildren(); vi.restoreAllMocks();
  if (prior) Object.defineProperty(HTMLElement.prototype, "animate", prior); else Reflect.deleteProperty(HTMLElement.prototype, "animate");
});
function finish(record: Record) { record.handle.onfinish?.call(record.handle, new Event("finish") as AnimationPlaybackEvent); }

describe("real registry settled P/T", () => {
  it("formats supplied signed deltas, captures pace and retains both-handle ownership", () => {
    seed(bear()); mount();
    const subscription = vi.spyOn(useGameStore, "subscribe");
    const disconnect = vi.spyOn(MutationObserver.prototype, "disconnect");
    const parent = new AbortController();
    const add = vi.spyOn(parent.signal, "addEventListener");
    const remove = vi.spyOn(parent.signal, "removeEventListener");
    show(event(7, 0, [3, -3]), { presentationLifetime: parent.signal });
    expect(document.querySelector("[data-pt-float]")?.textContent).toBe("+3/−3");
    expect(records.map(r => r.timing.duration)).toEqual([900, 700]);
    expect(subscription).toHaveBeenCalledTimes(1);
    expect(add).toHaveBeenCalledExactlyOnceWith("abort", expect.any(Function), { once: true });
    finish(records[1]);
    expect(document.querySelector("[data-pt-float]")).not.toBeNull(); expect(disconnect).not.toHaveBeenCalled();
    expect(remove).not.toHaveBeenCalled();
    finish(records[0]);
    expect(document.querySelector("[data-pt-float]")).toBeNull(); expect(disconnect).toHaveBeenCalledTimes(1);
    expect(remove).toHaveBeenCalledExactlyOnceWith("abort", add.mock.calls[0][1]);
    parent.abort();
    expect(remove).toHaveBeenCalledTimes(1);
    seed(bear(7, 1));
    expect(records[0].handle.cancel).not.toHaveBeenCalled();
    mount(8, 2); seed(bear(8, 2)); show(event(8, 2, [-2, -2]), { pace: 0.5 }, 300);
    expect(records[3].timing.duration).toBe(700);
    expect(JSON.stringify(records[3].frames)).toContain("100,116,139");
  });

  it("fails closed for unknown/stale/unsafe identity with a valid zero-epoch control", () => {
    seed(bear()); const card = mount(7, 0, "7:0");
    const missing = event();
    if (missing.type !== "PowerToughnessChanged") throw new Error("P/T fixture");
    Reflect.deleteProperty(missing.data, "incarnation");
    show(missing);
    for (const stamp of [-1, 1, Number.MAX_SAFE_INTEGER + 1]) show(event(7, stamp));
    show(event(Number.MAX_SAFE_INTEGER + 1, 0));
    expect(records).toEqual([]);
    card.dataset.objectIncarnation = "1"; show(); expect(records).toEqual([]);
    card.dataset.objectIncarnation = "0"; show(); expect(records).toHaveLength(2);
    expect(document.querySelector("[data-pt-float]")?.textContent).toBe("+3/+3");
  });

  it.each(["reduced", "minimal"])("keeps a still number and outline for %s", mode => {
    seed(bear()); mount(); show(event(), mode === "reduced" ? { reduceMotion: true } : { vfxQuality: "minimal" });
    expect(records).toHaveLength(2); expect(records[0].frames.every(f => f.translate === "0 0" || f.translate === "0 0px")).toBe(true);
    expect(records[1].frames).toEqual([{ outline: "2px solid rgba(251,191,36,.85)" }, { outline: "2px solid rgba(251,191,36,.85)" }]);
    show(event(), { owningStepMs: 0 }, 0); expect(records[3].timing.duration).toBe(120);
  });

  it.each(["successor", "departure", "phased", "phased indirectly", "missing"])("retires only the affected running occurrence on %s", reason => {
    seed(bear(), bear(8, 2)); mount(); mount(8, 2);
    const parent = new AbortController();
    const add = vi.spyOn(parent.signal, "addEventListener");
    const remove = vi.spyOn(parent.signal, "removeEventListener");
    show(event(), { presentationLifetime: parent.signal });
    show(event(8, 2), { presentationLifetime: parent.signal });
    expect(records).toHaveLength(4);
    expect(add).toHaveBeenCalledTimes(2);
    seed(bear(), bear(8, 2)); expect(records[0].handle.cancel).not.toHaveBeenCalled();
    finish(records[1]); // Float-only interval still owns its occurrence subscription.
    const changed = bear();
    if (reason === "successor") Object.assign(changed, { incarnation: 1 });
    if (reason === "departure") changed.zone = "Hand";
    if (reason === "phased" || reason === "phased indirectly") {
      changed.phase_status = { status: "PhasedOut", cause: reason === "phased" ? "Directly" : "Indirectly" };
    }
    seed(...(reason === "missing" ? [bear(8, 2)] : [changed, bear(8, 2)]));
    expect(records[0].handle.cancel).toHaveBeenCalledTimes(1);
    expect(remove).toHaveBeenCalledExactlyOnceWith("abort", add.mock.calls[0][1]);
    expect(records[2].handle.cancel).not.toHaveBeenCalled(); expect(records[3].handle.cancel).not.toHaveBeenCalled();
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(1);
    finish(records[2]); finish(records[3]);
    expect(remove).toHaveBeenCalledTimes(2);
    expect(remove).toHaveBeenNthCalledWith(2, "abort", add.mock.calls[1][1]);
    parent.abort();
    expect(remove).toHaveBeenCalledTimes(2);
    seed(bear(7, 1), bear(8, 2)); document.querySelector<HTMLElement>('[data-object-id="7"]')!.dataset.objectIncarnation = "1";
    show(event(7, 1)); expect(records).toHaveLength(6);
  });

  it("watches the captured grouped root, never migrating work on regroup/remount", async () => {
    seed(bear(), bear(8, 2)); const root = mount(7, 0, "7:0 8:2"); show(event(8, 2));
    expect(records).toHaveLength(2); root.dataset.groupedOccurrences = "7:0";
    await Promise.resolve();
    expect(records.every(r => vi.mocked(r.handle.cancel).mock.calls.length === 1)).toBe(true);
    expect(document.querySelector("[data-pt-float]")).toBeNull();
    root.dataset.groupedOccurrences = "7:0 8:2"; show(event(8, 2)); expect(records).toHaveLength(4);
    root.remove(); mount(7, 0, "7:0 8:2"); await Promise.resolve();
    expect(records[2].handle.cancel).toHaveBeenCalledTimes(1);
  });

  it("pre-abort retains nothing; later abort detaches watches and permits fresh work", () => {
    seed(bear()); mount(); const controller = new AbortController(); controller.abort();
    const subscribe = vi.spyOn(useGameStore, "subscribe");
    const preAdd = vi.spyOn(controller.signal, "addEventListener");
    const preRemove = vi.spyOn(controller.signal, "removeEventListener");
    show(event(), { presentationLifetime: controller.signal }); expect(records).toEqual([]); expect(subscribe).not.toHaveBeenCalled();
    expect(preAdd).not.toHaveBeenCalled();
    expect(preRemove).not.toHaveBeenCalled();
    // A hand-driven signal: happy-dom's own `once` handling also calls removeEventListener, which would hide whether
    // the choreography detaches by itself, so this signal only records what the choreography does and fires on demand.
    const add = vi.fn(); const remove = vi.fn();
    const live = { aborted: false, addEventListener: add, removeEventListener: remove } as unknown as AbortSignal;
    show(event(), { presentationLifetime: live }); expect(records).toHaveLength(2);
    expect(add).toHaveBeenCalledExactlyOnceWith("abort", expect.any(Function), { once: true });
    expect(remove).not.toHaveBeenCalled();
    const onAbort = add.mock.calls[0][1] as () => void;
    onAbort(); onAbort(); // a repeated abort must not cancel or detach twice
    expect(records[0].handle.cancel).toHaveBeenCalledTimes(1); expect(records[1].handle.cancel).toHaveBeenCalledTimes(1);
    expect(remove).toHaveBeenCalledExactlyOnceWith("abort", onAbort);
    expect(document.querySelector("[data-pt-float]")).toBeNull(); show(); expect(records).toHaveLength(4);
  });
});

it("suppresses absent objects/elements/WAAPI beside a valid Bears presentation", () => {
  seed(bear(), bear(8, 2)); mount();
  show(event(9, 0)); // No engine object.
  show(event(8, 2)); // No rendered representative.
  const card = mount(8, 2);
  Object.defineProperty(card, "animate", { configurable: true, value: undefined });
  show(event(8, 2));
  for (const cause of ["Directly", "Indirectly"] as const) {
    const phased = bear();
    phased.phase_status = { status: "PhasedOut", cause };
    seed(phased, bear(8, 2));
    show(); // Neither phasing cause admits a new presentation.
  }
  seed(bear(), bear(8, 2));
  expect(records).toEqual([]);
  show(); expect(records).toHaveLength(2);
  expect(document.querySelector("[data-pt-float]")?.textContent).toBe("+3/+3");
});

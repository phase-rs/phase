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

  it("regroup or remount ends only the halo; the number stays until its own animation ends", async () => {
    seed(bear(), bear(8, 2)); const root = mount(7, 0, "7:0 8:2"); show(event(8, 2));
    expect(records).toHaveLength(2); root.dataset.groupedOccurrences = "7:0";
    await Promise.resolve();
    // records[0] is the number, records[1] the halo on the element that no longer shows the token.
    expect(records[0].handle.cancel).not.toHaveBeenCalled();
    expect(records[1].handle.cancel).toHaveBeenCalledTimes(1);
    expect(document.querySelector("[data-pt-float]")?.textContent).toBe("+3/+3");
    finish(records[0]);
    expect(document.querySelector("[data-pt-float]")).toBeNull();
    // Nothing migrates: a fresh presentation after the regroup is a new glow on the element that shows the token.
    root.dataset.groupedOccurrences = "7:0 8:2"; show(event(8, 2)); expect(records).toHaveLength(4);
    root.remove(); mount(7, 0, "7:0 8:2"); await Promise.resolve();
    expect(records[3].handle.cancel).toHaveBeenCalledTimes(1);
    expect(records[2].handle.cancel).not.toHaveBeenCalled();
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(1);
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

describe("mass pump cost (F1)", () => {
  const SIZE = 200;
  const ids = Array.from({ length: SIZE }, (_, i) => 100 + i);

  it("shares one observer and one store subscription however many creatures glow", () => {
    seed(...ids.map(i => bear(i))); for (const i of ids) mount(i);
    const observers = vi.spyOn(globalThis, "MutationObserver");
    const subscribe = vi.spyOn(useGameStore, "subscribe");
    const disconnect = vi.spyOn(MutationObserver.prototype, "disconnect");
    const parent = new AbortController();
    for (const i of ids) show(event(i, 0, [0, 2]), { presentationLifetime: parent.signal });
    expect(records).toHaveLength(2 * SIZE);
    expect(observers).toHaveBeenCalledTimes(1);
    expect(subscribe).toHaveBeenCalledTimes(1);
    expect(disconnect).not.toHaveBeenCalled();
    parent.abort();
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(0);
    expect(disconnect).toHaveBeenCalledTimes(1);
  });

  it("scans the document once per wake, not once per glow", () => {
    seed(...ids.map(i => bear(i))); for (const i of ids) mount(i);
    for (const i of ids) show(event(i, 0, [0, 2]));
    const scan = vi.spyOn(document, "querySelectorAll");
    const find = vi.spyOn(document, "querySelector");
    seed(...ids.map(i => bear(i)));
    expect(scan).toHaveBeenCalledTimes(1);
    expect(find).not.toHaveBeenCalled();
    expect(records.every(r => vi.mocked(r.handle.cancel).mock.calls.length === 0)).toBe(true);
  });

  it("does not wake itself by adding or removing its own numbers", async () => {
    seed(...ids.map(i => bear(i))); for (const i of ids) mount(i);
    for (const i of ids) show(event(i, 0, [0, 2]));
    await Promise.resolve();
    const scan = vi.spyOn(document, "querySelectorAll");
    finish(records[0]); // Removes one number.
    await Promise.resolve();
    expect(scan).not.toHaveBeenCalled();
    mount(999, 0); // A foreign change does wake the shared watcher, once.
    await Promise.resolve();
    expect(scan).toHaveBeenCalledTimes(1);
  });

  it("measures every card of a step before the first number is added", () => {
    seed(...ids.map(i => bear(i))); for (const i of ids) mount(i);
    const numbersAtMeasure: number[] = [];
    const measure = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function () {
      numbersAtMeasure.push(document.querySelectorAll("[data-pt-float]").length);
      return new DOMRect();
    });
    const step = [] as ChoreographyContext["stepEffects"];
    for (const i of ids) show(event(i, 0, [0, 2]), { stepEffects: step });
    expect(records).toHaveLength(2 * SIZE);
    expect(measure.mock.calls.length).toBeGreaterThanOrEqual(SIZE);
    expect(numbersAtMeasure.every(count => count === 0)).toBe(true);
  });

  it("draws one number and one halo per distinct change on a stack of tokens", () => {
    const tokens = Array.from({ length: 400 }, (_, i) => 1000 + i);
    seed(...tokens.map(i => bear(i)));
    mount(tokens[0], 0, tokens.map(i => `${i}:0`).join(" "));
    const step = [] as ChoreographyContext["stepEffects"];
    for (const i of tokens) show(event(i, 0, [0, 2]), { stepEffects: step });
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(1);
    expect(document.querySelector("[data-pt-float]")?.textContent).toBe("+0/+2");
    expect(records).toHaveLength(2);
    for (const i of tokens.slice(0, 200)) show(event(i, 0, [1, 1]), { stepEffects: step });
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(2);
    expect(records).toHaveLength(4);
  });

  // Secure the Wastes (X=5) makes five equal Warrior tokens drawn as one stack; Incremental Growth puts
  // one, two and three +1/+1 counters on three of them, so the engine reads +1/+1, +2/+2 and +3/+3.
  describe("distinct readings on one collapsed stack", () => {
    const warriors = [4001, 4002, 4003, 4004, 4005];
    function setup(reduceMotion: boolean) {
      seed(...warriors.map(i => bear(i)));
      mount(warriors[0], 0, warriors.map(i => `${i}:0`).join(" "));
      vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(new DOMRect(100, 200, 80, 110));
      const step = [] as ChoreographyContext["stepEffects"];
      show(event(4001, 0, [1, 1]), { stepEffects: step, reduceMotion });
      show(event(4002, 0, [2, 2]), { stepEffects: step, reduceMotion });
      show(event(4003, 0, [3, 3]), { stepEffects: step, reduceMotion });
      return [...document.querySelectorAll<HTMLElement>("[data-pt-float]")].map(label => {
        const rise = records.find(r => r.element === label)!;
        return { text: label.textContent, top: label.style.top, left: label.style.left, delay: rise.timing.delay ?? 0 };
      });
    }
    const places = (labels: ReturnType<typeof setup>) => labels.map(l => `${l.left}|${l.top}|${l.delay}`);

    it("never starts two numbers at the same place and time", () => {
      const labels = setup(false);
      expect(labels.map(l => l.text)).toEqual(["+1/+1", "+2/+2", "+3/+3"]);
      expect(new Set(places(labels)).size).toBe(3);
      expect(labels.map(l => l.top)).toEqual(["200px", "232px", "264px"]);
    });

    it("stacks the numbers without moving them under reduced motion", () => {
      const labels = setup(true);
      expect(new Set(places(labels)).size).toBe(3);
      for (const label of document.querySelectorAll<HTMLElement>("[data-pt-float]")) {
        const rise = records.find(r => r.element === label)!;
        expect(rise.frames.every(f => f.translate === "0 0" || f.translate === "0 0px")).toBe(true);
      }
    });

    it("still shares one number among equal readings", () => {
      seed(...warriors.map(i => bear(i)));
      mount(warriors[0], 0, warriors.map(i => `${i}:0`).join(" "));
      vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(new DOMRect(100, 200, 80, 110));
      const step = [] as ChoreographyContext["stepEffects"];
      for (const i of warriors) show(event(i, 0, [1, 1]), { stepEffects: step });
      expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(1);
      show(event(4001, 0, [2, 2]), { stepEffects: step });
      expect(document.querySelectorAll<HTMLElement>("[data-pt-float]")[1].style.top).toBe("232px");
    });
  });

  it("gives a token read three times in one step three different rows", () => {
    seed(bear(5001), bear(5002));
    mount(5001, 0, "5001:0 5002:0");
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(new DOMRect(100, 200, 80, 110));
    const step = [] as ChoreographyContext["stepEffects"];
    for (let i = 0; i < 3; i++) show(event(5001, 0, [1, 1]), { stepEffects: step });
    const tops = [...document.querySelectorAll<HTMLElement>("[data-pt-float]")].map(l => l.style.top);
    expect(tops).toEqual(["200px", "232px", "264px"]);
  });

  // Giant Growth on Wall of Roots, then its "Put a -0/-1 counter on this creature: Add {G}" while the first number shows.
  it.each([
    [true, "232px"],
    [false, "200px"],
  ])("gives a later step its own row only when numbers stand still (reduced motion %s)", (reduceMotion, secondTop) => {
    seed(bear(6001));
    mount(6001, 0);
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(new DOMRect(100, 200, 80, 110));
    show(event(6001, 0, [3, 3]), { stepEffects: [], reduceMotion });
    show(event(6001, 0, [0, -1]), { stepEffects: [], reduceMotion });
    const labels = [...document.querySelectorAll<HTMLElement>("[data-pt-float]")];
    expect(labels.map(l => [l.textContent, l.style.top])).toEqual([["+3/+3", "200px"], ["+0/−1", secondTop]]);
  });

  it("keeps two identical pumps on one token separate and layers the numbers above the board", () => {
    seed(bear(3001), bear(3002));
    mount(3001, 0, "3001:0 3002:0");
    const step = [] as ChoreographyContext["stepEffects"];
    show(event(3001, 0, [0, 2]), { stepEffects: step });
    show(event(3001, 0, [0, 2]), { stepEffects: step });
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(2);
    expect(document.querySelector<HTMLElement>("[data-pt-float-layer]")?.style.zIndex).toBe("60");
  });

  it("keeps a shared glow while any token of the stack is live and retires it with the last", () => {
    const tokens = [2001, 2002, 2003];
    seed(...tokens.map(i => bear(i)));
    mount(tokens[0], 0, tokens.map(i => `${i}:0`).join(" "));
    const step = [] as ChoreographyContext["stepEffects"];
    for (const i of tokens) show(event(i, 0, [0, 2]), { stepEffects: step });
    expect(records).toHaveLength(2);
    show(event(2001, 0, [0, 2])); // A later step is a separate pump and gets its own glow.
    expect(records).toHaveLength(4);
    seed(bear(2002), bear(2003)); // Rendered element still lists all three; only the first object left.
    expect(records[0].handle.cancel).not.toHaveBeenCalled();
    seed();
    expect(records[0].handle.cancel).toHaveBeenCalledTimes(1);
    expect(document.querySelector("[data-pt-float]")).toBeNull();
  });
});

// The commit that follows a step re-renders the board: a pumped token leaves its collapsed stack for a card of its own.
describe("stack split at commit (entry 44)", () => {
  /** The board after the commit: token `split` now has its own card; the stack lists the rest. */
  function commitSplit(stack: HTMLElement, rest: string, split: number) {
    stack.dataset.groupedOccurrences = rest;
    return mount(split, 0);
  }
  const labelOf = () => document.querySelector("[data-pt-float]");

  // Secure the Wastes (X=5): five Warrior tokens in one stack. Giant Growth on one of them.
  it.each([["full", { vfxQuality: "full" as const }], ["minimal", { vfxQuality: "minimal" as const }], ["reduced motion", { reduceMotion: true }]])(
    "keeps the number of a token split off the stack until it ends (%s)", async (_name, mode) => {
      const ids = [4101, 4102, 4103, 4104, 4105];
      seed(...ids.map(i => bear(i)));
      const stack = mount(4101, 0, ids.map(i => `${i}:0`).join(" "));
      show(event(4103, 0, [3, 3]), mode);
      expect(labelOf()?.textContent).toBe("+3/+3");
      const split = commitSplit(stack, "4101:0 4102:0 4104:0 4105:0", 4103);
      await Promise.resolve();
      expect(labelOf()?.textContent).toBe("+3/+3");
      expect(records[0].handle.cancel).not.toHaveBeenCalled();
      expect(records[1].handle.cancel).toHaveBeenCalledTimes(1); // the halo was on the stack, which no longer shows the token
      expect(split.isConnected).toBe(true);
      finish(records[0]);
      expect(labelOf()).toBeNull();
    });

  it("keeps all three Incremental Growth numbers through the split and releases the rows at the end", async () => {
    const ids = [4201, 4202, 4203, 4204, 4205];
    seed(...ids.map(i => bear(i)));
    const stack = mount(4201, 0, ids.map(i => `${i}:0`).join(" "));
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(new DOMRect(100, 200, 80, 110));
    const step = [] as ChoreographyContext["stepEffects"];
    show(event(4202, 0, [1, 1]), { stepEffects: step });
    show(event(4203, 0, [2, 2]), { stepEffects: step });
    show(event(4204, 0, [3, 3]), { stepEffects: step });
    mount(4202, 0); mount(4203, 0); mount(4204, 0);
    stack.dataset.groupedOccurrences = "4201:0 4205:0";
    await Promise.resolve();
    const labels = [...document.querySelectorAll<HTMLElement>("[data-pt-float]")];
    expect(labels.map(l => [l.textContent, l.style.top])).toEqual([["+1/+1", "200px"], ["+2/+2", "232px"], ["+3/+3", "264px"]]);
    for (const r of records.filter(r => r.element === labels[0] || r.element === labels[1] || r.element === labels[2])) finish(r);
    expect(labelOf()).toBeNull();
    // Rows are free again: a later pump on the same stack starts in the first row.
    // Same step array: a leaked row would push this number down (moving numbers only count their own step's rows).
    show(event(4205, 0, [1, 1]), { stepEffects: step });
    expect(document.querySelector<HTMLElement>("[data-pt-float]")?.style.top).toBe("200px");
  });

  it("gives two tokens split from one stack their own numbers and leaks nothing", async () => {
    const ids = [4301, 4302, 4303, 4304];
    seed(...ids.map(i => bear(i)));
    const stack = mount(4301, 0, ids.map(i => `${i}:0`).join(" "));
    const observers = vi.spyOn(globalThis, "MutationObserver");
    const subscribe = vi.spyOn(useGameStore, "subscribe");
    const disconnect = vi.spyOn(MutationObserver.prototype, "disconnect");
    const step = [] as ChoreographyContext["stepEffects"];
    show(event(4302, 0, [3, 3]), { stepEffects: step });
    show(event(4303, 0, [0, 2]), { stepEffects: step });
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(2);
    mount(4302, 0); mount(4303, 0); stack.dataset.groupedOccurrences = "4301:0 4304:0";
    await Promise.resolve();
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(2);
    expect(observers).toHaveBeenCalledTimes(1);
    expect(subscribe).toHaveBeenCalledTimes(1);
    expect(disconnect).not.toHaveBeenCalled();
    for (const r of records) finish(r);
    expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(0);
    expect(disconnect).toHaveBeenCalledTimes(1);
  });

  it("still retires the number when the split token dies or is phased out, or the presentation is aborted", async () => {
    for (const how of ["dies", "phases", "aborts"] as const) {
      records.length = 0;
      const ids = [4401, 4402];
      seed(...ids.map(i => bear(i)));
      const stack = mount(4401, 0, "4401:0 4402:0");
      const parent = new AbortController();
      show(event(4402, 0, [3, 3]), { presentationLifetime: parent.signal });
      commitSplit(stack, "4401:0", 4402);
      await Promise.resolve();
      expect(labelOf()).not.toBeNull();
      if (how === "dies") seed(bear(4401));
      if (how === "phases") seed(bear(4401), Object.assign(bear(4402), { phase_status: { status: "PhasedOut" as const, cause: "Directly" as const } }));
      if (how === "aborts") parent.abort();
      expect(labelOf()).toBeNull();
      expect(records[0].handle.cancel).toHaveBeenCalledTimes(1);
      document.body.replaceChildren();
    }
  });
});

it("copies a step's events once for the whole step, not once per effect, when Card VFX is available", () => {
  const ids = Array.from({ length: 2000 }, (_, i) => 9000 + i);
  seed(...ids.map(i => bear(i)));
  const step = [] as ChoreographyContext["stepEffects"];
  const copy = vi.spyOn(step, "map");
  const present = vi.fn();
  for (const i of ids) show(event(i, 0, [1, 1]), { stepEffects: step, cardVfx: { available: true, present, presentBlow: () => () => {} } });
  expect(copy).toHaveBeenCalledTimes(1);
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

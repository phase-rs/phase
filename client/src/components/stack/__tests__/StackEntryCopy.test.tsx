import { useRef } from "react";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";

import { StackEntry } from "../StackEntry.tsx";
import { getStackCardSize } from "../../board/boardSizing.ts";
import { stackChipFontPx, stackCopyTagTopPx, stackFanStepPx } from "../stackLayout.ts";
import { COPY_PEEL_MS, useCopyPeel } from "../useCopyPeel.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import type { GameEvent, StackEntry as StackEntryType, StackEntryDisplay } from "../../../adapter/types.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));

const motionState = vi.hoisted(() => ({ reduced: false }));
vi.mock("framer-motion", async (importOriginal) => ({
  ...await importOriginal<typeof import("framer-motion")>(),
  useReducedMotion: () => motionState.reduced,
}));

// Lightning Bolt (12) and a copy Reverberate made of it (20). Grapeshot's storm
// makes the two copies in its own test below.
const copied = (object_id: number, card_id = 1): GameEvent => ({
  type: "SpellCopied",
  data: { card_id, controller: 0, object_id, original_id: 12 },
});

/** The events of an update whose animations play. */
const announce = (...events: GameEvent[]) => ({ announcedEvents: events, presentedEvents: new Set(events) });

const motionQuery = Object.assign(new EventTarget(), { matches: false });
/** The system's reduced motion setting turned on in mid-game. */
const reduceMotion = () => {
  motionQuery.matches = true;
  motionQuery.dispatchEvent(new Event("change"));
};

const animate = vi.fn((_frames: Keyframe[], _options: KeyframeAnimationOptions) => ({ cancel: vi.fn() }) as unknown as Animation);
/** How the copy came in: lifted off the original, or as any entry arrives. */
const motions = () => animate.mock.calls.map(([frames]) => (frames.length === 3 ? "lifts off" : "arrives"));

function Entry({ id, speed = 1 }: { id: number; speed?: number }) {
  const ref = useRef<HTMLDivElement>(null);
  const flies = useCopyPeel(id, ref, speed);
  return <div ref={ref} data-stack-entry={id} data-flies={String(flies)} />;
}

/** Longer than a new flight would need to start: it waits for three still frames. */
const someFrames = async () => {
  for (let i = 0; i < 8; i++) await new Promise(requestAnimationFrame);
};

const flies = (container: HTMLElement, id: number) => container.querySelector(`[data-stack-entry="${id}"]`)?.getAttribute("data-flies");

beforeEach(() => {
  useGameStore.getState().reset();
  animate.mockClear();
  motionState.reduced = false;
  motionQuery.matches = false;
  vi.stubGlobal("matchMedia", () => motionQuery);
  HTMLElement.prototype.animate = animate as unknown as HTMLElement["animate"];
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  delete (HTMLElement.prototype as Partial<HTMLElement>).animate;
});

describe("a copied spell lifts off the original", () => {
  it("flies from the original to its own place", async () => {
    useGameStore.setState({ ...announce(copied(20)) });
    const { container } = render(<><Entry id={12} /><Entry id={20} /></>);
    const original = container.querySelector<HTMLElement>('[data-stack-entry="12"]')!;
    const copy = container.querySelector<HTMLElement>('[data-stack-entry="20"]')!;
    original.getBoundingClientRect = () => new DOMRect(100, 50, 120, 168);
    copy.getBoundingClientRect = () => new DOMRect(340, 200, 120, 168);

    expect(flies(container, 20)).toBe("true");
    expect(flies(container, 12)).toBe("false");
    await waitFor(() => expect(motions()).toEqual(["lifts off"]));
    const [frames] = animate.mock.calls[0];
    expect(animate.mock.contexts[0]).toBe(copy);
    expect(frames[0].translate).toBe("-240px -150px");
    expect(frames[1].translate).toBe("-168px -75px");
    expect(frames[frames.length - 1].translate).toBe("0px 0px");
    expect(animate.mock.calls[0][1].duration).toBe(264);
    expect(COPY_PEEL_MS).toBe(264);
  });

  it("arrives as any entry does when the original leaves while it waits", async () => {
    useGameStore.setState({ ...announce(copied(20)) });
    const view = render(<><Entry key={12} id={12} /><Entry key={20} id={20} /></>);
    view.rerender(<><Entry key={20} id={20} /></>);

    await waitFor(() => expect(motions()).toEqual(["arrives"]));
  });

  it.each([
    ["is leaving", <div key={12} data-stack-entry={12} data-stack-departing="" />],
    ["was never on the stack", null],
  ])("arrives as any entry does when the original %s", (_, original) => {
    useGameStore.setState({ ...announce(copied(20)) });
    render(<>{original}<Entry id={20} /></>);

    expect(motions()).toEqual(["arrives"]);
  });

  it("arrives as any entry does when the original is scrolled out of sight", async () => {
    useGameStore.setState({ ...announce(copied(20)) });
    const at = (top: number) => new DOMRect(0, top, 100, 100);
    const { container } = render(<><div data-testid="pile"><Entry id={12} /></div><Entry id={20} /></>);
    const pile = screen.getByTestId("pile");
    Object.defineProperty(pile, "scrollHeight", { value: 900 });
    pile.getBoundingClientRect = () => at(0);
    container.querySelector<HTMLElement>('[data-stack-entry="12"]')!.getBoundingClientRect = () => at(500);

    await waitFor(() => expect(motions()).toEqual(["arrives"]));
  });

  it("only shows itself when motion is switched off while it waits", async () => {
    useGameStore.setState({ ...announce(copied(20)) });
    const view = render(<><Entry id={12} /><Entry id={20} /></>);
    const copy = view.container.querySelector<HTMLElement>('[data-stack-entry="20"]')!;
    expect(copy).toHaveAttribute("data-copy-peel", "waiting");
    view.rerender(<><Entry id={12} /><Entry id={20} speed={0} /></>);

    await waitFor(() => expect(copy).not.toHaveAttribute("data-copy-peel"));
    expect(animate).not.toHaveBeenCalled();
  });

  const cancellations: [string, () => void][] = [
    ["a skipped block", () => useAnimationStore.getState().cancelPresentation()],
    ["a skip of everything", () => useAnimationStore.getState().clearQueue({ keepFlightVeils: true })],
    ["an undo", () => useGameStore.setState({ pendingUndoId: 1 })],
    ["a rewind", () => useGameStore.setState((s) => ({ rewindCount: s.rewindCount + 1 }))],
    ["a new game session", () => useGameStore.setState((s) => ({ gameSessionGeneration: s.gameSessionGeneration + 1 }))],
    ["reduced motion turned on", reduceMotion],
  ];

  it.each(cancellations)("shows itself at once and never flies on %s while it waits", async (_, cancel) => {
    useGameStore.setState({ ...announce(copied(20)) });
    const { container } = render(<><Entry id={12} /><Entry id={20} /></>);
    const copy = container.querySelector<HTMLElement>('[data-stack-entry="20"]')!;

    act(cancel);

    expect(copy).not.toHaveAttribute("data-copy-peel");
    await someFrames();
    expect(animate).not.toHaveBeenCalled();
  });

  const inFlight: [string, (view: ReturnType<typeof render>) => void][] = [
    ...cancellations.map(([name, cancel]): [string, () => void] => [name, () => act(cancel)]),
    ["animation speed 0", (view) => view.rerender(<div><Entry key={20} id={20} speed={0} /></div>)],
  ];

  it.each(inFlight)("ends its flight at once on %s", async (_, cancel) => {
    useGameStore.setState({ ...announce(copied(20)) });
    const view = render(<div style={{ overflow: "hidden" }}><Entry key={12} id={12} /><Entry key={20} id={20} /></div>);
    const panel = view.container.firstElementChild as HTMLElement;
    const copy = view.container.querySelector<HTMLElement>('[data-stack-entry="20"]')!;
    await waitFor(() => expect(copy).toHaveAttribute("data-copy-peel", "flying"));
    expect(panel.style.overflow).toBe("visible");

    cancel(view);

    expect((animate.mock.results[0].value as Animation).cancel).toHaveBeenCalled();
    expect(copy).not.toHaveAttribute("data-copy-peel");
    expect(panel.style.overflow).toBe("hidden");
  });

  it.each(inFlight)("ends the ordinary arrival at once on %s", (_, cancel) => {
    useGameStore.setState({ ...announce(copied(20)) });
    const view = render(<div><Entry key={20} id={20} /></div>);
    expect(motions()).toEqual(["arrives"]);

    cancel(view);

    expect((animate.mock.results[0].value as Animation).cancel).toHaveBeenCalled();
  });

  it.each([
    ["it has flown", <Entry key={12} id={12} />],
    ["it has arrived", null],
  ])("stops listening for a cancel once %s", async (_, original) => {
    useGameStore.setState({ ...announce(copied(20)) });
    render(<>{original}<Entry id={20} /></>);
    await waitFor(() => expect(animate).toHaveBeenCalledTimes(1));
    const motion = animate.mock.results[0].value as Animation;
    motion.onfinish?.({} as AnimationPlaybackEvent);

    act(() => useAnimationStore.getState().cancelPresentation());
    act(reduceMotion);

    expect(motion.cancel).not.toHaveBeenCalled();
  });

  it("stops listening for a cancel when its card goes", async () => {
    useGameStore.setState({ ...announce(copied(20)) });
    const view = render(<><Entry id={12} /><Entry id={20} /></>);
    await waitFor(() => expect(animate).toHaveBeenCalledTimes(1));
    const motion = animate.mock.results[0].value as Animation;
    view.unmount();

    act(() => useAnimationStore.getState().cancelPresentation());

    expect(motion.cancel).toHaveBeenCalledTimes(1);
  });

  it.each([[0, 1], [1, 0]])("keeps the panel open until both of two peels have landed, flight %i first", async (first, second) => {
    // happy-dom does not split the overflow shorthand into the two longhands a browser computes.
    vi.stubGlobal("getComputedStyle", (node: HTMLElement) => {
      const overflow = node.style.overflow || "visible";
      return { overflowX: overflow, overflowY: overflow };
    });
    const other: GameEvent = { type: "SpellCopied", data: { card_id: 2, controller: 0, object_id: 30, original_id: 13 } };
    useGameStore.setState({ ...announce(copied(20), other) });
    const { container } = render(<div style={{ overflow: "clip" }}><Entry id={12} /><Entry id={13} /><Entry id={20} /><Entry id={30} /></div>);
    const panel = container.firstElementChild as HTMLElement;
    await waitFor(() => expect(animate).toHaveBeenCalledTimes(2));
    const land = (index: number) => (animate.mock.results[index].value as Animation).onfinish?.({} as AnimationPlaybackEvent);

    land(first);
    expect(panel.style.overflow).toBe("visible");
    land(second);
    expect(panel.style.overflow).toBe("clip");
  });

  it("shows the end of a pile that began to scroll during the flight", async () => {
    vi.stubGlobal("getComputedStyle", (node: HTMLElement) => {
      const overflow = node.style.overflow || (node.dataset.scrolls ? "auto" : "hidden");
      return { overflowX: overflow, overflowY: overflow };
    });
    useGameStore.setState({ ...announce(copied(20)) });
    const { container } = render(<div><Entry id={12} /><Entry id={20} /></div>);
    const pile = container.firstElementChild as HTMLElement;
    await waitFor(() => expect(animate).toHaveBeenCalledTimes(1));
    expect(pile.style.overflow).toBe("visible");
    pile.dataset.scrolls = "yes";
    vi.spyOn(pile, "scrollHeight", "get").mockReturnValue(900);

    (animate.mock.results[0].value as Animation).onfinish?.({} as AnimationPlaybackEvent);

    expect(pile.style.overflow).toBe("");
    expect(pile.scrollTop).toBe(900);
  });

  it("keeps a scrolling pile's overflow during the flight", async () => {
    vi.stubGlobal("getComputedStyle", (node: HTMLElement) => {
      const overflow = node.style.overflow || (node.dataset.scrolls ? "auto" : "hidden");
      return { overflowX: overflow, overflowY: overflow };
    });
    useGameStore.setState({ ...announce(copied(20)) });
    const { container } = render(<div data-scrolls="yes"><Entry id={12} /><Entry id={20} /></div>);
    const pile = container.firstElementChild as HTMLElement;
    const original = container.querySelector<HTMLElement>('[data-stack-entry="12"]')!;
    const copy = container.querySelector<HTMLElement>('[data-stack-entry="20"]')!;
    vi.spyOn(pile, "scrollHeight", "get").mockReturnValue(900);
    pile.getBoundingClientRect = () => new DOMRect(0, 0, 200, 300);
    original.getBoundingClientRect = () => new DOMRect(0, 10, 100, 100);
    copy.getBoundingClientRect = () => new DOMRect(0, 120, 100, 100);

    await waitFor(() => expect(animate).toHaveBeenCalledTimes(1));
    expect(copy).toHaveAttribute("data-copy-peel", "flying");
    expect(pile.style.overflow).toBe("");

    (animate.mock.results[0].value as Animation).onfinish?.({} as AnimationPlaybackEvent);

    expect(pile.style.overflow).toBe("");
    expect(pile.scrollTop).toBe(0);
  });

  it("hides a waiting copy through the stylesheet rule until it lifts off", async () => {
    // framer-motion clears an inline `visibility` when the pile changes size, so the stylesheet does the hiding.
    const rule = /\[data-copy-peel="waiting"\] \{\s*visibility: hidden !important;/;
    expect(readFileSync("src/index.css", "utf8")).toMatch(rule);
    useGameStore.setState({ ...announce(copied(20)) });
    const { container } = render(<><Entry id={12} /><Entry id={20} /></>);
    const copy = container.querySelector<HTMLElement>('[data-stack-entry="20"]')!;

    expect(copy).toHaveAttribute("data-copy-peel", "waiting");
    await waitFor(() => expect(motions()).toEqual(["lifts off"]));
  });

  it("leaves the mouse alone until it has landed", async () => {
    expect(readFileSync("src/index.css", "utf8")).toMatch(/\[data-copy-peel\],\s*\[data-copy-peel\] \* \{\s*pointer-events: none !important;/);
    useGameStore.setState({ ...announce(copied(20)) });
    const { container } = render(<><Entry id={12} /><Entry id={20} /></>);
    const copy = container.querySelector<HTMLElement>('[data-stack-entry="20"]')!;
    await waitFor(() => expect(copy).toHaveAttribute("data-copy-peel", "flying"));

    const flight = animate.mock.results[0].value as Animation;
    flight.onfinish?.({} as AnimationPlaybackEvent);

    expect(copy).not.toHaveAttribute("data-copy-peel");
  });

  it("flies only the first of several copies of one spell", async () => {
    // Grapeshot's storm made copies 20 and 21 of the spell at 12.
    useGameStore.setState({ ...announce(copied(20, 3), copied(21, 3)) });
    const { container } = render(<><Entry id={12} /><Entry id={20} /><Entry id={21} /></>);

    expect(flies(container, 20)).toBe("true");
    expect(flies(container, 21)).toBe("false");
    await waitFor(() => expect(animate).toHaveBeenCalledTimes(1));
  });

  it("does not fly out of an update whose animations were skipped", async () => {
    useGameStore.setState({ announcedEvents: [copied(20)], presentedEvents: null });
    const { container } = render(<><Entry id={12} /><Entry id={20} /></>);

    expect(flies(container, 20)).toBe("false");
    await someFrames();
    expect(animate).not.toHaveBeenCalled();
  });

  it.each([
    ["an undo", { pendingUndoId: 7 }],
    ["a rewind", { rewindCount: 1 }],
    ["a new game", { gameSessionGeneration: -1 }],
  ])("flies again after %s cut the copying effect short", (_, change) => {
    const choosing = buildGameState({
      waiting_for: { type: "CopyRetarget", data: { player: 0, copy_id: 20, target_slots: [] } },
    });
    useGameStore.setState({ gameState: choosing, waitingFor: choosing.waiting_for, ...announce(copied(20, 3)) });
    useGameStore.setState(change);
    useGameStore.setState(announce(copied(21, 3)));
    const { container } = render(<><Entry id={12} /><Entry id={21} /></>);

    expect(flies(container, 21)).toBe("true");
  });

  it("does not fly again when the card is drawn again", async () => {
    useGameStore.setState({ ...announce(copied(20)) });
    const first = render(<><Entry id={12} /><Entry id={20} /></>);
    await waitFor(() => expect(animate).toHaveBeenCalledTimes(1));
    first.unmount();
    const { container } = render(<><Entry id={12} /><Entry id={20} /></>);

    expect(flies(container, 20)).toBe("false");
    expect(animate).toHaveBeenCalledTimes(1);
  });

  it("does not fly again when the speed changes", async () => {
    useGameStore.setState({ ...announce(copied(20)) });
    const view = render(<><Entry id={12} /><Entry id={20} /></>);
    await waitFor(() => expect(animate).toHaveBeenCalledTimes(1));

    view.rerender(<><Entry id={12} /><Entry id={20} speed={0.5} /></>);
    await someFrames();

    expect(animate).toHaveBeenCalledTimes(1);
  });

  it("does not fly late when drawn again after motion came on", async () => {
    useGameStore.setState({ ...announce(copied(20)) });
    const first = render(<><Entry id={12} /><Entry id={20} speed={0} /></>);
    first.unmount();
    const later = render(<><Entry id={12} /><Entry id={20} speed={1} /></>);
    await someFrames();

    expect(flies(later.container, 20)).toBe("false");
    expect(animate).not.toHaveBeenCalled();
  });

  it("does not fly late, when the card is first drawn long after the announcement", () => {
    const now = vi.spyOn(performance, "now").mockReturnValue(1000);
    useGameStore.setState({ ...announce(copied(20)) });
    now.mockReturnValue(10_000);
    const { container } = render(<><Entry id={12} /><Entry id={20} /></>);

    expect(flies(container, 20)).toBe("false");
    now.mockRestore();
  });

  it("flies out of a group that holds the original", async () => {
    useGameStore.setState({ ...announce(copied(20)) });
    render(<><div data-stack-entry={11} data-grouped-ids="11 12" /><Entry id={20} /></>);

    await waitFor(() => expect(motions()).toEqual(["lifts off"]));
  });

  it("plays nothing at animation speed 0", () => {
    useGameStore.setState({ ...announce(copied(20)) });
    const { container } = render(<><Entry id={12} /><Entry id={20} speed={0} /></>);

    expect(flies(container, 20)).toBe("false");
    expect(animate).not.toHaveBeenCalled();
  });

  it("waits while another card is leaving, then lifts off once it is gone", async () => {
    useGameStore.setState({ ...announce(copied(20)) });
    const departing = <div data-stack-entry={15} data-stack-departing="" />;
    const view = render(<><Entry id={12} /><Entry id={20} />{departing}</>);
    const copy = view.container.querySelector<HTMLElement>('[data-stack-entry="20"]')!;

    expect(copy).toHaveAttribute("data-copy-peel", "waiting");
    await someFrames();
    expect(copy).toHaveAttribute("data-copy-peel", "waiting");
    expect(animate).not.toHaveBeenCalled();

    view.rerender(<><Entry id={12} /><Entry id={20} /></>);
    await waitFor(() => expect(motions()).toEqual(["lifts off"]));
  });

  it("waits while its own box keeps moving, then lifts off once it holds still", async () => {
    useGameStore.setState({ ...announce(copied(20)) });
    const { container } = render(<><Entry id={12} /><Entry id={20} /></>);
    const copy = container.querySelector<HTMLElement>('[data-stack-entry="20"]')!;
    let moving = true;
    let left = 0;
    copy.getBoundingClientRect = () => new DOMRect(moving ? (left += 10) : left, 0, 100, 100);

    await someFrames();
    expect(copy).toHaveAttribute("data-copy-peel", "waiting");
    expect(animate).not.toHaveBeenCalled();

    moving = false;
    await waitFor(() => expect(motions()).toEqual(["lifts off"]));
  });

  it("lifts off after 1500 ms when the departing card never goes", async () => {
    let now = 0;
    vi.spyOn(performance, "now").mockImplementation(() => now);
    try {
      useGameStore.setState({ ...announce(copied(20)) });
      const { container } = render(<><Entry id={12} /><Entry id={20} /><div data-stack-departing="" /></>);
      const copy = container.querySelector<HTMLElement>('[data-stack-entry="20"]')!;
      const frame = async () => {
        now += 500;
        await new Promise(requestAnimationFrame);
      };

      expect(copy).toHaveAttribute("data-copy-peel", "waiting");
      await frame();
      await frame();
      expect(copy).toHaveAttribute("data-copy-peel", "waiting");
      expect(animate).not.toHaveBeenCalled();

      await frame();
      expect(copy).toHaveAttribute("data-copy-peel", "flying");
      expect(motions()).toEqual(["lifts off"]);
    } finally {
      vi.restoreAllMocks();
    }
  });
});

const lightningBolt = (id: number, flags: { is_copy?: boolean; is_token?: boolean } = {}) =>
  gameObjectFactory.withId(id).named("Lightning Bolt").instant().withCost(["Red"]).colored("Red")
    .params({
      card_id: 1,
      zone: "Stack",
      abilities: [{ description: "Lightning Bolt deals 3 damage to any target." }],
      ...flags,
    }).build();
const spellEntry = (id: number) => buildStackEntry({
  id, source_id: id, controller: 0, kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 0 } },
});
const bolt = (flags: { is_copy?: boolean; is_token?: boolean }) => buildGameState({
  objects: buildObjectMap(lightningBolt(12), lightningBolt(20, flags)),
  stack: [spellEntry(12), spellEntry(20)],
});
const boltEntry = spellEntry(20);
const copyDetails = (isCopy: boolean): StackEntryDisplay => ({
  source_name: "Lightning Bolt",
  kind_label: "Spell",
  is_copy: isCopy,
});
const card = (props: Partial<Parameters<typeof StackEntry>[0]> = {}) => (
  <StackEntry entry={boltEntry} index={0} isTop calloutOpen={false} calloutSide="left" cardSize={{ width: 120, height: 168 }} details={copyDetails(false)} {...props} />
);

describe("a copy's card on the stack", () => {
  const show = (props: Parameters<typeof card>[0] = {}) => {
    useGameStore.setState({ gameState: bolt({ is_token: true }), ...announce(copied(20)) });
    const { container } = render(<><Entry id={12} />{card(props)}</>);
    return container.querySelector<HTMLElement>('[data-stack-entry="20"]')!;
  };

  it("lifts off the original and plays no other entrance", async () => {
    const copy = show();
    expect(copy).toHaveAttribute("data-copy-peel", "waiting");
    // The entrance of any other entry starts transparent.
    expect(copy.style.opacity).not.toBe("0");
    await waitFor(() => expect(motions()).toEqual(["lifts off"]));
  });

  it("simply appears with reduced motion", async () => {
    motionState.reduced = true;
    const copy = show();
    expect(copy).not.toHaveAttribute("data-copy-peel");
    await someFrames();
    expect(animate).not.toHaveBeenCalled();
  });

  it("keeps the chosen X announced on a covered copy", () => {
    const copy = show({
      isTop: false,
      details: { ...copyDetails(true), paid: [{ type: "XValue", data: { value: 2 } }] } as StackEntryDisplay,
    });
    expect(copy).toHaveAccessibleName("Lightning Bolt, Copy, X=2");
  });

  it("simply appears on a stack too deep for entrances", async () => {
    const copy = show({ pacingMultiplier: 0 });
    expect(copy).not.toHaveAttribute("data-copy-peel");
    await someFrames();
    expect(animate).not.toHaveBeenCalled();
  });

  it.each([
    { speed: 0, duration: null, label: "plays no peel at animation speed 0" },
    { speed: 0.5, duration: 132, label: "flies in 132 ms at animation speed 0.5" },
    { speed: 2, duration: 264, label: "caps the flight at 264 ms at animation speed 2" },
  ])("$label", async ({ speed, duration }) => {
    const previous = usePreferencesStore.getState().animationSpeedMultiplier;
    usePreferencesStore.setState({ animationSpeedMultiplier: speed });
    try {
      const copy = show();
      if (duration === null) {
        expect(copy).not.toHaveAttribute("data-copy-peel");
        await someFrames();
        expect(animate).not.toHaveBeenCalled();
        return;
      }
      await waitFor(() => expect(motions()).toEqual(["lifts off"]));
      expect(animate.mock.calls[0][1].duration).toBe(duration);
    } finally {
      usePreferencesStore.setState({ animationSpeedMultiplier: previous });
    }
  });
});

describe("the Copy tag", () => {
  const copyRow = copyDetails(true);

  it("stays on a card held after the copy ceased to exist", () => {
    const heldState = buildGameState({ objects: {} });
    render(card({ heldState, details: copyRow }));
    expect(screen.getByTestId("stack-copy-badge")).toBeInTheDocument();
  });

  it("stays while the card fades, its row's details gone", () => {
    const view = render(card({ details: copyRow }));
    act(() => useGameStore.setState({ gameState: buildGameState({ objects: {} }) }));
    view.rerender(card({ details: undefined }));
    expect(screen.getByTestId("stack-copy-badge")).toBeInTheDocument();
  });

  // Three, five and nine on the stack, at 1080p, 1440p and 4K scale.
  it.each([1, 1.33, 2].flatMap((scale) => [3, 5, 9].map((count) => [count, scale])))(
    "clears the mana cost and the next card, %i on the stack at scale %f", (count, scale) => {
      const { width, height } = getStackCardSize(count, scale);
      const top = stackCopyTagTopPx(width, height);
      // The cost: 5% down, 6% of the width high, its backdrop 1% further.
      expect(top).toBeGreaterThan(height * 0.05 + width * 0.07);
      expect(top + stackChipFontPx(height) + 4).toBeLessThanOrEqual(stackFanStepPx(height));
    });

  it.each([["a token on the stack", { is_token: true }], ["a copy made to be cast", { is_copy: true }]])("is on %s", (_, flags) => {
    useGameStore.setState({ gameState: bolt(flags) });
    render(card({ details: copyRow }));
    expect(screen.getByTestId("stack-copy-badge")).toHaveTextContent("Copy");
  });

  it.each([["a token", { is_token: true }], ["a copy", { is_copy: true }]])("is not on an object marked %s when the row's details do not say copy", (_, flags) => {
    useGameStore.setState({ gameState: bolt(flags) });
    render(card({ details: copyDetails(false) }));
    expect(screen.queryByTestId("stack-copy-badge")).not.toBeInTheDocument();
  });

  it.each([1, 1.33, 2].flatMap((scale) => [3, 5, 9].map((count) => [count, scale])))(
    "sits under the cost at the right edge of a covered card, %i on the stack at scale %f", (count, scale) => {
      const { width, height } = getStackCardSize(count, scale);
      useGameStore.setState({ gameState: bolt({ is_token: true }) });
      render(card({ isTop: false, cardSize: { width, height }, details: copyRow }));
      const badge = screen.getByTestId("stack-copy-badge");
      const row = badge.parentElement!;
      expect(parseFloat(row.style.top) + parseFloat(badge.style.marginTop)).toBeCloseTo(stackCopyTagTopPx(width, height));
      // The row ends 4px from the card's edge, the tag at its end; the name beside it gives way.
      expect(row.style.width).toContain(`${parseFloat(row.style.left) + 4}px`);
      expect(row.lastElementChild).toBe(badge);
      expect(badge).toHaveClass("ml-auto", "shrink-0");
      expect(row).toContainElement(screen.getByTestId("stack-controller-name"));
    });

  it("sits at the bottom of the top card", () => {
    useGameStore.setState({ gameState: bolt({ is_token: true }) });
    render(card({ isTop: true, details: copyRow }));
    const badge = screen.getByTestId("stack-copy-badge");
    expect(badge.style.marginTop).toBe("");
    expect(badge).toHaveClass("absolute", "bottom-1");
  });

  it("leaves the focus on the name when the cards over the copy leave", () => {
    useGameStore.setState({ gameState: bolt({ is_token: true }) });
    const { rerender } = render(card({ isTop: false, details: copyRow }));
    const name = screen.getByTestId("stack-controller-name");
    act(() => name.focus());
    rerender(card({ isTop: true, details: copyRow }));
    expect(screen.getByTestId("stack-controller-name")).toBe(name);
    expect(name).toHaveFocus();
  });

  it("is not on a cast spell", () => {
    render(card());
    expect(screen.queryByTestId("stack-copy-badge")).not.toBeInTheDocument();
  });

  it("names a copy apart from the spell it copies", () => {
    useGameStore.setState({ gameState: bolt({ is_token: true }), ...announce(copied(20)) });
    render(
      <>
        <StackEntry
          entry={spellEntry(12)} index={0} isTop={false} calloutOpen={false} calloutSide="left"
          cardSize={{ width: 120, height: 168 }} details={copyDetails(false)}
        />
        {card({ details: copyDetails(true) })}
      </>,
    );
    expect(screen.getByRole("group", { name: "Lightning Bolt" })).toBeInTheDocument();
    expect(screen.getByRole("group", { name: "Lightning Bolt, Copy" })).toBeInTheDocument();
  });
});

describe("the engine's projected copy identity", () => {
  const rows = JSON.parse(readFileSync(
    resolve(dirname(fileURLToPath(import.meta.url)), "../../../../../fixtures/adapter-contract/stack_copy_identity.json"),
    "utf8",
  )) as Record<"cast_card" | "copied_spell" | "cast_card_copy" | "cast_card_copy_no_token", { entry: StackEntryType; details: StackEntryDisplay }>;

  it.each([
    ["cast_card", false],
    ["copied_spell", true],
    ["cast_card_copy", true],
    ["cast_card_copy_no_token", true],
  ] as const)("puts the Copy tag on %s = %s", (key, copy) => {
    const { entry, details } = rows[key];
    render(
      <StackEntry entry={entry} index={0} isTop calloutOpen={false} calloutSide="left" cardSize={{ width: 120, height: 168 }} details={details} />,
    );
    if (copy) expect(screen.getByTestId("stack-copy-badge")).toHaveTextContent("Copy");
    else expect(screen.queryByTestId("stack-copy-badge")).not.toBeInTheDocument();
  });
});

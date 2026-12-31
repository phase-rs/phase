import { act, cleanup, render } from "@testing-library/react";
import type * as Motion from "framer-motion";
import type { HTMLAttributes } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameObject, GameState } from "../../../adapter/types.ts";
import { ATTACK_LUNGE_BANDS, lungeEase, sampleLunge } from "../../../animation/attackLunge.ts";
import { resetLungeLedger } from "../../../animation/attackLungeLedger.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { BoardInteractionContext } from "../BoardInteractionContext.tsx";
import { PermanentCard } from "../PermanentCard.tsx";

interface CapturedCard {
  id: number;
  animate?: Record<string, unknown>;
  transition?: Record<string, unknown>;
  layoutId?: unknown;
}

const motionState = vi.hoisted(() => ({
  reduced: false,
  cards: [] as CapturedCard[],
}));

vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof Motion>();
  // `vi.mock` is hoisted above the imports, so React is loaded inside the
  // factory rather than through a binding that may not be initialized yet.
  const react = await import("react");

  const MockDiv = react.forwardRef<HTMLDivElement, Record<string, unknown>>((props, ref) => {
    const rawId = props["data-object-id"];
    if (typeof rawId === "number" || typeof rawId === "string") {
      const animate = props.animate;
      const transition = props.transition;
      motionState.cards.push({
        id: Number(rawId),
        animate:
          typeof animate === "object" && animate !== null
            ? (animate as Record<string, unknown>)
            : undefined,
        transition:
          typeof transition === "object" && transition !== null
            ? (transition as Record<string, unknown>)
            : undefined,
        layoutId: props.layoutId,
      });
    }
    const rest: Record<string, unknown> = { ...props };
    for (const key of [
      "animate",
      "transition",
      "initial",
      "exit",
      "variants",
      "layoutId",
      "whileHover",
      "whileTap",
    ]) {
      delete rest[key];
    }
    return <div {...(rest as HTMLAttributes<HTMLDivElement>)} ref={ref} />;
  });

  return {
    ...actual,
    motion: new Proxy(actual.motion, {
      get(target, property, receiver) {
        return property === "div" ? MockDiv : Reflect.get(target, property, receiver);
      },
    }),
    useReducedMotion: () => motionState.reduced,
  };
});

vi.mock("../../card/CardImage.tsx", () => ({
  CardImage: () => <div />,
}));

const OBJECT = 1;
const ATTACK_SLIDE = -30;
/** Frames in a sampled (no hang) lunge. */
const SAMPLED = 33;

// No printed card: the cases vary this textless body's power across the bands.
function makeObject(power: number | null = 2): GameObject {
  return gameObjectFactory
    .creature()
    .onBattlefield()
    .withPower(power)
    .colored("Green")
    .withId(OBJECT)
    .named("Lunge Test Creature")
    .build();
}

function makeState(power: number | null = 2): GameState {
  return gameStateFactory.withObjects(makeObject(power)).build();
}

/** The same body belonging to `controller`'s seat. */
function makeControlledObject(controller: number): GameObject {
  return gameObjectFactory
    .creature()
    .onBattlefield()
    .withPower(2)
    .colored("Green")
    .withId(OBJECT)
    .named("Lunge Test Creature")
    .controlledBy(controller)
    .build();
}

function setPower(power: number | null): void {
  const gameState = makeState(power);
  useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
}

function boardValue(committed: number[]) {
  return {
    activatableObjectIds: new Set<number>(),
    blockableAttackerIds: new Set<number>(),
    boardChoiceObjectIds: new Set<number>(),
    committedAttackerIds: new Set(committed),
    committedBlockerIds: new Set<number>(),
    incomingAttackerCounts: new Map<number, number>(),
    manaTappableObjectIds: new Set<number>(),
    selectableSacrificeObjectIds: new Set<number>(),
    selectableManaCostCreatureIds: new Set<number>(),
    showActivationRings: true,
    undoableTapObjectIds: new Set<number>(),
    validAttackerIds: new Set<number>(),
    validTargetObjectIds: new Set<number>(),
  };
}

function view(committed: number[]) {
  return (
    <BoardInteractionContext.Provider value={boardValue(committed)}>
      <PermanentCard objectId={OBJECT} />
    </BoardInteractionContext.Provider>
  );
}

function lastCard(): CapturedCard {
  const visible = motionState.cards.filter((card) => card.id === OBJECT);
  const last = visible[visible.length - 1];
  if (!last) throw new Error("card was never rendered");
  return last;
}

/** The captured keyframe spec for `y`, or `{}` when it is not a config object. */
function yTransition(card: CapturedCard): Record<string, unknown> {
  const y = card.transition?.y;
  return typeof y === "object" && y !== null ? (y as Record<string, unknown>) : {};
}

function isNumberArray(value: unknown): value is number[] {
  return Array.isArray(value) && value.every((frame) => typeof frame === "number");
}

/** The numeric keyframe list captured for a value, or `[]` when it is not one. */
function frames(value: unknown): number[] {
  return isNumberArray(value) ? value : [];
}

function useMatchMedia() {
  window.matchMedia = ((query: string) => ({
    matches: query === "(hover: hover)" || query === "(any-hover: hover)",
    media: query,
    onchange: null,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
    addListener: vi.fn(),
    removeListener: vi.fn(),
    dispatchEvent: vi.fn(),
  })) as unknown as typeof window.matchMedia;
}

const innerHeightDescriptor = Object.getOwnPropertyDescriptor(window, "innerHeight");

function setInnerHeight(value: number) {
  Object.defineProperty(window, "innerHeight", { configurable: true, value });
}

beforeEach(() => {
  resetLungeLedger();
  motionState.reduced = false;
  motionState.cards.length = 0;
  useMatchMedia();
  setPower(2);
  useUiStore.setState({
    selectedObjectId: null,
    hoveredObjectId: null,
    inspectedObjectId: null,
    combatMode: null,
    selectedAttackers: [],
    blockerAssignments: new Map(),
    combatClickHandler: null,
    selectedCardIds: [],
    pendingAbilityChoice: null,
  });
  usePreferencesStore.setState({
    battlefieldCardDisplay: "full_card",
    showKeywordStrip: false,
    tapRotation: "classic",
    animationSpeedMultiplier: 1,
  });
});

afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
  if (innerHeightDescriptor) Object.defineProperty(window, "innerHeight", innerHeightDescriptor);
  else Reflect.deleteProperty(window, "innerHeight");
});

describe("the drawn lunge curve", () => {
  it("eases from rest to rest, fast at first", () => {
    expect(lungeEase(0)).toBeCloseTo(0);
    expect(lungeEase(1)).toBeCloseTo(1);
    // cubic-bezier(.3, .7, .3, 1) is well past halfway at half time.
    expect(lungeEase(0.5)).toBeGreaterThan(0.85);
  });

  it("starts at the first value and ends at the last", () => {
    const run = sampleLunge([0, 12, -58, -30], [1, 0.96, 1.12, 1]);

    expect([run.yKeyframes[0], run.yKeyframes.at(-1)]).toEqual([0, -30]);
    expect([run.scaleKeyframes[0], run.scaleKeyframes.at(-1)]).toEqual([1, 1]);
    expect(run.times).toHaveLength(run.yKeyframes.length);
  });
});

describe("PermanentCard committed-attacker lunge", () => {
  it("publishes the four power bands as the single numeric authority", () => {
    expect(
      ATTACK_LUNGE_BANDS.map((band) => [
        band.maxPower,
        band.durationMs,
        band.windUp,
        band.thrust,
        band.windUpScale,
        band.peakScale,
        band.hang,
      ]),
    ).toEqual([
      [1, 420, 0.21, 1.5, 0.985, 1.05, 0],
      [3, 520, 1 / 3, 52 / 30, 0.97, 1.09, 0],
      [7, 700, 0.45, 1.9, 0.962, 1.11, 0.25],
      [null, 840, 0.53, 2.05, 0.955, 1.135, 0.3],
    ]);
  });

  it.each([
    { power: 1, band: 0 },
    { power: 3, band: 1 },
    { power: 4, band: 2 },
    { power: 8, band: 3 },
  ])("power $power takes duration and peak scale from band $band", ({ power, band }) => {
    setPower(power);
    const { rerender } = render(view([]));

    rerender(view([OBJECT]));

    const spec = ATTACK_LUNGE_BANDS[band];
    const animate = lastCard().animate;
    const played = frames(animate?.y);
    expect(yTransition(lastCard()).duration).toBeCloseTo(spec.durationMs / 1000);
    expect(Math.max(...frames(animate?.scale))).toBeCloseTo(spec.peakScale);
    // The corners are sampled exactly (a hanging run states them outright).
    expect(Math.max(...played)).toBeCloseTo(30 * spec.windUp);
    expect(Math.min(...played)).toBeCloseTo(-30 * spec.thrust);
    expect(played[played.length - 1]).toBe(ATTACK_SLIDE);
  });

  it.each([
    { power: 1, band: 0, hanging: false },
    { power: 3, band: 1, hanging: false },
    { power: 4, band: 2, hanging: true },
    { power: 8, band: 3, hanging: true },
  ])("power $power hangs at the wind-up only from power 4", ({ power, band, hanging }) => {
    setPower(power);
    const { rerender } = render(view([]));

    rerender(view([OBJECT]));

    const played = frames(lastCard().animate?.y);
    const times = frames(yTransition(lastCard()).times);
    if (hanging) {
      expect(played).toHaveLength(5);
      expect(played[1]).toBe(played[2]);
      expect(times).toHaveLength(5);
      expect(times[2] - times[1]).toBeCloseTo(ATTACK_LUNGE_BANDS[band].hang);
      expect(times[3] - times[2]).toBeLessThan(times[2] - times[1]);
    } else {
      expect(played).toHaveLength(SAMPLED);
      expect(played[1]).not.toBe(played[2]);
      expect(times).toHaveLength(SAMPLED);
    }
  });

  it("reads a null power as the 2–3 band", () => {
    setPower(null);
    const { rerender } = render(view([]));

    rerender(view([OBJECT]));

    const standard = ATTACK_LUNGE_BANDS[1];
    expect(yTransition(lastCard()).duration).toBeCloseTo(standard.durationMs / 1000);
    expect(Math.max(...frames(lastCard().animate?.scale))).toBeCloseTo(standard.peakScale);
  });

  it("never lengthens the lunge past the multiplier 1 duration", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 2 });
    const { rerender } = render(view([]));

    rerender(view([OBJECT]));

    expect(yTransition(lastCard()).duration).toBeCloseTo(ATTACK_LUNGE_BANDS[1].durationMs / 1000);
  });

  it("does not restart when power changes mid-lunge", () => {
    setPower(2);
    const { rerender } = render(view([]));
    rerender(view([OBJECT]));
    const played = lastCard().animate?.y;
    expect(frames(played)).toHaveLength(SAMPLED);
    expect(yTransition(lastCard()).duration).toBeCloseTo(ATTACK_LUNGE_BANDS[1].durationMs / 1000);

    const stronger = makeState(8);
    act(() => {
      useGameStore.setState({ gameState: stronger, waitingFor: stronger.waiting_for });
    });

    expect(lastCard().animate?.y).toBe(played);
    expect(frames(played)).toHaveLength(SAMPLED);
    expect(yTransition(lastCard()).duration).toBeCloseTo(ATTACK_LUNGE_BANDS[1].durationMs / 1000);
  });

  it("does not lunge when it mounts already attacking", () => {
    render(view([OBJECT]));

    const animate = lastCard().animate;
    expect(animate?.y).toBe(ATTACK_SLIDE);
    expect(frames(animate?.y)).toHaveLength(0);
  });

  it("lunges a card remounted by the update that declared it attacking", () => {
    useGameStore.setState({
      events: [{ type: "AttackersDeclared", data: { attacker_ids: [OBJECT], defending_player: 1 } }],
    });

    render(view([OBJECT]));

    expect(frames(lastCard().animate?.y)).toHaveLength(SAMPLED);
  });

  it("lunges the perspective seat's card upward while controlling another player's turn", () => {
    // Seat 0 controls seat 1's turn: the layout renders seat 1's area at the
    // bottom, so its card must lunge upward like the local player's does.
    const object = makeControlledObject(1);
    const controlled = gameStateFactory
      .withPlayers(0, 1)
      .withObjects(object)
      .activePlayer(1)
      .params({ turn_decision_controller: 0 })
      .build();
    useGameStore.setState({ gameState: controlled, waitingFor: controlled.waiting_for });

    const { rerender } = render(view([]));
    rerender(view([OBJECT]));

    const played = frames(lastCard().animate?.y);
    expect(played[played.length - 1]).toBe(ATTACK_SLIDE);
  });

  it("keeps an opponent's card sliding downward while controlling another player's turn", () => {
    // Perspective seat 1; seat 0's card renders in a mirrored area above it.
    const controlled = gameStateFactory
      .withPlayers(0, 1)
      .withObjects(makeControlledObject(0))
      .activePlayer(1)
      .params({ turn_decision_controller: 0 })
      .build();
    useGameStore.setState({ gameState: controlled, waitingFor: controlled.waiting_for });

    const { rerender } = render(view([]));
    rerender(view([OBJECT]));

    const played = frames(lastCard().animate?.y);
    expect(played[played.length - 1]).toBe(-ATTACK_SLIDE);
  });

  it.each([
    { mountedFirst: false, how: "remounted card" },
    { mountedFirst: true, how: "card already on the board" },
  ])("does not replay a declaration after a $how has lunged", ({ mountedFirst }) => {
    const first = render(view([]));
    if (!mountedFirst) first.unmount();
    useGameStore.setState({
      events: [{ type: "AttackersDeclared", data: { attacker_ids: [OBJECT], defending_player: 1 } }],
    });
    const played = mountedFirst ? first : render(view([OBJECT]));
    if (mountedFirst) played.rerender(view([OBJECT]));
    expect(frames(lastCard().animate?.y)).toHaveLength(SAMPLED);
    played.unmount();
    const clock = vi.spyOn(performance, "now").mockReturnValue(performance.now() + 5000);

    render(view([OBJECT]));

    expect(lastCard().animate?.y).toBe(ATTACK_SLIDE);
    clock.mockRestore();
  });

  it("does not replay a hidden member when its collapsed group expands", () => {
    const stoodInFor = 2;
    useGameStore.setState({
      events: [
        { type: "AttackersDeclared", data: { attacker_ids: [stoodInFor, OBJECT], defending_player: 1 } },
      ],
    });
    // The collapsed group renders one representative covering both members.
    const collapsed = render(
      <BoardInteractionContext.Provider value={boardValue([stoodInFor, OBJECT])}>
        <PermanentCard objectId={stoodInFor} coveredIds={[stoodInFor, OBJECT]} />
      </BoardInteractionContext.Provider>,
    );
    collapsed.unmount();

    render(view([stoodInFor, OBJECT]));

    expect(lastCard().animate?.y).toBe(ATTACK_SLIDE);
  });

  it("does not lunge when a new session restores an attack", () => {
    const { rerender } = render(view([]));

    act(() => {
      useGameStore.setState({
        gameSessionGeneration: useGameStore.getState().gameSessionGeneration + 1,
      });
      rerender(view([OBJECT]));
    });

    expect(lastCard().animate?.y).toBe(ATTACK_SLIDE);
  });

  it("plays a wind-up and thrust when the attacker is committed", () => {
    const { rerender } = render(view([]));
    expect(lastCard().animate?.y).toBe(0);

    rerender(view([OBJECT]));

    const animate = lastCard().animate;
    const drawn = sampleLunge([0, 10, -52, ATTACK_SLIDE], [1, 0.97, 1.09, 1]);
    expect(frames(animate?.y)).toEqual(drawn.yKeyframes.map((y) => expect.closeTo(y, 6)));
    expect(frames(animate?.scale)).toEqual(drawn.scaleKeyframes.map((s) => expect.closeTo(s, 6)));
    expect(lastCard().transition).toMatchObject({
      rotate: { type: "spring" },
      opacity: { type: "spring" },
      y: { duration: ATTACK_LUNGE_BANDS[1].durationMs / 1000 },
      scale: { duration: ATTACK_LUNGE_BANDS[1].durationMs / 1000 },
    });
  });

  it("thrusts a selected, already slid attacker no further than an unselected one", () => {
    // Selecting slid the card forward, so the commit starts from there.
    const computed = vi
      .spyOn(window, "getComputedStyle")
      .mockReturnValue({ transform: `matrix(1, 0, 0, 1, 0, ${ATTACK_SLIDE})` } as CSSStyleDeclaration);
    const { rerender } = render(view([]));

    rerender(view([OBJECT]));

    const spec = ATTACK_LUNGE_BANDS[1];
    const played = frames(lastCard().animate?.y);
    expect(played[0]).toBeCloseTo(ATTACK_SLIDE);
    expect(Math.abs(Math.max(...played) - (ATTACK_SLIDE + 30 * spec.windUp))).toBeLessThan(3);
    expect(Math.abs(Math.min(...played) - ATTACK_SLIDE * spec.thrust)).toBeLessThan(3);
    computed.mockRestore();
  });

  const choose = (ids: number[]) =>
    act(() => {
      useUiStore.setState({ combatMode: "attackers", selectedAttackers: ids });
    });

  it("lunges when the attacker is picked and not again when it is declared", () => {
    const { rerender } = render(view([]));

    choose([OBJECT]);
    const played = lastCard().animate?.y;
    expect(frames(played)).toHaveLength(SAMPLED);

    rerender(view([OBJECT]));
    choose([]);

    expect(lastCard().animate?.y).toBe(played);
  });

  it("lunges again when an attacker is dropped and picked once more", () => {
    render(view([]));
    choose([OBJECT]);
    choose([]);
    expect(lastCard().animate?.y).toBe(0);

    choose([OBJECT]);

    expect(frames(lastCard().animate?.y)).toHaveLength(SAMPLED);
  });

  it("carries a running lunge through a redraw", () => {
    const clock = vi.spyOn(performance, "now").mockReturnValue(1000);
    const first = render(view([]));
    choose([OBJECT]);
    const played = frames(lastCard().animate?.y);
    first.unmount();

    clock.mockReturnValue(1150);
    render(view([OBJECT]));

    expect(frames(lastCard().animate?.y)).toEqual(played);
    expect(yTransition(lastCard()).delay).toBeCloseTo(-0.15);
    clock.mockRestore();
  });

  it("holds a running lunge inside new room without cancelling or restarting it", async () => {
    // Geometry for the seat and the cards: each element's box is what `data-box` says; a card is 100x80.
    const rect = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const [left, top, width, height] = JSON.parse(this.dataset.box ?? (this.dataset.permanentCard !== undefined ? "[350,300,100,80]" : "[0,0,800,600]"));
      return new DOMRect(left, top, width, height);
    });
    const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(100);
    const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(80);
    let now = 1000;
    const clock = vi.spyOn(performance, "now").mockImplementation(() => now);
    const seat = (committed: number[]) => <div data-testid="player-area-0">{view(committed)}</div>;
    try {
      const { rerender, container } = render(seat([]));
      rerender(seat([OBJECT]));
      const played = frames(lastCard().animate?.y);
      expect(Math.min(...played), "a full strike while the room is free").toBeLessThan(-30);

      // 150 ms in, a card appears just ahead of the attacker.
      now = 1150;
      await act(async () => {
        const ahead = document.createElement("div");
        ahead.dataset.permanentCard = "";
        ahead.dataset.box = "[350,243,100,40]";
        container.querySelector('[data-testid="player-area-0"]')!.append(ahead);
        await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      });

      const fitted = frames(lastCard().animate?.y);
      expect(fitted, "the run goes on").toHaveLength(played.length);
      expect(yTransition(lastCard()).delay, "from where it had got to").toBeCloseTo(-0.15);
      // The default tap style measures a card that is only picked upright: its front edge is 40 px above its centre (340), and the
      // new card ends at 283.
      const room = 340 - 40 - 283;
      expect(Math.min(...fitted)).toBeGreaterThanOrEqual(-room);
      expect(Math.max(...fitted), "the pull back is kept").toBeCloseTo(Math.max(...played), 5);
    } finally {
      rect.mockRestore();
      width.mockRestore();
      height.mockRestore();
      clock.mockRestore();
    }
  });

  it("strikes to the room again when the card shrinks while squeezed", async () => {
    const rect = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const [left, top, width, height] = JSON.parse(this.dataset.box ?? (this.dataset.permanentCard !== undefined ? "[350,300,100,80]" : "[0,0,800,600]"));
      return new DOMRect(left, top, width, height);
    });
    // The card's layout size: 150 px tall, then 44 once its row has wrapped. Its painted centre stays at 340.
    let tall = 150;
    const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(100);
    const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(() => tall);
    let now = 1000;
    const clock = vi.spyOn(performance, "now").mockImplementation(() => now);
    const ahead = document.createElement("div");
    ahead.dataset.permanentCard = "";
    const leave = async (room: number) => {
      await act(async () => {
        ahead.dataset.box = JSON.stringify([350, 300 - tall / 2 - room, 100, 40]);
        ahead.className = `room-${room}-${tall}`;
        await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      });
    };
    const strike = () => {
      const scale = frames(lastCard().animate?.scale);
      return Math.max(...frames(lastCard().animate?.y).map((y, index) => -y + Math.max(0, scale[index] - 1) * tall / 2));
    };
    const seat = (committed: number[]) => <div data-testid="player-area-0">{view(committed)}</div>;
    try {
      setPower(9);
      const { rerender, container } = render(seat([]));
      container.querySelector('[data-testid="player-area-0"]')!.append(ahead);
      await leave(35);
      rerender(seat([OBJECT]));
      expect(strike()).toBeCloseTo(35, 0);
      now = 1150;
      await leave(3);
      expect(strike()).toBeLessThanOrEqual(3.01);
      now = 1250;
      tall = 44;
      await leave(35);

      expect(strike(), "the strike uses the room there is for the card as it is now").toBeCloseTo(35, 0);
      expect(strike(), "and passes its resting step").toBeGreaterThan(-frames(lastCard().animate?.y).at(-1)! + 1);
      expect(yTransition(lastCard()).delay, "on its original schedule").toBeCloseTo(-0.25);
    } finally {
      rect.mockRestore();
      width.mockRestore();
      height.mockRestore();
      clock.mockRestore();
    }
  });

  it("holds to the room when it shrinks by less than a pixel", async () => {
    const rect = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const [left, top, width, height] = JSON.parse(this.dataset.box ?? (this.dataset.permanentCard !== undefined ? "[350,300,100,80]" : "[0,0,800,600]"));
      return new DOMRect(left, top, width, height);
    });
    // The card's layout size: 150 px tall, then 44 once its row has wrapped. Its painted centre stays at 340.
    const tall = 150;
    const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(100);
    const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(() => tall);
    let now = 1000;
    const clock = vi.spyOn(performance, "now").mockImplementation(() => now);
    const ahead = document.createElement("div");
    ahead.dataset.permanentCard = "";
    const leave = async (room: number) => {
      await act(async () => {
        ahead.dataset.box = JSON.stringify([350, 300 - tall / 2 - room, 100, 40]);
        ahead.className = `room-${room}-${tall}`;
        await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      });
    };
    const strike = () => {
      const scale = frames(lastCard().animate?.scale);
      return Math.max(...frames(lastCard().animate?.y).map((y, index) => -y + Math.max(0, scale[index] - 1) * tall / 2));
    };
    const seat = (committed: number[]) => <div data-testid="player-area-0">{view(committed)}</div>;
    try {
      setPower(9);
      const { rerender, container } = render(seat([]));
      container.querySelector('[data-testid="player-area-0"]')!.append(ahead);
      await leave(10.9);
      rerender(seat([OBJECT]));
      now = 1150;
      await leave(10.2);
      expect(strike()).toBeLessThanOrEqual(10.2 + 1e-9);
    } finally {
      rect.mockRestore();
      width.mockRestore();
      height.mockRestore();
      clock.mockRestore();
    }
  });

  it("reads another card once when an attacker is picked", () => {
    const seat = <div data-testid="player-area-0">{view([])}</div>;
    const { container } = render(seat);
    const other = document.createElement("div");
    other.dataset.permanentCard = "";
    container.querySelector('[data-testid="player-area-0"]')!.append(other);
    const read = vi.spyOn(other, "getBoundingClientRect");
    const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(100);
    try {
      choose([OBJECT]);
      expect(read).toHaveBeenCalledTimes(1);
    } finally {
      width.mockRestore();
    }
  });

  it("gives a squeezed lunge its strike back when room returns before the strike is due", async () => {
    const rect = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const [left, top, width, height] = JSON.parse(this.dataset.box ?? (this.dataset.permanentCard !== undefined ? "[350,300,100,80]" : "[0,0,800,600]"));
      return new DOMRect(left, top, width, height);
    });
    const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(100);
    const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(80);
    let now = 1000;
    const clock = vi.spyOn(performance, "now").mockImplementation(() => now);
    // A card ahead of the attacker whose near edge leaves `room` px: the attacker's front is at 300.
    const ahead = document.createElement("div");
    ahead.dataset.permanentCard = "";
    const leave = async (room: number) => {
      await act(async () => {
        ahead.dataset.box = JSON.stringify([350, 260 - room, 100, 40]);
        ahead.className = `room-${room}`;
        await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      });
    };
    /** How far the run's furthest frame takes the leading edge: its travel plus what its scale grows it by. */
    const strike = () => {
      const scale = frames(lastCard().animate?.scale);
      return Math.max(...frames(lastCard().animate?.y).map((y, index) => -y + Math.max(0, scale[index] - 1) * 40));
    };
    const seat = (committed: number[]) => <div data-testid="player-area-0">{view(committed)}</div>;
    try {
      setPower(9);
      const { rerender, container } = render(seat([]));
      container.querySelector('[data-testid="player-area-0"]')!.append(ahead);
      await leave(50);
      rerender(seat([OBJECT]));
      const played = frames(lastCard().animate?.y);
      expect(strike(), "a strike as long as the room").toBeCloseTo(50, 0);

      // Two measurements during a reflow, both while it winds up.
      now = 1150;
      await leave(3);
      expect(strike(), "held while squeezed").toBeLessThanOrEqual(3.01);
      now = 1250;
      await leave(20);

      expect(strike(), "the strike uses the room there is again").toBeCloseTo(20, 0);
      expect(frames(lastCard().animate?.y), "the same run").toHaveLength(played.length);
      expect(yTransition(lastCard()).delay, "on its original schedule").toBeCloseTo(-0.25);
    } finally {
      rect.mockRestore();
      width.mockRestore();
      height.mockRestore();
      clock.mockRestore();
    }
  });

  it("does not replay a finished lunge after a redraw", () => {
    const clock = vi.spyOn(performance, "now").mockReturnValue(1000);
    const first = render(view([]));
    choose([OBJECT]);
    first.unmount();

    clock.mockReturnValue(1000 + ATTACK_LUNGE_BANDS[1].durationMs);
    render(view([OBJECT]));

    expect(lastCard().animate?.y).toBe(ATTACK_SLIDE);
    clock.mockRestore();
  });

  it("does not start a suppressed lunge after a redraw once motion is on", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    useGameStore.setState({
      events: [{ type: "AttackersDeclared", data: { attacker_ids: [OBJECT], defending_player: 1 } }],
    });
    const first = render(view([OBJECT]));
    first.unmount();
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });

    render(view([OBJECT]));

    expect(lastCard().animate?.y).toBe(ATTACK_SLIDE);
  });

  it("does not resume a lunge once reduced motion is on", () => {
    const first = render(view([]));
    first.rerender(view([OBJECT]));
    first.unmount();
    motionState.reduced = true;

    render(view([OBJECT]));

    expect(lastCard().animate?.y).toBe(ATTACK_SLIDE);
  });

  it("keeps today's plain slide at speed 0", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const { rerender } = render(view([]));

    rerender(view([OBJECT]));

    expect(lastCard().animate?.y).toBe(ATTACK_SLIDE);
    expect(frames(lastCard().animate?.y)).toHaveLength(0);
  });

  it("keeps today's plain slide under reduced motion", () => {
    motionState.reduced = true;
    const { rerender } = render(view([]));

    rerender(view([OBJECT]));

    expect(lastCard().animate?.y).toBe(ATTACK_SLIDE);
    expect(frames(lastCard().animate?.y)).toHaveLength(0);
  });

  it("scales the compact-height lunge with its smaller slide", () => {
    setInnerHeight(400);
    const { rerender } = render(view([]));

    rerender(view([OBJECT]));

    const played = frames(lastCard().animate?.y);
    const drawn = sampleLunge([0, 4, -20.8, -12], [1, 0.97, 1.09, 1]);
    expect(played).toEqual(drawn.yKeyframes.map((y) => expect.closeTo(y, 6)));
  });

  it("does not restart the lunge on a re-render", () => {
    const { rerender } = render(view([]));
    rerender(view([OBJECT]));
    const played = lastCard().animate?.y;
    expect(frames(played)).toHaveLength(SAMPLED);

    rerender(view([OBJECT]));

    expect(lastCard().animate?.y).toBe(played);
  });

  it("cancels a running solo lunge when reduced motion is enabled", () => {
    const { rerender } = render(view([]));
    rerender(view([OBJECT]));
    expect(frames(lastCard().animate?.y)).toHaveLength(SAMPLED);
    motionState.reduced = true;
    rerender(view([OBJECT]));
    expect(lastCard().animate?.y).toBe(ATTACK_SLIDE);
  });

  it("moves a collapsed pile once when a hidden member is selected and cancels on remount", () => {
    const cancel = vi.fn();
    const animate = vi.fn(() => ({ cancel }) as unknown as Animation);
    const pileView = () => (
      <BoardInteractionContext.Provider value={boardValue([])}>
        <div data-group-visual="">
          <PermanentCard objectId={OBJECT} coveredIds={[OBJECT, 2]} movesWithPile />
        </div>
      </BoardInteractionContext.Provider>
    );
    const clock = vi.spyOn(performance, "now").mockReturnValue(1000);
    const first = render(pileView());
    first.container.querySelector<HTMLElement>("[data-group-visual]")!.animate = animate;
    choose([2]);
    expect(lastCard().animate?.y).toBe(0);
    expect(animate).toHaveBeenCalledOnce();
    const [keyframes] = animate.mock.calls[0] as unknown as [Keyframe[]];
    expect(keyframes.at(-1)?.transform).toBe("translateY(-30px) scale(1)");
    first.unmount();
    expect(cancel).toHaveBeenCalledOnce();
    // The ledger belongs to the attacking member, even though its card was hidden.
    clock.mockReturnValue(1000 + ATTACK_LUNGE_BANDS[1].durationMs + 1);
    const second = render(pileView());
    expect(lastCard().animate?.y).toBe(0);
    second.unmount();
    clock.mockRestore();
  });

  it.each([OBJECT, 2])("keeps a mixed pile stationary when member %i is selected, including the representative", selected => {
    const bear = gameObjectFactory.creature(2, 2).onBattlefield().withId(OBJECT).named("Grizzly Bears").build({
      mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    });
    const state = gameStateFactory.withObjects(bear).build();
    useGameStore.setState({ gameState: state, waitingFor: state.waiting_for });
    const animate = vi.fn(() => ({ cancel: vi.fn() }) as unknown as Animation);
    const { container } = render(
      <BoardInteractionContext.Provider value={boardValue([])}>
        <div data-group-visual="">
          <PermanentCard objectId={OBJECT} coveredIds={[OBJECT, 2]} movesWithPile pileAttack="stationary" />
        </div>
      </BoardInteractionContext.Provider>,
    );
    container.querySelector<HTMLElement>("[data-group-visual]")!.animate = animate;
    choose([selected]);
    expect(lastCard().animate?.y).toBe(0);
    expect(lastCard().animate?.scale).toBe(1);
    expect(animate).not.toHaveBeenCalled();
  });

  it("withholds a permanent's layout projection under reduced motion so its first frame is full size", () => {
    const normal = render(view([]));
    expect(lastCard().layoutId).toBe(`permanent-${OBJECT}`);
    normal.unmount();
    motionState.cards.length = 0;
    motionState.reduced = true;

    render(view([]));

    expect(lastCard().layoutId).toBeUndefined();
  });
});
